//! The measurements, M1 to M18.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{env, fs};

use futures::future::{join, join_all};
use futures::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};
use wasmtime::component::{Component, Linker};
use wasmtime::error::{bail, ensure, format_err};
use wasmtime::{Engine, OptLevel, Result, Store};

use crate::plugin::{Api, BlobSource, Failure, MEMORY, Plugin, Services, TICK, TURN, request};
use crate::report::{Outcome, SPECS, Spec};
use crate::runtime::cache::{Cache, Source};
use crate::runtime::engine::{Runtime, config, threads};
use crate::runtime::instance::Why;
use crate::runtime::limiter::{Budget, Limiter, OutOfBudget};
use crate::system::{Load, process_time, resident, thread_time};

pub const WASMTIME: &str = "52.0.1";
/// For all plugins together: with M12's two busy ones, none is free.
const THREADS: usize = 2;
const MB: f64 = 1_000_000.0;
/// Length of M13 and M18, and the audio of a call: 60 ms frames, both sides.
const CALL: Duration = Duration::from_secs(60);
const FRAME: Duration = Duration::from_millis(60);
const SAMPLES: usize = 960;
/// Frames the host keeps for a plugin, just under four seconds of a call.
const QUEUE: usize = 128;

pub struct Lab {
    runtime: Arc<Runtime>,
    plugins: tokio::runtime::Runtime,
    harness: tokio::runtime::Runtime,
    /// One thread for the recorder of M18 alone, whose processor time is then
    /// the recorder's: the guest's and the host's for it.
    recorder: tokio::runtime::Runtime,
    guests: PathBuf,
    scratch: PathBuf,
    guest: Component,
    compiled: Compiled,
}

/// What the first compile of the process took.
struct Compiled {
    wall: Duration,
    processor: Duration,
    load: Value,
}

/// Loads the guest and copies standard input to standard output through it.
pub fn echo(guests: &Path, cache: &Path) -> Result<()> {
    let runtime = engine()?;
    let wasm = fs::read(guests.join("spike_guest.wasm"))?;
    let (component, _) = Cache::new(cache.to_owned())?.load(&runtime.engine, &wasm)?;
    let plugins = threads(THREADS)?;
    let harness = harness()?;
    let result = harness.block_on(async {
        let services = Arc::new(Services::default());
        let (request, mut input, response) = request();
        lock(&services.requests).insert("cli".to_owned(), request);
        let plugin = Plugin::start(
            &runtime,
            plugins.handle(),
            &component,
            Api::V0_1_0,
            services,
        )
        .await?;
        tokio::spawn(async move {
            let mut stdin = tokio::io::stdin();
            loop {
                let mut piece = vec![0; 4096];
                match stdin.read(&mut piece).await {
                    Ok(read) if read > 0 => piece.truncate(read),
                    _ => break,
                }
                if input.send(piece).await.is_err() {
                    break;
                }
            }
        });
        let print = async {
            let mut stdout = tokio::io::stdout();
            let mut body = response.await?.body;
            while let Some(piece) = body.next().await {
                stdout.write_all(&piece).await?;
                stdout.flush().await?;
            }
            Ok::<_, wasmtime::Error>(())
        };
        let (answer, printed) =
            join(plugin.deliver("cli", "cli", json!({ "id": "cli" })), print).await;
        printed?;
        answer?;
        Ok(())
    });
    // Tokio reads standard input on a thread that nothing can interrupt.
    harness.shutdown_background();
    result
}

fn engine() -> Result<Arc<Runtime>> {
    let mut config = config();
    if cfg!(feature = "pulley") {
        config.target("pulley64")?;
    }
    Runtime::new(&config, TICK)
}

/// Where the measuring side runs, so that a busy plugin cannot slow it.
fn harness() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("harness")
        .enable_all()
        .build()
}

fn yes(pass: bool, detail: Value) -> Outcome {
    Outcome::Measured {
        value: f64::from(u8::from(pass)),
        unit: "",
        pass,
        detail,
    }
}

fn number(value: f64, unit: &'static str, pass: bool, detail: Value) -> Outcome {
    Outcome::Measured {
        value,
        unit,
        pass,
        detail,
    }
}

fn ms(time: Duration) -> f64 {
    (time.as_secs_f64() * 1e6).round() / 1e3
}

/// `percent` of the sorted samples are at most this.
fn percentile(sorted: &[Duration], percent: usize) -> Duration {
    sorted[(sorted.len() * percent).div_ceil(100).max(1) - 1]
}

/// Times a latency is measured over, so that one bad moment of a busy
/// machine can be told from a slow host.
const ROUNDS: usize = 3;

#[derive(Default)]
struct Rounds {
    p99: Vec<Duration>,
    detail: Vec<Value>,
}

impl Rounds {
    fn add(&mut self, sorted: &[Duration]) {
        self.p99.push(percentile(sorted, 99));
        self.detail.push(json!({
            "hooks": sorted.len(),
            "median-ms": ms(percentile(sorted, 50)),
            "p99-ms": ms(percentile(sorted, 99)),
            "worst-ms": ms(percentile(sorted, 100)),
        }));
    }

    /// Passes only if every round does; the value is the worst one's.
    fn outcome(mut self, limit: Duration, mut detail: Value) -> Outcome {
        self.p99.sort();
        let worst = percentile(&self.p99, 100);
        detail["rounds"] = json!(self.detail);
        detail["median-round-p99-ms"] = json!(ms(percentile(&self.p99, 50)));
        number(ms(worst), "ms", worst <= limit, detail)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Lab {
    pub fn new(guests: &Path) -> Result<Self> {
        let scratch = env::temp_dir().join(format!("parlo-plugin-spike-{}", std::process::id()));
        fs::create_dir_all(&scratch)?;
        let runtime = engine()?;
        let wasm = fs::read(guests.join("spike_guest.wasm"))?;
        let (load, start, used) = (Load::start(), Instant::now(), process_time());
        let guest = Component::new(&runtime.engine, &wasm)?;
        let compiled = Compiled {
            wall: start.elapsed(),
            processor: process_time() - used,
            load: load.since(),
        };
        Ok(Self {
            compiled,
            runtime,
            plugins: threads(THREADS)?,
            harness: harness()?,
            recorder: threads(1)?,
            guests: guests.to_owned(),
            scratch,
            guest,
        })
    }

    /// Bytes of each guest that is there.
    pub fn sizes(&self) -> Value {
        let size = |name: &str| {
            fs::metadata(self.guests.join(name))
                .ok()
                .map(|meta| meta.len())
        };
        json!({
            "guest": size("spike_guest.wasm"),
            "guest-next": size("spike_guest_next.wasm"),
            "guest-opus": size("spike_guest_opus.wasm"),
        })
    }

    /// Each outcome with the machine's load while it was measured.
    pub fn run(&mut self, wanted: impl Fn(&str) -> bool) -> Vec<(&'static Spec, Outcome, Value)> {
        let mut done: HashMap<&str, (Outcome, Value)> = HashMap::new();
        for spec in SPECS.iter().filter(|spec| wanted(spec.id)) {
            // M18 is measured during M13, or alone when M13 is not wanted.
            if done.contains_key(spec.id) {
                continue;
            }
            eprintln!("{}: {}", spec.id, spec.title);
            let load = Load::start();
            let outcome = match spec.id {
                "M1" => self.binary_size(),
                "M2" => self.cold_compile(),
                "M3" => self.warm_start(),
                "M4" => self.idle_memory(),
                "M5" => self.measure(self.hook_round_trips()),
                "M6" => self.measure(self.waits_overlap()),
                "M7" => self.measure(self.waiting_is_free()),
                "M8" => self.measure(self.busy_loop()),
                "M9" => self.measure(self.trap_ends_the_store()),
                "M10" => self.measure(self.culprit()),
                "M11" => self.measure(self.memory_limit()),
                "M12" => self.measure(self.noisy_neighbours()),
                "M13" | "M18" => {
                    let (audio, opus) = self.wait(self.call_audio());
                    if wanted("M18") {
                        done.insert("M18", (settle(opus), load.since()));
                    }
                    audio
                }
                "M14" => self.measure(self.version_skew()),
                "M15" => self.measure(self.task_outlives_dispatch()),
                "M16" => self.measure(self.requests()),
                "M17" => self.measure(self.hardened_runtime()),
                _ => Ok(Outcome::NotRun("nobody wrote it".to_owned())),
            };
            if spec.id != "M18" {
                done.insert(spec.id, (settle(outcome), load.since()));
            }
        }
        SPECS
            .iter()
            .filter_map(|spec| {
                let (outcome, load) = done.remove(spec.id)?;
                Some((spec, outcome, load))
            })
            .collect()
    }

    fn wait<R>(&self, measurement: impl Future<Output = R>) -> R {
        self.harness.block_on(measurement)
    }

    /// A measurement that hangs has failed, and the others still run.
    fn measure(&self, measurement: impl Future<Output = Result<Outcome>>) -> Result<Outcome> {
        const PATIENCE: Duration = Duration::from_secs(120);
        self.wait(async {
            let late = |_| format_err!("no result after {} s", PATIENCE.as_secs());
            tokio::time::timeout(PATIENCE, measurement)
                .await
                .map_err(late)?
        })
    }

    async fn start(&self, services: Services) -> Result<Plugin> {
        self.start_as(&self.guest, Api::V0_1_0, services).await
    }

    async fn start_as(
        &self,
        component: &Component,
        api: Api,
        services: Services,
    ) -> Result<Plugin> {
        let plugins = self.plugins.handle();
        Plugin::start(&self.runtime, plugins, component, api, Arc::new(services)).await
    }

    fn component(&self, name: &str) -> Result<Component> {
        Component::new(&self.runtime.engine, fs::read(self.guests.join(name))?)
    }

    fn binary_size(&self) -> Result<Outcome> {
        let host = env::current_exe()?;
        let baseline = host.with_file_name(format!("spike-baseline{}", env::consts::EXE_SUFFIX));
        let Ok(baseline) = fs::metadata(&baseline) else {
            return Ok(Outcome::NotRun(
                "spike-baseline is not beside the host".to_owned(),
            ));
        };
        let (host, baseline) = (fs::metadata(host)?.len(), baseline.len());
        let over = host.saturating_sub(baseline) as f64 / MB;
        let detail = json!({ "host-bytes": host, "baseline-bytes": baseline });
        Ok(number(over, "MB", over <= 25.0, detail))
    }

    fn cold_compile(&self) -> Result<Outcome> {
        // What it would cost without optimizing, for whoever has to decide.
        let engine = Engine::new(config().cranelift_opt_level(OptLevel::None))?;
        let wasm = fs::read(self.guests.join("spike_guest.wasm"))?;
        let (start, used) = (Instant::now(), process_time());
        Component::new(&engine, &wasm)?;
        let (unoptimized, unoptimized_used) = (start.elapsed(), process_time() - used);
        let mut again = Vec::new();
        for _ in 0..3 {
            let start = Instant::now();
            Component::new(&self.runtime.engine, &wasm)?;
            again.push(ms(start.elapsed()));
        }
        let Compiled {
            wall,
            processor,
            load,
        } = &self.compiled;
        let detail = json!({
            "guest-bytes": wasm.len(),
            "every-core": cfg!(feature = "parallel"),
            "processor-ms": ms(*processor),
            "load-then": load,
            "again-ms": again,
            "unoptimized-ms": ms(unoptimized),
            "unoptimized-processor-ms": ms(unoptimized_used),
        });
        Ok(number(
            ms(*wall),
            "ms",
            *wall <= Duration::from_secs(2),
            detail,
        ))
    }

    fn warm_start(&self) -> Result<Outcome> {
        let cache = Cache::new(self.scratch.join("cache"))?;
        let wasm = fs::read(self.guests.join("spike_guest.wasm"))?;
        let (_, source) = cache.load(&self.runtime.engine, &wasm)?;
        ensure!(source == Source::Compiled, "the cache was not empty");
        let mut times = Vec::new();
        for _ in 0..20 {
            let start = Instant::now();
            let (component, source) = cache.load(&self.runtime.engine, &wasm)?;
            ensure!(source == Source::Cached, "the artifact was not found again");
            let plugin = self.wait(self.start_as(&component, Api::V0_1_0, Services::default()))?;
            times.push(start.elapsed());
            self.wait(plugin.ask("hook", json!({ "text": "hello" })))?;
        }
        let first = times[0];
        times.sort();
        let worst = times[times.len() - 1];
        let detail = json!({ "first-ms": ms(first), "median-ms": ms(percentile(&times, 50)) });
        Ok(number(
            ms(worst),
            "ms",
            worst <= Duration::from_millis(50),
            detail,
        ))
    }

    fn idle_memory(&self) -> Result<Outcome> {
        const INSTANCES: usize = 10;
        // What the first instance costs once for all is not an instance's.
        let first = self.wait(self.start(Services::default()))?;
        self.wait(first.ask("hook", json!({ "text": "hello" })))?;
        let before = resident()?;
        let mut idle = Vec::new();
        for _ in 0..INSTANCES {
            let plugin = self.wait(self.start(Services::default()))?;
            self.wait(plugin.ask("hook", json!({ "text": "hello" })))?;
            idle.push(plugin);
        }
        std::thread::sleep(Duration::from_millis(200));
        let after = resident()?;
        let each = after.saturating_sub(before) as f64 / INSTANCES as f64 / MB;
        let detail = json!({
            "resident-bytes-before": before,
            "resident-bytes-after": after,
            "budget-bytes-of-one": idle[0].budget.used(),
        });
        Ok(number(each, "MB", each <= 10.0, detail))
    }

    async fn hook_round_trips(&self) -> Result<Outcome> {
        let plugin = self.start(Services::default()).await?;
        let mut rounds = Rounds::default();
        for _ in 0..ROUNDS {
            rounds.add(&hooks(&plugin, 10_000, Duration::ZERO).await?);
        }
        Ok(rounds.outcome(Duration::from_millis(1), json!({})))
    }

    async fn waits_overlap(&self) -> Result<Outcome> {
        let plugin = self.start(Services::default()).await?;
        let mut walls = Vec::new();
        for _ in 0..10 {
            let start = Instant::now();
            let waits = (0..3).map(|_| plugin.ask("sleep", json!({ "ms": 200 })));
            for answer in join_all(waits).await {
                answer?;
            }
            walls.push(start.elapsed());
        }
        walls.sort();
        let worst = walls[walls.len() - 1];
        let detail = json!({ "times": walls.len(), "median-ms": ms(percentile(&walls, 50)) });
        Ok(number(
            ms(worst),
            "ms",
            worst < Duration::from_millis(350),
            detail,
        ))
    }

    /// Two ways to wait 5 s: in a task that returns to the host, in one
    /// that blocks inside the call. Each also with work on both sides that is
    /// over the limit only when it is added up.
    async fn waiting_is_free(&self) -> Result<Outcome> {
        let mut detail = json!({});
        let mut pass = true;
        for (name, payload) in [
            ("awaited", json!({ "ms": 5000 })),
            ("blocking", json!({ "ms": 5000, "blocking": true })),
            (
                "awaited-between-work",
                json!({ "ms": 5000, "spin-ms": 1200 }),
            ),
            (
                "blocking-between-work",
                json!({ "ms": 5000, "blocking": true, "spin-ms": 1200 }),
            ),
        ] {
            let plugin = self.start(Services::default()).await?;
            let start = Instant::now();
            let answer = plugin.ask("sleep", payload).await;
            pass &= answer.is_ok() && start.elapsed() >= Duration::from_secs(5);
            detail[name] = match answer {
                Ok(_) => json!({
                    "ms": ms(start.elapsed()),
                    "longest-turn-ms": ms(plugin.clock.longest()),
                }),
                Err(failure) => json!(failure.to_string()),
            };
        }
        Ok(yes(pass, detail))
    }

    async fn busy_loop(&self) -> Result<Outcome> {
        let (busy, other) = (
            self.start(Services::default()).await?,
            self.start(Services::default()).await?,
        );
        let start = Instant::now();
        let spin = busy.ask("spin", json!({}));
        let hooks = hooks(&other, 200, Duration::from_millis(5));
        let (spin, hooks) = join(spin, hooks).await;
        let hooks = hooks?;
        let end = match spin {
            Err(Failure::Ended(end)) => end,
            other => bail!("a busy loop answered {other:?}"),
        };
        let trapped_after = busy.clock.longest();
        let again = self.start(Services::default()).await?;
        again.ask("hook", json!({ "text": "hello" })).await?;
        // The limit is checked at ticks, so it is late by up to two.
        let on_time = trapped_after >= TURN && trapped_after <= TURN + 4 * TICK;
        let idle = self.runtime.ticker.running() == 0;
        let detail = json!({
            "turn-ms": ms(trapped_after),
            "wall-ms": ms(start.elapsed()),
            "why": format!("{:?}", end.why),
            "other-plugin-worst-ms": ms(hooks[hooks.len() - 1]),
            "ticker-idle-after": idle,
        });
        Ok(yes(end.why == Why::TurnTooLong && on_time && idle, detail))
    }

    async fn trap_ends_the_store(&self) -> Result<Outcome> {
        let blob = self.scratch.join("small-blob");
        fs::write(&blob, b"twelve bytes")?;
        let open = Arc::new(AtomicUsize::new(0));
        let services = Services {
            blobs: HashMap::from([("b".to_owned(), BlobSource::File(blob))]),
            open_blobs: Arc::clone(&open),
            ..Services::default()
        };
        let plugin = self.start(services).await?;
        let holds = plugin.ask("hold-blob", json!({ "blob": "b", "ms": 30_000 }));
        let sleeps = plugin.ask("sleep", json!({ "ms": 30_000 }));
        let traps = async {
            while open.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let start = Instant::now();
            (plugin.ask("trap", json!({})).await, start)
        };
        let ((holds, sleeps), (trap, start)) = join(join(holds, sleeps), traps).await;
        let ended_in = start.elapsed();
        let still_open = open.load(Ordering::SeqCst);
        let later = plugin.ask("hook", json!({ "text": "hello" })).await;
        let again = self.start(Services::default()).await?;
        again.ask("hook", json!({ "text": "hello" })).await?;
        let ended = |answer: &Result<Value, Failure>| matches!(answer, Err(Failure::Ended(_)));
        let pass = [&holds, &sleeps, &trap, &later].into_iter().all(ended)
            && still_open == 0
            && ended_in < Duration::from_secs(1);
        let detail = json!({
            "siblings-ended-in-ms": ms(ended_in),
            "blobs-open-after": still_open,
            "guest-log": plugin.log().lines().last(),
        });
        Ok(yes(pass, detail))
    }

    /// The four ways a delivery can end the instance of its siblings.
    async fn culprit(&self) -> Result<Outcome> {
        let mut detail = json!({});
        let mut pass = true;
        for (name, kind, payload) in [
            ("trap", "trap", json!({ "after-ms": 50 })),
            (
                "trap-after-its-answer",
                "trap",
                json!({ "after-ms": 50, "late": true }),
            ),
            ("turn-limit", "spin", json!({})),
            (
                "pending-host-call",
                "sum-blob",
                json!({ "blob": "broken", "piece": 1 }),
            ),
        ] {
            let services = Services {
                blobs: HashMap::from([("broken".to_owned(), BlobSource::Broken)]),
                ..Services::default()
            };
            let plugin = self.start(services).await?;
            let call = json!({ "id": "guilty", "attempt": 0, "payload": payload });
            let before = plugin.ask("sleep", json!({ "ms": 30_000 }));
            let guilty = plugin.deliver("guilty", kind, call);
            let after = plugin.ask("sleep", json!({ "ms": 30_000 }));
            let (_, end) = join(join(join(before, guilty), after), plugin.ended()).await;
            pass &= end.culprit.as_deref() == Some("guilty");
            detail[name] = json!({ "named": end.culprit, "why": format!("{:?}", end.why) });
        }
        Ok(yes(pass, detail))
    }

    async fn memory_limit(&self) -> Result<Outcome> {
        const BLOB: u64 = 200 << 20;
        // One memory that never stops growing.
        let grows = self.start(Services::default()).await?;
        let one = match grows.ask("grow", json!({})).await {
            Err(Failure::Ended(end)) => end.why == Why::OutOfMemory,
            _ => false,
        };
        let one_peak = grows.budget.peak();

        // Four of 20 MiB: the fourth is over.
        let (several, several_used) = self.several_memories().await?;

        // The host's side: 24 reads of 2 MiB at once, 4 MiB each on the way.
        let blob = self.scratch.join("large-blob");
        let sum = write_blob(&blob, BLOB)?;
        let services = || Services {
            blobs: HashMap::from([("b".to_owned(), BlobSource::File(blob.clone()))]),
            ..Services::default()
        };
        let reads = self.start(services()).await?;
        let many = json!({ "blob": "b", "count": 24, "len": 2 << 20 });
        let answer = reads.ask("many-reads", many).await?;
        reads.ask("hook", json!({ "text": "still here" })).await?;
        let host_side = answer["refused"].as_u64() > Some(0) && answer["read"].as_u64() > Some(0);

        // A file larger than the limit goes through in pieces.
        let reader = self.start(services()).await?;
        let read = reader
            .ask("sum-blob", json!({ "blob": "b", "piece": 1 << 20 }))
            .await?;
        fs::remove_file(&blob)?;
        let whole = read["read"] == json!(BLOB) && read["sum"] == json!(sum);

        let peaks = [
            one_peak,
            several_used,
            reads.budget.peak(),
            reader.budget.peak(),
        ];
        let detail = json!({
            "one-memory-ended-at-bytes": one_peak,
            "several-memories-stopped-at-bytes": several_used,
            "host-side": answer,
            "host-side-peak-bytes": reads.budget.peak(),
            "200-mib-blob-read": whole,
            "200-mib-blob-peak-bytes": reader.budget.peak(),
        });
        let held = peaks.iter().all(|peak| *peak <= MEMORY);
        Ok(yes(one && several && host_side && whole && held, detail))
    }

    async fn several_memories(&self) -> Result<(bool, usize)> {
        let engine = &self.runtime.engine;
        let wasm = include_bytes!(concat!(env!("OUT_DIR"), "/memories.wasm"));
        let component = Component::new(engine, wasm)?;
        let budget = Budget::new(MEMORY);
        let mut store = Store::new(engine, Limiter::new(budget.clone()));
        store.limiter(|limiter| limiter);
        store.set_epoch_deadline(1 << 40);
        let instance = Linker::new(engine)
            .instantiate_async(&mut store, &component)
            .await?;
        for name in ["grow-a", "grow-b", "grow-c"] {
            let grow = instance.get_typed_func::<(), ()>(&mut store, name)?;
            grow.call_async(&mut store, ()).await?;
        }
        let grow = instance.get_typed_func::<(), ()>(&mut store, "grow-d")?;
        let fourth = grow.call_async(&mut store, ()).await;
        Ok((
            fourth.is_err_and(|error| error.is::<OutOfBudget>()),
            budget.peak(),
        ))
    }

    async fn noisy_neighbours(&self) -> Result<Outcome> {
        let quiet = self.start(Services::default()).await?;
        let busy = [
            self.start(Services::default()).await?,
            self.start(Services::default()).await?,
        ];
        let burn = json!({ "for-ms": 16_000, "turn-ms": 1500 });
        let burning = join_all(busy.iter().map(|plugin| plugin.ask("burn", burn.clone())));
        // Fifteen seconds of hooks, all while both others are busy.
        let measured = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let mut rounds = Rounds::default();
            for _ in 0..ROUNDS {
                let until = Instant::now() + Duration::from_secs(5);
                let mut times = Vec::new();
                while Instant::now() < until {
                    times.extend(hooks(&quiet, 1, Duration::from_millis(3)).await?);
                }
                times.sort();
                rounds.add(&times);
            }
            Ok::<_, wasmtime::Error>(rounds)
        };
        let clock = std::thread::spawn(|| {
            let mut ticks: Vec<Duration> = (0..200)
                .map(|_| {
                    let start = Instant::now();
                    std::thread::sleep(TICK);
                    start.elapsed()
                })
                .collect();
            ticks.sort();
            ticks
        });
        let (burnt, rounds) = join(burning, measured).await;
        let ticks = clock
            .join()
            .map_err(|_| format_err!("the clock's thread panicked"))?;
        let turns: Vec<Value> = burnt.into_iter().collect::<Result<_, _>>()?;
        let detail = json!({
            "busy": turns,
            "threads": THREADS,
            // A tick is a sleep, and some systems stretch those.
            "tick-median-ms": ms(percentile(&ticks, 50)),
            "tick-p99-ms": ms(percentile(&ticks, 99)),
        });
        Ok(rounds?.outcome(Duration::from_millis(100), detail))
    }

    /// One call, heard by two plugins: one also burns 1 s turns, the other
    /// records it as Opus.
    async fn call_audio(&self) -> (Result<Outcome>, Result<Outcome>) {
        let opus = match self.component("spike_guest_opus.wasm") {
            Ok(component) => Some(component),
            Err(error) => {
                eprintln!("no Opus guest: {error:#}");
                None
            }
        };
        let recorded = tokio::time::timeout(CALL * 3, self.record_call(opus)).await;
        match recorded.unwrap_or_else(|_| Err(format_err!("the call never ended"))) {
            Ok((audio, opus)) => (Ok(audio), Ok(opus)),
            Err(error) => {
                let text = format!("{error:#}");
                (Err(error), Err(format_err!("the call failed: {text}")))
            }
        }
    }

    async fn record_call(&self, opus: Option<Component>) -> Result<(Outcome, Outcome)> {
        let (busy_tx, busy_services) = audio();
        let busy = self.start(busy_services).await?;
        let mut queues = vec![busy_tx];
        let recorder = match &opus {
            Some(component) => {
                let (tx, services) = audio();
                queues.push(tx);
                let thread = self.recorder.handle();
                let services = Arc::new(services);
                Some(Plugin::start(&self.runtime, thread, component, Api::V0_1_0, services).await?)
            }
            None => None,
        };
        let used = self.recorder.spawn(async { thread_time() }).await?;
        let start = Instant::now();
        let hears = busy.ask("audio", json!({}));
        let burns = busy.ask(
            "burn",
            json!({ "for-ms": CALL.as_millis() as u64, "turn-ms": 1000 }),
        );
        let records = async {
            match &recorder {
                Some(recorder) => Some(recorder.ask("record", json!({})).await),
                None => None,
            }
        };
        let calls = play_call(queues);
        let ((hears, burns), (records, played)) =
            join(join(hears, burns), join(records, calls)).await;
        let wall = start.elapsed();
        let used = self.recorder.spawn(async { thread_time() }).await? - used;
        let (hears, burns) = (hears?, burns?);

        let (sent, dropped, fullest) = (played.sent, played.dropped[0], played.fullest[0]);
        let heard = hears["frames"] == json!(sent) && hears["out-of-order"] == json!(0);
        let detail = json!({
            "seconds": CALL.as_secs(),
            "frames": sent,
            "heard": hears,
            "burnt": burns,
            "queue": QUEUE,
            "queue-fullest": fullest,
        });
        let audio = number(dropped as f64, "frames", dropped == 0 && heard, detail);

        let opus = match (&recorder, records) {
            (Some(recorder), Some(recorded)) => {
                let recorded = recorded?;
                let share = |time: Duration| 100.0 * time.as_secs_f64() / wall.as_secs_f64();
                let whole = recorded["frames"] == json!(sent) && played.dropped[1] == 0;
                let detail = json!({
                    "processor-ms": ms(used),
                    "guest-on-the-wall-clock-percent": share(recorder.clock.total()),
                    "longest-turn-ms": ms(recorder.clock.longest()),
                    "recorded": recorded,
                });
                number(share(used), "%", whole && share(used) <= 5.0, detail)
            }
            _ => Outcome::NotRun("guest-opus was not built".to_owned()),
        };
        Ok((audio, opus))
    }

    async fn version_skew(&self) -> Result<Outcome> {
        let next = self.component("spike_guest_next.wasm")?;
        let (now, labels, shown) = ("now", "labels", "shown");

        // Built for 0.1.1 and a draft, run on 0.1.0.
        let older = self
            .start_as(&next, Api::V0_1_0, Services::default())
            .await?;
        let on_older = older.ask("probe", json!({})).await?;
        let none = [now, labels, shown]
            .iter()
            .all(|name| on_older[name].is_null());

        // The same plugin where two of the three exist.
        let newer = self
            .start_as(&next, Api::V0_1_1, Services::default())
            .await?;
        let on_newer = newer.ask("probe", json!({})).await?;
        let two =
            on_newer[now].is_u64() && on_newer[labels] == json!(3) && on_newer[shown].is_null();

        // A call to what is missing traps, and says what it was.
        let mut forced = json!({});
        let mut traps = true;
        for name in ["host.now", "labels.count", "notify.show"] {
            let careless = self
                .start_as(&next, Api::V0_1_0, Services::default())
                .await?;
            let answer = careless.ask("probe", json!({ "force": name })).await;
            traps &= matches!(answer, Err(Failure::Ended(_)));
            forced[name] = match answer {
                Err(Failure::Ended(end)) => json!(format!("{:?}", end.why)),
                other => json!(format!("{other:?}")),
            };
        }

        // Built for 0.1.0, run on 0.1.1, with a field it never heard of.
        let old = self
            .start_as(&self.guest, Api::V0_1_1, Services::default())
            .await?;
        let call = json!({
            "id": "1", "attempt": 0, "added-later": { "depth": [1, 2] },
            "payload": { "text": "HELLO  there", "added-later": true },
        });
        let hook = old.deliver("1", "hook", call).await?;
        let rewritten = hook["text"] == json!("Hello there");

        let detail = json!({
            "newer-on-older": on_older, "newer-on-newer": on_newer,
            "called-anyway": forced, "older-on-newer": hook,
        });
        Ok(yes(none && two && traps && rewritten, detail))
    }

    async fn task_outlives_dispatch(&self) -> Result<Outcome> {
        let plugin = self.start(Services::default()).await?;
        plugin.ask("queue", json!({ "items": 3 })).await?;
        // Nobody is being served now; longer than a turn may last.
        tokio::time::sleep(TURN + Duration::from_millis(500)).await;
        let start = Instant::now();
        let first = plugin
            .ask("wake", json!({ "text": "a", "wait": true }))
            .await?;
        let answered_in = start.elapsed();
        // The next one does not wait: the task works on with no dispatch open.
        plugin.ask("wake", json!({ "text": "b" })).await?;
        let after_answer = plugin.ask("woken", json!({})).await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        plugin.ask("wake", json!({ "text": "c" })).await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let woken = plugin.ask("woken", json!({})).await?;
        let pass = first["done"] == json!("did a")
            && after_answer == json!(["did a"])
            && woken == json!(["did a", "did b", "did c"]);
        Ok(yes(
            pass,
            json!({ "first-answered-in-ms": ms(answered_in), "woken": woken }),
        ))
    }

    async fn requests(&self) -> Result<Outcome> {
        let http = self.http().await?;
        let cli = self.cli().await?;
        let on_time = http
            .gaps
            .iter()
            .all(|gap| *gap >= Duration::from_millis(150));
        let pass = http.pieces == ["0:ping\n", "1:ping\n", "2:ping\n"] && on_time && cli;
        let detail = json!({
            "http-pieces": http.pieces,
            "http-gaps-ms": http.gaps.iter().map(|gap| ms(*gap)).collect::<Vec<_>>(),
            "cli-echoes-line-by-line": cli,
        });
        Ok(yes(pass, detail))
    }

    async fn http(&self) -> Result<HttpAnswer> {
        let services = Arc::new(Services::default());
        let plugins = self.plugins.handle();
        let plugin = Plugin::start(
            &self.runtime,
            plugins,
            &self.guest,
            Api::V0_1_0,
            Arc::clone(&services),
        )
        .await?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let (served, answer) = join(serve_once(&listener, &plugin, &services), post(address)).await;
        served?;
        answer
    }

    /// Another process, so that it is a real standard input: each line must
    /// come back before the next is written.
    async fn cli(&self) -> Result<bool> {
        let mut child = tokio::process::Command::new(env::current_exe()?)
            .args(["echo", "--guests"])
            .arg(&self.guests)
            .arg("--cache")
            .arg(self.scratch.join("cache"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut stdin = child.stdin.take().ok_or_else(|| format_err!("no stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format_err!("no stdout"))?;
        let mut lines = BufReader::new(stdout).lines();
        let talk = async {
            for line in ["one", "two", "three"] {
                stdin.write_all(format!("{line}\n").as_bytes()).await?;
                stdin.flush().await?;
                if lines.next_line().await?.as_deref() != Some(line) {
                    return Ok(false);
                }
            }
            drop(stdin);
            Ok::<_, wasmtime::Error>(lines.next_line().await?.is_none())
        };
        let echoed = tokio::time::timeout(Duration::from_secs(60), talk).await??;
        Ok(echoed && child.wait().await?.success())
    }

    async fn hardened_runtime(&self) -> Result<Outcome> {
        if !cfg!(target_os = "macos") {
            return Ok(Outcome::NotRun("macOS only".to_owned()));
        }
        let exe = env::current_exe()?;
        let shown = tokio::process::Command::new("codesign")
            .args(["--display", "--verbose=2", "--entitlements", "-", "--xml"])
            .arg(&exe)
            .output()
            .await?;
        let signature = String::from_utf8_lossy(&shown.stderr).into_owned();
        if !signature.contains("(runtime)") && !signature.contains(",runtime") {
            return Ok(Outcome::NotRun(
                "not signed with the hardened runtime".to_owned(),
            ));
        }
        let plugin = self.start(Services::default()).await?;
        plugin.ask("hook", json!({ "text": "hello" })).await?;
        let entitlements = String::from_utf8_lossy(&shown.stdout).into_owned();
        let extra: Vec<&str> = entitlements
            .split("<key>")
            .skip(1)
            .filter_map(|key| key.split("</key>").next())
            .filter(|key| key.starts_with("com.apple.security.cs."))
            .collect();
        // The workflow knows from a control program.
        if env::var("SPIKE_HARDENED").as_deref() != Ok("yes") {
            let reason = "a guest ran, but this machine also runs a program that must not: \
                          the hardened runtime is not enforced here";
            return Ok(Outcome::NotRun(reason.to_owned()));
        }
        Ok(yes(true, json!({ "entitlements-upstream-lacks": extra })))
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        // The temporary folder is the system's to clean if this fails.
        let _ = fs::remove_dir_all(&self.scratch);
    }
}

fn settle(outcome: Result<Outcome>) -> Outcome {
    // A measurement that broke has failed; it was not skipped.
    outcome.unwrap_or_else(|error| yes(false, json!({ "error": format!("{error:#}") })))
}

/// Sorted times of `count` hooks, one after another.
async fn hooks(plugin: &Plugin, count: usize, pause: Duration) -> Result<Vec<Duration>> {
    let text = "Hi  Ana, the PARCEL arrives on the 3rd.  Can you be at home from 9 to 11?";
    let mut times = Vec::with_capacity(count);
    for _ in 0..count {
        let start = Instant::now();
        let answer = plugin.ask("hook", json!({ "text": text })).await?;
        times.push(start.elapsed());
        ensure!(
            answer["text"]
                .as_str()
                .is_some_and(|text| text.starts_with("Hi Ana, the Parcel")),
            "the hook answered {answer}"
        );
        if !pause.is_zero() {
            tokio::time::sleep(pause).await;
        }
    }
    times.sort();
    Ok(times)
}

/// Writes `size` bytes that do not repeat by page, and returns their sum.
fn write_blob(path: &Path, size: u64) -> Result<u64> {
    use std::io::Write as _;
    let mut file = std::io::BufWriter::new(fs::File::create(path)?);
    let piece: Vec<u8> = (0..65_521u32).map(|n| (n * 31 % 251) as u8).collect();
    let (mut left, mut sum) = (size, 0u64);
    while left > 0 {
        let part = &piece[..piece.len().min(usize::try_from(left).unwrap_or(usize::MAX))];
        file.write_all(part)?;
        sum += part.iter().map(|byte| u64::from(*byte)).sum::<u64>();
        left -= part.len() as u64;
    }
    file.flush()?;
    Ok(sum)
}

type Frames = tokio::sync::mpsc::Sender<Vec<i16>>;

fn audio() -> (Frames, Services) {
    let (tx, rx) = tokio::sync::mpsc::channel(QUEUE);
    let audio = Some(Arc::new(tokio::sync::Mutex::new(rx)));
    (
        tx,
        Services {
            audio,
            ..Services::default()
        },
    )
}

struct Played {
    sent: usize,
    /// Per queue.
    dropped: Vec<usize>,
    fullest: Vec<usize>,
}

/// Pushes both sides of a call at the pace of a call. Never waits for a
/// plugin: what does not fit is dropped, as on a real call.
async fn play_call(queues: Vec<Frames>) -> Played {
    let mut played = Played {
        sent: 0,
        dropped: vec![0; queues.len()],
        fullest: vec![0; queues.len()],
    };
    let mut clock = tokio::time::interval(FRAME);
    let start = Instant::now();
    while start.elapsed() < CALL {
        clock.tick().await;
        for side in 0..2 {
            let frame = voice(played.sent, side);
            for (n, queue) in queues.iter().enumerate() {
                if queue.try_send(frame.clone()).is_err() {
                    played.dropped[n] += 1;
                }
                played.fullest[n] = played.fullest[n].max(QUEUE - queue.capacity());
            }
            played.sent += 1;
        }
    }
    played
}

/// Something with the spectrum of a voice, so that an encoder has work: a
/// gliding pitch with harmonics, noise, and pauses. Sample 0 is the number.
fn voice(number: usize, side: usize) -> Vec<i16> {
    let first = number / 2 * SAMPLES;
    let mut noise = number as u32 | 1;
    let mut frame: Vec<i16> = (first..first + SAMPLES)
        .map(|n| {
            let t = n as f64 / 16_000.0;
            let pitch = [110.0, 190.0][side] * (1.0 + 0.05 * (t * 1.7).sin());
            let speaking = (t * [0.9, 0.7][side]).sin() > -0.3;
            let tone: f64 = (1..=12)
                .map(|h| (t * pitch * f64::from(h) * std::f64::consts::TAU).sin() / f64::from(h))
                .sum();
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            let hiss = f64::from(noise) / f64::from(u32::MAX) - 0.5;
            let loud = if speaking {
                6000.0 * tone * (0.6 + 0.4 * (t * 19.0).sin())
            } else {
                0.0
            };
            (loud + 400.0 * hiss) as i16
        })
        .collect();
    frame[0] = number as i16;
    frame
}

struct HttpAnswer {
    pieces: Vec<String>,
    gaps: Vec<Duration>,
}

/// As much HTTP/1.1 as one request needs.
async fn serve_once(listener: &TcpListener, plugin: &Plugin, services: &Services) -> Result<()> {
    let (socket, _) = listener.accept().await?;
    let (reader, mut writer) = socket.into_split();
    let mut reader = BufReader::new(reader);
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;

    let (request, mut input, response) = request();
    lock(&services.requests).insert("request-1".to_owned(), request);
    input.send(body).await?;
    drop(input);
    let answer = async {
        let mut response = response.await?;
        let head: Value = serde_json::from_str(&response.head)?;
        let head = format!(
            "HTTP/1.1 {} OK\r\ncontent-type: {}\r\ntransfer-encoding: chunked\r\n\r\n",
            head["status"],
            head["content-type"]
                .as_str()
                .unwrap_or("application/octet-stream"),
        );
        writer.write_all(head.as_bytes()).await?;
        while let Some(piece) = response.body.next().await {
            writer
                .write_all(format!("{:x}\r\n", piece.len()).as_bytes())
                .await?;
            writer.write_all(&piece).await?;
            writer.write_all(b"\r\n").await?;
        }
        writer.write_all(b"0\r\n\r\n").await?;
        Ok::<_, wasmtime::Error>(())
    };
    let call = json!({ "id": "request-1", "payload": { "method": "POST", "path": "/echo" } });
    let (done, answered) = join(plugin.deliver("request-1", "http", call), answer).await;
    answered?;
    ensure!(
        done? == json!({ "echoed": 4 }),
        "the plugin read another body"
    );
    Ok(())
}

async fn post(address: std::net::SocketAddr) -> Result<HttpAnswer> {
    let mut socket = TcpStream::connect(address).await?;
    let request = "POST /echo HTTP/1.1\r\nhost: localhost\r\ncontent-length: 4\r\n\r\nping";
    socket.write_all(request.as_bytes()).await?;
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    while line != "\r\n" {
        line.clear();
        ensure!(
            reader.read_line(&mut line).await? > 0,
            "the answer has no body"
        );
    }
    let (mut pieces, mut gaps, mut last) = (Vec::new(), Vec::new(), None::<Instant>);
    loop {
        line.clear();
        reader.read_line(&mut line).await?;
        let size = usize::from_str_radix(line.trim_end(), 16)?;
        if size == 0 {
            return Ok(HttpAnswer { pieces, gaps });
        }
        let mut piece = vec![0; size + 2];
        reader.read_exact(&mut piece).await?;
        piece.truncate(size);
        pieces.push(String::from_utf8(piece)?);
        if let Some(last) = last.replace(Instant::now()) {
            gaps.push(last.elapsed());
        }
    }
}
