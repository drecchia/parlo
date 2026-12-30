//! What a plugin writes into its log, by `host.log` and on standard error,
//! and how much of it is kept.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use super::bucket::Bucket;
use super::{HostApi, Level};

/// Lines at once, and lines a second after that.
pub(super) const BURST: u32 = 200;
pub(super) const PER_SECOND: u32 = 20;
/// The longest line, in bytes. The rest of it is cut.
pub(super) const LINE: usize = 4096;

/// Of one plugin, across the ends of its instances.
pub(super) struct Log {
    api: Arc<dyn HostApi>,
    state: Mutex<State>,
}

struct State {
    lines: Bucket,
    dropped: u64,
}

impl Log {
    pub(super) fn new(api: Arc<dyn HostApi>, now: Instant) -> Self {
        Self {
            api,
            state: Mutex::new(State {
                lines: Bucket::new(BURST.into(), PER_SECOND.into(), now),
                dropped: 0,
            }),
        }
    }

    pub(super) fn line(&self, level: Level, text: &str) {
        if self.admits() {
            self.api.log(level, cut(text));
        }
    }

    /// The same, for text that has yet to be made.
    pub(super) fn line_with(&self, level: Level, text: impl FnOnce() -> String) {
        if self.admits() {
            self.api.log(level, cut(&text()));
        }
    }

    fn admits(&self) -> bool {
        let now = Instant::now();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        // Saying how many are missing is a line too.
        let price = if state.dropped > 0 { 2.0 } else { 1.0 };
        if state.lines.level(now) < price {
            state.dropped += 1;
            return false;
        }
        state.lines.take(price, now);
        self.say_dropped(&mut state);
        true
    }

    /// An instance ended: what is missing of its last lines is said now.
    pub(super) fn settle(&self) {
        self.say_dropped(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner));
    }

    fn say_dropped(&self, state: &mut State) {
        let dropped = std::mem::take(&mut state.dropped);
        if dropped > 0 {
            let text = format!("Dropped {dropped} lines: the plugin writes too many.");
            self.api.log(Level::Warn, &text);
        }
    }
}

fn cut(text: &str) -> &str {
    &text[..text.floor_char_boundary(LINE)]
}
