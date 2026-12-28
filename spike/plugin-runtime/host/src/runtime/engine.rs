//! The one engine of the process and the clock its guests are interrupted by.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, Thread};
use std::time::Duration;

use wasmtime::{Config, Engine, Result};

/// What every engine of the host is configured with. An artifact of the
/// cache loads only into an engine that has the same.
pub fn config() -> Config {
    let mut config = Config::new();
    config
        .wasm_component_model_async(true)
        .concurrency_support(true)
        .epoch_interruption(true)
        // Nothing prints a guest's trace with its source lines.
        .generate_address_map(false);
    config
}

/// The threads every plugin of the process runs on, apart from everything
/// else's.
///
/// A busy guest yields at each tick and is at once ready again, on the queue
/// of its own thread. Tokio looks at the shared queue, where work from other
/// threads arrives, only every so many tasks while a thread has work of its
/// own, and with guests that take a whole tick each that is seconds. An
/// interval of 1 lets another plugin in at the next tick.
pub fn threads(count: usize) -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(count)
        .thread_name("parlo-plugins")
        .global_queue_interval(1)
        .enable_all()
        .build()
}

/// An engine with its ticker. Clone the `Arc`; make one per process.
pub struct Runtime {
    pub engine: Engine,
    pub ticker: Ticker,
}

impl Runtime {
    pub fn new(config: &Config, tick: Duration) -> Result<Arc<Self>> {
        let engine = Engine::new(config)?;
        let ticker = Ticker::start(&engine, tick)?;
        Ok(Arc::new(Self { engine, ticker }))
    }
}

/// Moves the engine's epoch every tick, and only while a guest runs: an idle
/// host does not wake up for it.
pub struct Ticker {
    shared: Arc<Shared>,
    thread: Thread,
    tick: Duration,
}

struct Shared {
    running: AtomicUsize,
    stop: AtomicBool,
}

impl Ticker {
    fn start(engine: &Engine, tick: Duration) -> Result<Self> {
        let shared = Arc::new(Shared {
            running: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
        });
        let engine = engine.weak();
        let thread = thread::Builder::new()
            .name("parlo-plugin-tick".to_owned())
            .spawn({
                let shared = Arc::clone(&shared);
                move || {
                    while !shared.stop.load(Ordering::Relaxed) {
                        if shared.running.load(Ordering::SeqCst) == 0 {
                            thread::park();
                            continue;
                        }
                        thread::sleep(tick);
                        let Some(engine) = engine.upgrade() else {
                            return;
                        };
                        engine.increment_epoch();
                    }
                }
            })?
            .thread()
            .clone();
        Ok(Self {
            shared,
            thread,
            tick,
        })
    }

    pub(super) fn guest_runs(&self) {
        if self.shared.running.fetch_add(1, Ordering::SeqCst) == 0 {
            self.thread.unpark();
        }
    }

    pub(super) fn guest_rests(&self) {
        self.shared.running.fetch_sub(1, Ordering::SeqCst);
    }

    pub fn tick(&self) -> Duration {
        self.tick
    }

    /// Guests in the middle of a turn.
    pub fn running(&self) -> usize {
        self.shared.running.load(Ordering::SeqCst)
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.thread.unpark();
    }
}
