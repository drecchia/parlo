//! Polls a store's event loop: marks the plugin as running meanwhile, keeps
//! it to its share of the processor, and keeps a short delivery from waiting
//! twice behind busy plugins.
//!
//! Wasmtime's event loop gives its thread away before it starts a call from
//! the host. Tokio then runs whoever is next in line, and a busy guest there
//! takes a whole tick, so one hook would wait for two ticks or more.

use std::future::poll_fn;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};
use std::time::Instant;

use futures_util::task::AtomicWaker;

use super::activity::Activity;
use super::share::Share;
use super::turn::TurnClock;
use crate::plugins::install::guard::Mark;

/// Times in a row the event loop may ask to go on. It settles after one or
/// two; more is a guest that yields in a loop, which has to queue.
const AGAIN: usize = 4;

/// Who runs, and what it is held to.
pub(super) struct Reins<'a> {
    pub(super) clock: &'a TurnClock,
    pub(super) share: &'a Share,
    pub(super) mark: &'a Mark,
    pub(super) activity: &'a Activity,
}

/// Runs a store's event loop, polling it again at once when it only stepped
/// aside. A guest that yields in the middle of a turn still gives way, and one
/// that has used up its share rests before it goes on.
pub(super) async fn eagerly<F: Future>(event_loop: F, reins: Reins<'_>) -> F::Output {
    let mut event_loop = pin!(event_loop);
    let nudge = Arc::new(Nudge::default());
    let waker = Waker::from(Arc::clone(&nudge));
    loop {
        if let Some(rest) = reins.share.rest(Instant::now()) {
            tokio::time::sleep(rest).await;
        }
        let polled = poll_fn(|cx| {
            nudge.outer.register(cx.waker());
            let cx = &mut Context::from_waker(&waker);
            for _ in 0..AGAIN {
                nudge.woken.store(false, Ordering::SeqCst);
                let (output, gave_way) = reins.poll(|| event_loop.as_mut().poll(cx));
                if let Poll::Ready(output) = output {
                    return Poll::Ready(Some(output));
                }
                if gave_way {
                    break;
                }
                if !nudge.woken.load(Ordering::SeqCst) {
                    reins.clock.waits();
                    break;
                }
            }
            if reins.share.rest(Instant::now()).is_some() {
                return Poll::Ready(None);
            }
            Poll::Pending
        });
        if let Some(output) = polled.await {
            return output;
        }
    }
}

impl Reins<'_> {
    /// The answer, and whether the guest yielded in the middle of a turn.
    fn poll<T>(&self, poll: impl FnOnce() -> T) -> (T, bool) {
        self.clock.poll_begins();
        let output = {
            // All of a guest's code runs inside a poll, and none of its waits.
            let _inside = self.mark.enter();
            poll()
        };
        let polled = self.clock.poll_ends();
        self.share.ran(polled.took, Instant::now());
        if polled.ran {
            self.activity.now();
        }
        (output, polled.gave_way)
    }
}

/// Notes a wake and passes it on, so none is lost: one that was acted on
/// here costs an empty poll later.
#[derive(Default)]
struct Nudge {
    woken: AtomicBool,
    outer: AtomicWaker,
}

impl Wake for Nudge {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Ordering::SeqCst);
        self.outer.wake();
    }
}
