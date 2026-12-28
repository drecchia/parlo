//! One running plugin: a store, the task that drives it, and the deliveries
//! in flight. Everything reaches the guest through [`Instance::deliver`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use futures::StreamExt as _;
use futures::stream::FuturesUnordered;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};
use wasmtime::component::{Instance as Linked, TypedFunc};
use wasmtime::{Result, Store};

use super::blame::Blame;
use super::eager::eagerly;
use super::limiter::OutOfBudget;
use super::turn::{TurnClock, TurnTooLong};

/// The world's only export: `(kind, call) -> result`, JSON both ways.
pub type Dispatch = TypedFunc<(String, String), (Result<String, String>,)>;

pub struct Delivery {
    pub id: String,
    pub kind: String,
    /// JSON.
    pub call: String,
}

/// Why an instance is no more.
#[derive(Clone, Debug)]
pub struct End {
    pub why: Why,
    /// The delivery that caused it, when it is known.
    pub culprit: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// The host let go of it.
    Stopped,
    TurnTooLong,
    OutOfMemory,
    /// The guest or a host function failed. The text is for the plugin's log.
    Trapped(String),
}

impl Why {
    fn of(error: &wasmtime::Error) -> Self {
        if error.is::<TurnTooLong>() {
            Self::TurnTooLong
        } else if error.is::<OutOfBudget>() {
            Self::OutOfMemory
        } else {
            Self::Trapped(format!("{error:#}"))
        }
    }
}

/// `Ok` is the guest's own answer or error; `Err` says the instance ended
/// before there was one.
pub type Answer = Result<Result<String, String>, End>;

type Waiting = Arc<Mutex<HashMap<u64, oneshot::Sender<Answer>>>>;

/// Dropping it stops the instance once the deliveries in flight are answered.
/// Tasks they left behind end there.
pub struct Instance {
    deliveries: mpsc::UnboundedSender<(Delivery, oneshot::Sender<Answer>)>,
    ended: watch::Receiver<Option<End>>,
}

impl Instance {
    /// Drives `store` on `runtime` until it fails or the host lets go.
    pub fn start<T: Send + 'static>(
        runtime: &Handle,
        mut store: Store<T>,
        linked: &Linked,
        clock: Arc<TurnClock>,
        blame: Blame,
    ) -> Result<Self> {
        let dispatch: Dispatch = linked.get_typed_func(&mut store, "dispatch")?;
        let (deliveries, queue) = mpsc::unbounded_channel();
        let (ended_tx, ended) = watch::channel(None);
        runtime.spawn(async move {
            let waiting = Waiting::default();
            let event_loop = drive(&mut store, dispatch, queue, &blame, &waiting);
            let result = eagerly(event_loop, &clock).await;
            let end = match result {
                Ok(()) => End {
                    why: Why::Stopped,
                    culprit: None,
                },
                Err(error) => End {
                    why: Why::of(&error),
                    culprit: blame.culprit(),
                },
            };
            // Before anyone hears of the end: what the store held is gone.
            drop(store);
            ended_tx.send_replace(Some(end.clone()));
            let waiting = std::mem::take(&mut *lock(&waiting));
            for answer in waiting.into_values() {
                // Whoever asked may have stopped waiting.
                let _ = answer.send(Err(end.clone()));
            }
        });
        Ok(Self { deliveries, ended })
    }

    /// Starts a delivery now, beside those already running, and resolves with
    /// its answer.
    pub fn deliver(&self, delivery: Delivery) -> impl Future<Output = Answer> + Send + use<> {
        let (tx, rx) = oneshot::channel();
        // Refused only when the instance has ended, which the wait reports.
        let _ = self.deliveries.send((delivery, tx));
        let mut ended = self.ended.clone();
        async move {
            if let Ok(answer) = rx.await {
                return answer;
            }
            let stopped = End {
                why: Why::Stopped,
                culprit: None,
            };
            let end = ended.wait_for(Option::is_some).await;
            Err(end.ok().and_then(|end| end.clone()).unwrap_or(stopped))
        }
    }

    /// Resolves when the instance has ended.
    pub async fn ended(&self) -> End {
        let mut ended = self.ended.clone();
        let end = ended.wait_for(Option::is_some).await;
        end.ok().and_then(|end| end.clone()).unwrap_or(End {
            why: Why::Stopped,
            culprit: None,
        })
    }
}

async fn drive<T: Send + 'static>(
    store: &mut Store<T>,
    dispatch: Dispatch,
    mut queue: mpsc::UnboundedReceiver<(Delivery, oneshot::Sender<Answer>)>,
    blame: &Blame,
    waiting: &Waiting,
) -> Result<()> {
    store
        .run_concurrent(async |store| -> Result<()> {
            let mut running = FuturesUnordered::new();
            let mut open = true;
            let mut next = 0u64;
            while open || !running.is_empty() {
                tokio::select! {
                    delivery = queue.recv(), if open => {
                        let Some((Delivery { id, kind, call }, answer)) = delivery else {
                            open = false;
                            continue;
                        };
                        let number = next;
                        next += 1;
                        lock(waiting).insert(number, answer);
                        let call = store.with(|store| {
                            dispatch.start_call_concurrent(store, (kind, call))
                        })?;
                        blame.name(call.group(), &id);
                        running.push(async move {
                            (number, dispatch.finish_call_concurrent(store, call).await)
                        });
                    }
                    Some((number, result)) = running.next(), if !running.is_empty() => {
                        let (answer,) = result?;
                        if let Some(waiting) = lock(waiting).remove(&number) {
                            // Whoever asked may have stopped waiting.
                            let _ = waiting.send(Ok(answer));
                        }
                    }
                }
            }
            Ok(())
        })
        .await?
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
