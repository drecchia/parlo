//! Keeps a short delivery from waiting twice behind busy plugins.
//!
//! Wasmtime's event loop gives its thread away before it starts a call from
//! the host. Tokio then runs whoever is next in line, and a busy guest there
//! takes a whole tick, so one hook would wait for two ticks or more.

use std::pin::{Pin, pin};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use futures::task::AtomicWaker;

use super::turn::TurnClock;

/// Times in a row the event loop may ask to go on. It settles after one or
/// two; more is a guest that yields in a loop, which has to queue.
const AGAIN: usize = 4;

/// Runs a store's event loop, polling it again at once when it only stepped
/// aside. A guest that yields in the middle of a turn still gives way.
pub async fn eagerly<F: Future>(event_loop: F, clock: &TurnClock) -> F::Output {
    let mut event_loop = pin!(event_loop);
    let nudge = Arc::new(Nudge::default());
    let waker = Waker::from(Arc::clone(&nudge));
    std::future::poll_fn(move |cx| {
        nudge.outer.register(cx.waker());
        poll(
            event_loop.as_mut(),
            clock,
            &nudge,
            &mut Context::from_waker(&waker),
        )
    })
    .await
}

fn poll<F: Future>(
    mut event_loop: Pin<&mut F>,
    clock: &TurnClock,
    nudge: &Nudge,
    cx: &mut Context<'_>,
) -> Poll<F::Output> {
    for _ in 0..AGAIN {
        nudge.woken.store(false, Ordering::SeqCst);
        if let Poll::Ready(output) = event_loop.as_mut().poll(cx) {
            return Poll::Ready(output);
        }
        if clock.gave_way() || !nudge.woken.load(Ordering::SeqCst) {
            break;
        }
    }
    Poll::Pending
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
