//! The clock running guests are interrupted by.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, Thread};
use std::time::Duration;

use wasmtime::Engine;

/// Moves the engine's epoch every tick, and only while a guest runs: idle
/// plugins do not wake the computer up.
pub(super) struct Ticker {
    shared: Arc<Shared>,
    thread: Thread,
    tick: Duration,
}

struct Shared {
    running: AtomicUsize,
    stop: AtomicBool,
}

impl Ticker {
    pub(super) fn start(engine: &Engine, tick: Duration) -> io::Result<Arc<Self>> {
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
        Ok(Arc::new(Self {
            shared,
            thread,
            tick,
        }))
    }

    pub(super) fn guest_runs(&self) {
        if self.shared.running.fetch_add(1, Ordering::SeqCst) == 0 {
            self.thread.unpark();
        }
    }

    pub(super) fn guest_rests(&self) {
        self.shared.running.fetch_sub(1, Ordering::SeqCst);
    }

    pub(super) fn tick(&self) -> Duration {
        self.tick
    }

    /// Guests in the middle of a turn.
    #[cfg(test)]
    pub(super) fn running(&self) -> usize {
        self.shared.running.load(Ordering::SeqCst)
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.thread.unpark();
    }
}
