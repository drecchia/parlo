//! Runs `tests/guest.wat`, a plugin that misbehaves on request.

use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard};

use serde_json::json;
use tokio::sync::Semaphore;
use tokio::time::{sleep, timeout};

use super::*;
use crate::plugins::engine::{Answer, Delivery, Kind, Place};
use crate::plugins::install::guard::{Guard, Left};
use crate::plugins::types::{Call, code};

const PLUGIN: &str = "test.guest";
/// Far more than anything here takes, also on a busy machine.
const PATIENCE: Duration = Duration::from_secs(60);

/// Answers `ensure-local` when the test lets it.
struct Host {
    /// A permit answers one call.
    answers: Semaphore,
    answer: Mutex<String>,
    seen: Mutex<Seen>,
}

#[derive(Default)]
struct Seen {
    /// Of the deliveries that called.
    calls: Vec<Option<Origin>>,
    waiting: usize,
    ended: Vec<u64>,
    log: Vec<(Level, String)>,
}

impl Host {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            answers: Semaphore::new(0),
            answer: Mutex::new("{}".to_owned()),
            seen: Mutex::default(),
        })
    }

    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap()
    }

    async fn until(&self, done: impl Fn(&Seen) -> bool) {
        until(|| done(&self.seen())).await;
    }
}

struct Waiting(Arc<Host>);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.seen().waiting -= 1;
    }
}

struct Api(Arc<Host>);

impl HostApi for Api {
    fn has(&self, name: &str) -> bool {
        name == "event:message.stored"
    }

    fn log(&self, level: Level, text: &str) {
        self.0.seen().log.push((level, text.to_owned()));
    }

    fn call(&self, call: HostCall) -> BoxFuture<Result<String, Error>> {
        assert_eq!(call.function, Function::EnsureLocal);
        let host = Arc::clone(&self.0);
        {
            let mut seen = host.seen();
            seen.calls.push(call.from.as_deref().cloned());
            seen.waiting += 1;
        }
        let waiting = Waiting(Arc::clone(&host));
        Box::pin(async move {
            let _waiting = waiting;
            host.answers.acquire().await.unwrap().forget();
            Ok(host.answer.lock().unwrap().clone())
        })
    }

    fn now_ms(&self) -> i64 {
        jiff::Timestamp::now().as_millisecond()
    }

    fn instance_ended(&self, instance: u64) {
        self.0.seen().ended.push(instance);
    }
}

struct Fixture {
    runtime: Arc<Runtime>,
    component: Arc<dyn Component>,
    host: Arc<Host>,
    guard: Guard,
    folder: tempfile::TempDir,
}

fn wasm() -> Vec<u8> {
    wat::parse_str(include_str!("tests/guest.wat")).unwrap()
}

fn fixture(limits: Limits) -> Fixture {
    fixture_of(&wasm(), limits).unwrap()
}

fn fixture_of(wasm: &[u8], limits: Limits) -> Result<Fixture, Why> {
    let folder = tempfile::tempdir().unwrap();
    let runtime = Runtime::open(folder.path().join("compiled"), limits).unwrap();
    let guard = Guard::new(folder.path().join("running"), &Left::default());
    let host = Host::new();
    let api = Arc::new(Api(Arc::clone(&host)));
    let mark = guard.mark(PLUGIN).unwrap();
    let component = runtime.compile(PLUGIN, wasm, mark, api)?;
    Ok(Fixture {
        runtime,
        component,
        host,
        guard,
        folder,
    })
}

impl Fixture {
    async fn start(&self) -> Arc<dyn Instance> {
        within(self.component.start()).await.unwrap()
    }

    /// Whether a crash right now would be blamed on the plugin.
    fn marked(&self) -> bool {
        !Left::read(&self.folder.path().join("running"))
            .running
            .is_empty()
    }
}

/// A delivery about `chat` that makes the guest do `letter`.
fn delivery(letter: char, chat: &str) -> Delivery {
    Delivery {
        kind: Kind::Event,
        chat: Some(ChatRef {
            account: "1".to_owned(),
            chat: chat.to_owned(),
        }),
        call: Call {
            id: letter.to_string(),
            account: Some("1".to_owned()),
            attempt: 0,
            payload: json!({ "do": format!("@{letter}") }),
        },
        began: Some(7),
    }
}

async fn within<T>(future: impl Future<Output = T>) -> T {
    timeout(PATIENCE, future).await.expect("it hangs")
}

async fn until(done: impl Fn() -> bool) {
    within(async {
        while !done() {
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
}

fn error_code(answer: Answer) -> Option<String> {
    answer?.err().map(|error| error.code)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_trap_ends_the_instance_and_names_who_did_it() {
    let fixture = fixture(Limits::default());
    let instance = fixture.start().await;
    let before = instance.dispatch(delivery('h', "a"));
    fixture.host.until(|seen| seen.waiting == 1).await;
    let trap = instance.dispatch(delivery('t', "b"));
    assert_eq!(within(trap).await, None);
    assert_eq!(within(before).await, None);

    let end = within(instance.ended()).await;
    assert!(matches!(end.why, Why::Trapped(_)), "{end:?}");
    assert_eq!(end.culprit.as_deref(), Some("t"));
    {
        let seen = fixture.host.seen();
        assert_eq!(
            (seen.waiting, seen.ended.len()),
            (0, 1),
            "all it held is gone"
        );
    }
    // Too late for this one, and the next is as good as new.
    assert_eq!(within(instance.dispatch(delivery('k', "a"))).await, None);
    let next = fixture.start().await;
    assert!(matches!(
        within(next.dispatch(delivery('k', "a"))).await,
        Some(Ok(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_left_behind_is_blamed_on_its_delivery() {
    let fixture = fixture(Limits::default());
    let instance = fixture.start().await;
    let left = within(instance.dispatch(delivery('b', "a"))).await;
    assert!(matches!(left, Some(Ok(_))));
    let sibling = instance.dispatch(delivery('h', "b"));
    fixture.host.until(|seen| seen.waiting == 2).await;
    {
        let seen = fixture.host.seen();
        let from = seen.calls[0].as_ref().unwrap();
        assert_eq!((from.id.as_str(), from.began), ("b", Some(7)));
        assert_eq!(from.chat.as_ref().unwrap().chat, "a");
    }
    fixture.host.answers.add_permits(1);
    assert_eq!(within(sibling).await, None);
    assert_eq!(within(instance.ended()).await.culprit.as_deref(), Some("b"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_that_never_gives_way_is_ended_and_others_go_on() {
    let fixture = fixture(Limits {
        tick: Duration::from_millis(10),
        turn: Duration::from_millis(300),
        ..Limits::default()
    });
    let (busy, other) = (fixture.start().await, fixture.start().await);
    // Waiting is not running: this one is over the limit and unharmed.
    let waits = other.dispatch(delivery('h', "a"));
    fixture.host.until(|seen| seen.waiting == 1).await;
    let spins = busy.dispatch(delivery('s', "a"));
    let mut answered = 0;
    let ended = busy.ended();
    let end = {
        tokio::pin!(ended);
        loop {
            tokio::select! {
                end = &mut ended => break end,
                answer = other.dispatch(delivery('k', "b")) => {
                    assert!(matches!(answer, Some(Ok(_))));
                    answered += 1;
                }
            }
        }
    };
    assert_eq!(end.why, Why::TurnTooLong);
    assert_eq!(end.culprit.as_deref(), Some("s"));
    assert_eq!(within(spins).await, None);
    assert!(answered > 0);
    fixture.host.answers.add_permits(1);
    assert!(matches!(within(waits).await, Some(Ok(_))));
    until(|| fixture.runtime.ticker.running() == 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_that_takes_too_much_memory_is_ended() {
    let fixture = fixture(Limits {
        memory: 8 << 20,
        ..Limits::default()
    });
    let instance = fixture.start().await;
    assert_eq!(within(instance.dispatch(delivery('g', "a"))).await, None);
    assert_eq!(within(instance.ended()).await.why, Why::OutOfMemory);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_does_not_fit_is_an_error() {
    let fixture = fixture(Limits {
        memory: 8 << 20,
        calls: 1,
        ..Limits::default()
    });
    let instance = fixture.start().await;
    *fixture.host.answer.lock().unwrap() = "x".repeat(4 << 20);
    let large = instance.dispatch(delivery('h', "a"));
    fixture.host.until(|seen| seen.waiting == 1).await;
    // And one call more than it may have open.
    let second = within(instance.dispatch(delivery('h', "a"))).await;
    assert_eq!(error_code(second).as_deref(), Some(code::RATE_LIMITED));
    fixture.host.answers.add_permits(1);
    assert_eq!(
        error_code(within(large).await).as_deref(),
        Some(code::TOO_LARGE)
    );
    assert!(matches!(
        within(instance.dispatch(delivery('k', "a"))).await,
        Some(Ok(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_chat_fails_its_calls_and_no_others() {
    let fixture = fixture(Limits::default());
    let instance = fixture.start().await;
    let gone = instance.dispatch(delivery('h', "a"));
    let stays = instance.dispatch(delivery('h', "b"));
    // Its handler has answered; the task it left is still calling.
    assert!(matches!(
        within(instance.dispatch(delivery('l', "a"))).await,
        Some(Ok(_))
    ));
    fixture.host.until(|seen| seen.waiting == 3).await;

    instance.cancel(&Place::Chat(ChatRef {
        account: "1".to_owned(),
        chat: "a".to_owned(),
    }));
    assert_eq!(error_code(within(gone).await).as_deref(), Some(code::GONE));
    fixture.host.until(|seen| seen.waiting == 1).await;

    instance.cancel(&Place::Account("2".to_owned()));
    fixture.host.answers.add_permits(1);
    assert!(matches!(within(stays).await, Some(Ok(_))));
}

#[test]
fn what_a_request_names_decides_whose_it_is() {
    let chat = |chat: &str| ChatRef {
        account: "1".to_owned(),
        chat: chat.to_owned(),
    };
    let from = Origin {
        id: "x".to_owned(),
        chat: Some(chat("a")),
        began: None,
    };
    let concerns =
        |place: &Place, request: &str| about::About::read(request).concerns(place, Some(&from));
    let about = |place: &Place, request: serde_json::Value| concerns(place, &request.to_string());
    let (a, b) = (Place::Chat(chat("a")), Place::Chat(chat("b")));
    let of_b = json!({ "message": { "account": "1", "chat": "b", "id": "m" } });
    assert!(about(&b, of_b.clone()) && !about(&a, of_b));
    // Names no chat: the delivery's.
    assert!(about(&a, json!({ "blob": "x" })) && !about(&b, json!({ "blob": "x" })));
    // The plugin's own data names nothing.
    let put = json!({ "ops": [{
        "owner": { "account": "1", "chat": "a" },
        "value": { "account": "1", "chat": "b" }
    }] });
    assert!(about(&a, put.clone()) && !about(&b, put));
    let account = Place::Account("2".to_owned());
    assert!(about(&account, json!({ "account": "2", "key": "k" })));
    assert!(!about(&account, json!({ "key": "k" })));
    // What the host might read and this cannot is given up too.
    let deep = format!(
        r#"{{"x":{}{},"message":{{"account":"1","chat":"b","id":"m"}}}}"#,
        "[".repeat(500),
        "]".repeat(500)
    );
    let twice = r#"{"account":"1","account":"3","key":"k"}"#;
    let crowd = format!("[{}0]", r#"{"account":"3"},"#.repeat(5000));
    for request in [deep.as_str(), twice, &crowd, "{", ""] {
        assert!(
            concerns(&b, request),
            "{}",
            &request[..request.len().min(40)]
        );
    }
    let settings = json!({ "key": "auto", "chat": { "account": "1", "chat": "b" } });
    assert!(about(&b, settings.clone()) && !about(&a, settings));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_starts_without_a_function_this_parlo_lacks() {
    let fixture = fixture(Limits::default());
    let instance = fixture.start().await;
    assert!(matches!(
        within(instance.dispatch(delivery('k', "a"))).await,
        Some(Ok(_))
    ));
    assert_eq!(within(instance.dispatch(delivery('m', "a"))).await, None);
    let Why::Trapped(why) = within(instance.ended()).await.why else {
        panic!("not a trap");
    };
    assert!(why.contains("parlo:plugin/later@0.1.0#anything"), "{why}");
}

#[test]
fn has_answers_for_what_is_there() {
    let limits = Limits::default();
    let budget = limiter::Budget::new(limits.memory);
    let api: Arc<dyn HostApi> = Arc::new(Api(Host::new()));
    let log = Arc::new(Log::new(Arc::clone(&api), Instant::now()));
    let calls = link::Calls::new(api, log, Arc::new(Activity::new()), 0, limits, budget);
    for name in [
        "host.log",
        "store.batch",
        "media.ensure-local",
        "event:message.stored",
    ] {
        assert!(calls.has(name), "{name}");
    }
    for name in ["later.anything", "store", "event:chat.sang", ""] {
        assert!(!calls.has(name), "{name}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_does_not_wait_for_the_guest() {
    let fixture = fixture(Limits {
        turn: PATIENCE * 2,
        ..Limits::default()
    });
    // One that runs, and one that keeps the host busy.
    for letter in ['s', 'r'] {
        let instance = fixture.start().await;
        let spins = instance.dispatch(delivery(letter, "a"));
        until(|| fixture.runtime.ticker.running() == 1).await;
        sleep(Duration::from_millis(200)).await;
        instance.stop();
        let end = within(instance.ended()).await;
        assert_eq!((end.why, end.culprit), (Why::Stopped, None), "{letter}");
        assert_eq!(within(spins).await, None);
        until(|| fixture.runtime.ticker.running() == 0).await;
    }
}

/// The host's work for a guest is the guest's time, and guest code the host
/// calls to return its result starts no new turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_guest_does_not_escape_its_turn_through_the_host() {
    let fixture = fixture(Limits {
        tick: Duration::from_millis(10),
        turn: Duration::from_millis(300),
        ..Limits::default()
    });
    let instance = fixture.start().await;
    assert_eq!(within(instance.dispatch(delivery('r', "a"))).await, None);
    assert_eq!(within(instance.ended()).await.why, Why::TurnTooLong);

    // Nor does it get the host to work for long in one call.
    let instance = fixture.start().await;
    assert_eq!(within(instance.dispatch(delivery('n', "a"))).await, None);
    let why = within(instance.ended()).await.why;
    assert!(
        matches!(&why, Why::Trapped(why) if why.contains("exceeds limit")),
        "{why:?}"
    );
}

/// Many plugins with a little work each: the time one stands in line for a
/// thread is not its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standing_in_line_is_not_running() {
    const PLUGINS: usize = 60;
    // What the work takes here and now, and a limit well above it, for a
    // machine that has more to do by then. In line on two threads they stand
    // twice as long as that.
    let alone = {
        let fixture = fixture(Limits::default());
        let instance = fixture.start().await;
        let start = Instant::now();
        let answer = within(instance.dispatch(delivery('c', "a"))).await;
        assert!(matches!(answer, Some(Ok(_))));
        start.elapsed()
    };
    let fixture = fixture(Limits {
        tick: Duration::from_millis(5),
        turn: alone * 15,
        ..Limits::default()
    });
    let mut instances = Vec::new();
    for _ in 0..PLUGINS {
        instances.push(fixture.start().await);
    }
    let answers: Vec<_> = instances
        .iter()
        .map(|instance| tokio::spawn(instance.dispatch(delivery('c', "a"))))
        .collect();
    for answer in answers {
        assert!(matches!(within(answer).await.unwrap(), Some(Ok(_))));
    }
}

/// It gives way all the time, so no turn of it is long.
#[tokio::test(flavor = "multi_thread")]
async fn a_guest_that_never_rests_is_slowed_down() {
    let limits = Limits {
        tick: Duration::from_millis(10),
        busy: Duration::from_millis(200),
        share: 0.25,
        ..Limits::default()
    };
    let slack = Duration::from_millis(150);
    let folder = tempfile::tempdir().unwrap();
    let runtime = Runtime::open(folder.path().join("compiled"), limits.clone()).unwrap();
    let guard = Guard::new(folder.path().join("running"), &Left::default());
    let start = Instant::now();
    let plugin = Arc::new(Plugin {
        linked: {
            let component = wasmtime::component::Component::new(&runtime.engine, wasm()).unwrap();
            link::link(&runtime.engine, &component).unwrap()
        },
        weight: 0,
        mark: guard.mark(PLUGIN).unwrap(),
        log: Arc::new(Log::new(Arc::new(Api(Host::new())), start)),
        share: Share::new(&limits, start),
        api: Arc::new(Api(Host::new())),
        runtime,
    });
    let start = Instant::now();
    let instance = within(instance::start(Arc::clone(&plugin))).await.unwrap();
    let yields = within(instance.dispatch(delivery('y', "a"))).await;
    assert!(matches!(yields, Some(Ok(_))));
    sleep(Duration::from_secs(2)).await;
    // It is still served.
    let answer = within(instance.dispatch(delivery('k', "a"))).await;
    assert!(matches!(answer, Some(Ok(_))));
    let used = *plugin.share.used.lock().unwrap();
    let allowed = limits.busy + start.elapsed().mul_f64(limits.share) + slack;
    assert!(used <= allowed, "{used:?} of {allowed:?}");
    assert!(used >= limits.busy, "it is slowed, not stopped: {used:?}");
    instance.stop();
    within(instance.ended()).await;
}

/// Recording a call takes 4 % of a core (M18), and at its worst, on a machine
/// that is busy otherwise, 8 %. It must never be made to rest.
#[test]
fn recording_a_long_call_is_not_slowed_down() {
    let start = Instant::now();
    let share = Share::new(&Limits::default(), start);
    let frame = Duration::from_millis(60);
    for number in 0..(3 * 60 * 60 * 1000 / 60) {
        let now = start + frame * number;
        assert_eq!(share.rest(now), None);
        share.ran(frame.mul_f64(0.08), now);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_that_logs_without_end_fills_nothing() {
    let fixture = fixture(Limits::default());
    let start = Instant::now();
    let instance = fixture.start().await;
    for _ in 0..3 {
        let answer = within(instance.dispatch(delivery('w', "a"))).await;
        assert!(matches!(answer, Some(Ok(_))));
    }
    instance.stop();
    within(instance.ended()).await;
    let seconds = start.elapsed().as_secs() as usize + 1;
    let seen = fixture.host.seen();
    let most = (logs::BURST + 1) as usize + seconds * logs::PER_SECOND as usize;
    assert!(seen.log.len() <= most, "{} lines", seen.log.len());
    // None goes missing without a word.
    let written = seen.log.iter().filter(|(_, text)| text == "null").count();
    let dropped: usize = seen
        .log
        .iter()
        .filter_map(|(_, text)| {
            text.strip_prefix("Dropped ")?
                .split(' ')
                .next()?
                .parse::<usize>()
                .ok()
        })
        .sum();
    assert_eq!(written + dropped, 3000);
}

#[test]
fn standard_error_goes_through_the_same_gate() {
    use wasmtime_wasi::cli::StdoutStream as _;
    use wasmtime_wasi_io::bytes::Bytes;
    let host = Host::new();
    let log = Arc::new(Log::new(Arc::new(Api(Arc::clone(&host))), Instant::now()));
    let stderr = link::stderr(Arc::clone(&log));
    let mut stream = stderr.p2_stream();
    stream.write(Bytes::from_static(b"panicked at ")).unwrap();
    let mut other = stderr.p2_stream();
    other.write(Bytes::from("line 1\n\n".to_owned())).unwrap();
    assert_eq!(
        host.seen().log,
        [(Level::Error, "panicked at line 1".to_owned())]
    );
    // Within what one write may bring, and more lines than are taken.
    for _ in 0..10 {
        stream.write(Bytes::from("a\n".repeat(2000))).unwrap();
    }
    assert!(host.seen().log.len() < 1000);
    stream.write(Bytes::from(vec![b'x'; 5000])).unwrap_err();
    stream.write(Bytes::from_static(b"its last words")).unwrap();
    drop((stream, other, stderr));
    log.settle();
    let last = host.seen().log.last().unwrap().1.clone();
    assert!(last.starts_with("Dropped "), "{last}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_larger_than_any_is_refused() {
    let fixture = fixture(Limits::default());
    let instance = fixture.start().await;
    let answer = within(instance.dispatch(delivery('z', "a"))).await;
    assert_eq!(error_code(answer).as_deref(), Some(code::TOO_LARGE));
    assert!(fixture.host.seen().calls.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_holds_only_so_many_handles() {
    let fixture = fixture(Limits::default());
    let instance = fixture.start().await;
    assert_eq!(within(instance.dispatch(delivery('j', "a"))).await, None);
    assert!(matches!(
        within(instance.ended()).await.why,
        Why::Trapped(_)
    ));
}

/// Globals and functions cost memory in every instance, and Wasmtime says so
/// to nobody.
#[tokio::test(flavor = "multi_thread")]
async fn a_component_that_is_large_only_when_it_runs_does_not_start() {
    let limits = Limits {
        memory: 8 << 20,
        ..Limits::default()
    };
    let component = |module: &str, instances: usize| {
        let instances = "(core instance (instantiate $m))".repeat(instances);
        let text = format!("(component (core module $m {module}) {instances})");
        wat::parse_str(text).unwrap()
    };
    let start = async |wasm: &[u8]| {
        let fixture = fixture_of(wasm, limits.clone()).unwrap();
        within(fixture.component.start()).await.err().unwrap()
    };
    let globals = "(global i32 (i32.const 0))".repeat(20_000);
    let functions = "(func)".repeat(20_000);
    for module in [globals, functions] {
        assert_eq!(start(&component(&module, 60)).await, Why::OutOfMemory);
        // What stops this one is that it is no plugin.
        assert_ne!(start(&component(&module, 1)).await, Why::OutOfMemory);
    }
    let Why::Trapped(why) = start(&component("", 65)).await else {
        panic!("too many instances");
    };
    assert!(why.contains("instance"), "{why}");
}

/// Each level makes ten of the one below. Compiling the last one would take
/// hours, under the mark and with every other plugin waiting.
#[test]
fn a_component_that_unfolds_without_end_is_not_compiled() {
    let nested = |depth: usize| {
        let mut text =
            "(component $c0 (core module $m) (core instance (instantiate $m)))".to_owned();
        for level in 1..=depth {
            let below = level - 1;
            let made = format!("(instance (instantiate $c{below}))").repeat(10);
            text = format!("(component $c{level} {text} {made})");
        }
        wat::parse_str(text).unwrap()
    };
    let refusal = fixture_of(&nested(10), Limits::default()).err();
    assert!(
        matches!(&refusal, Some(Why::Trapped(why)) if why.contains("nests")),
        "{refusal:?}"
    );
    assert!(fixture_of(&nested(2), Limits::default()).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_that_waits_for_ever_does_not_keep_an_instance() {
    let fixture = fixture(Limits::default());
    let instance = fixture.start().await;
    let long = Duration::from_millis(100);
    // A call to the host is work, however long it takes.
    let left = within(instance.dispatch(delivery('l', "a"))).await;
    assert!(matches!(left, Some(Ok(_))));
    fixture.host.until(|seen| seen.waiting == 1).await;
    let early = timeout(long * 5, instance.idle(long)).await;
    assert!(early.is_err(), "a call is open");
    fixture.host.answers.add_permits(1);
    within(instance.idle(long)).await;

    let start = Instant::now();
    let left = within(instance.dispatch(delivery('f', "a"))).await;
    assert!(matches!(left, Some(Ok(_))));
    within(instance.idle(long)).await;
    assert!(start.elapsed() >= long, "it had just run");
}

/// A plugin that only waits is not to blame for a crash.
#[tokio::test(flavor = "multi_thread")]
async fn it_is_marked_while_it_runs_and_not_while_it_waits() {
    let fixture = fixture(Limits {
        turn: PATIENCE * 2,
        ..Limits::default()
    });
    assert!(!fixture.marked(), "compiling is over");
    let instance = fixture.start().await;
    let _waits = instance.dispatch(delivery('h', "a"));
    fixture.host.until(|seen| seen.waiting == 1).await;
    until(|| !fixture.marked()).await;
    let _spins = instance.dispatch(delivery('s', "a"));
    until(|| fixture.marked()).await;
    instance.stop();
    within(instance.ended()).await;
    assert!(!fixture.marked());
    fixture.guard.close();
}

#[test]
fn compiled_plugins_are_kept_until_they_are_old() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().join("compiled");
    let files = |of: &std::path::Path| -> BTreeSet<String> {
        std::fs::read_dir(of)
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    };
    let engine = Engine::new(&config()).unwrap();
    let cache = Cache::open(root.clone(), &engine);
    let ours = root.join(files(&root).pop_first().unwrap()).join(PLUGIN);
    let load = |wasm: &[u8]| drop(cache.open_folder().load(&engine, PLUGIN, wasm).unwrap());

    let first = wasm();
    load(&first);
    let kept = files(&ours);
    assert_eq!(kept.len(), 1);
    let artifact = ours.join(kept.first().unwrap());
    let written = || std::fs::metadata(&artifact).unwrap().modified().unwrap();
    let compiled = written();
    load(&first);
    assert_eq!(written(), compiled, "compiled once");

    // One bad byte, which would run.
    let whole = std::fs::read(&artifact).unwrap();
    let mut damaged = whole.clone();
    let middle = damaged.len() / 2;
    damaged[middle] ^= 1;
    std::fs::write(&artifact, damaged).unwrap();
    std::fs::write(ours.join("left-by-a-crash.partial"), b"half a fi").unwrap();
    load(&first);
    assert_eq!(files(&ours), kept);
    assert!(std::fs::read(&artifact).unwrap() == whole, "mended");

    // An update: other bytes, and the old ones go.
    let second = wat::parse_str("(component)").unwrap();
    load(&second);
    let updated = files(&ours);
    assert!(updated.len() == 1 && updated != kept);

    // Another Wasmtime, or another configuration of it.
    let other = Engine::new(config().epoch_interruption(false)).unwrap();
    let theirs = Cache::open(root.clone(), &other);
    assert!(!ours.exists());
    let folder = theirs.open_folder();
    drop(folder.load(&other, PLUGIN, &first).unwrap());
    folder.forget(PLUGIN).unwrap();
    folder.forget(PLUGIN).unwrap();
    let left = root.join(files(&root).pop_first().unwrap());
    assert!(files(&left).is_empty());
}

/// Another program has it open, or it cannot be written at all: the plugin is
/// compiled for this run alone.
#[test]
fn a_plugin_runs_when_what_is_compiled_cannot_be_kept() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().join("compiled");
    let engine = Engine::new(&config()).unwrap();
    let wasm = wasm();
    let load = || {
        let cache = Cache::open(root.clone(), &engine);
        let loaded = cache.open_folder().load(&engine, PLUGIN, &wasm);
        loaded.map(drop).map_err(|error| format!("{error:#}"))
    };
    load().unwrap();
    let only = |of: &std::path::Path| {
        let mut files = std::fs::read_dir(of).unwrap();
        let file = files.next().unwrap().unwrap().path();
        assert!(files.next().is_none());
        file
    };
    let ours = only(&only(&root));
    let artifact = only(&ours);
    #[cfg(windows)]
    for shared_to_read in [false, true] {
        let file = crate::plugins::install::tests::held(&artifact, shared_to_read);
        load().unwrap();
        drop(file);
        load().unwrap();
        assert_eq!(only(&ours), artifact, "and no half of one is left");
    }
    // A folder in the place of each: it is no file to read, nor to replace.
    std::fs::remove_file(&artifact).unwrap();
    std::fs::create_dir(&artifact).unwrap();
    load().unwrap();
    assert_eq!(only(&ours), artifact);
    // And a file where a folder goes.
    std::fs::remove_dir_all(&ours).unwrap();
    std::fs::write(&ours, "").unwrap();
    load().unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    std::fs::write(&root, "").unwrap();
    load().unwrap();
}

/// Switched off and on again while it was still being compiled.
#[test]
fn a_plugin_compiled_twice_at_once_is_not_broken() {
    let folder = tempfile::tempdir().unwrap();
    let runtime = Runtime::open(folder.path().join("compiled"), Limits::default()).unwrap();
    let guard = Guard::new(folder.path().join("running"), &Left::default());
    let wasm = wasm();
    std::thread::scope(|threads| {
        for _ in 0..4 {
            threads.spawn(|| {
                let api = Arc::new(Api(Host::new()));
                let mark = guard.mark(PLUGIN).unwrap();
                runtime.compile(PLUGIN, &wasm, mark, api).unwrap();
            });
        }
    });
}
