//! One running plugin: its store, and the task that drives it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{FuturesUnordered, StreamExt as _};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use wasmtime::component::{Accessor, TypedFunc};
use wasmtime::{Result, Store};

use super::activity::Activity;
use super::blame::Blame;
use super::eager::eagerly;
use super::limiter::{Budget, OutOfBudget};
use super::link::{Calls, Ctx, HANDLES};
use super::turn::TurnClock;
use super::{Origin, Plugin, why};
use crate::plugins::engine::{Answer, BoxFuture, Delivery, End, Instance, Place, Why};
use crate::plugins::types::{Error, code};

/// The world's only export: `(kind, call)`, JSON both ways.
type Dispatch = TypedFunc<(String, String), (Result<String, String>,)>;

struct Handed {
    kind: &'static str,
    call: String,
    origin: Arc<Origin>,
    answer: oneshot::Sender<Answer>,
}

pub(super) struct Running {
    activity: Arc<Activity>,
    orders: mpsc::UnboundedSender<Handed>,
    calls: Calls,
    stop: Arc<Notify>,
    ended: watch::Receiver<Option<End>>,
}

pub(super) async fn start(plugin: Arc<Plugin>) -> Result<Running> {
    let runtime = &plugin.runtime;
    let limits = &runtime.limits;
    let number = runtime.next_instance();
    let budget = Budget::new(limits.memory);
    let weight = budget.hold(plugin.weight).map_err(|_| OutOfBudget {
        limit: limits.memory,
    })?;
    let activity = Arc::new(Activity::new());
    let calls = Calls::new(
        Arc::clone(&plugin.api),
        Arc::clone(&plugin.log),
        Arc::clone(&activity),
        number,
        limits.clone(),
        budget.clone(),
    );
    let ctx = Ctx::new(Arc::clone(&plugin.log), calls.clone(), budget);
    let mut store = Store::new(&runtime.engine, ctx);
    store.limiter(|ctx| &mut ctx.limiter);
    // What Wasmtime copies out of the guest in one call.
    store.set_hostcall_fuel(limits.message);
    store.set_max_component_handles(HANDLES);
    if let Some(tasks) = store.concurrent_resource_table() {
        tasks.set_max_capacity(HANDLES);
    }
    let clock = TurnClock::install(&mut store, &runtime.ticker, limits.turn);
    let blame = Blame::install(&mut store, &clock);
    calls.follow(blame.clone());

    let linked = plugin.linked.instantiate_async(&mut store);
    let linked = eagerly(linked, plugin.reins(&clock, &activity)).await?;
    let dispatch: Dispatch = linked.get_typed_func(&mut store, "dispatch")?;

    let (orders, queue) = mpsc::unbounded_channel();
    let (ended_tx, ended) = watch::channel(None);
    let stop = Arc::new(Notify::new());
    tokio::spawn({
        let (activity, stop) = (Arc::clone(&activity), Arc::clone(&stop));
        async move {
            let mut waiting = HashMap::new();
            let end = {
                let work = drive(&mut store, dispatch, queue, &blame, &mut waiting);
                tokio::select! {
                    biased;
                    () = stop.notified() => Ok(()),
                    end = eagerly(work, plugin.reins(&clock, &activity)) => end,
                }
            };
            let end = match end {
                Ok(()) => End {
                    why: Why::Stopped,
                    culprit: None,
                },
                Err(error) => End {
                    why: why(&error),
                    culprit: blame.last().map(|origin| origin.id.clone()),
                },
            };
            // First all it held, then the news.
            {
                let _inside = plugin.mark.enter();
                drop(store);
                drop(weight);
            }
            plugin.log.settle();
            plugin.api.instance_ended(number);
            ended_tx.send_replace(Some(end));
            // Dropping `waiting` answers the deliveries it cut short.
        }
    });
    Ok(Running {
        activity,
        orders,
        calls,
        stop,
        ended,
    })
}

/// Runs until the store fails or nobody can give it orders any more.
async fn drive(
    store: &mut Store<Ctx>,
    dispatch: Dispatch,
    mut queue: mpsc::UnboundedReceiver<Handed>,
    blame: &Blame,
    waiting: &mut HashMap<u64, oneshot::Sender<Answer>>,
) -> Result<()> {
    let work = async |store: &Accessor<Ctx>| -> Result<()> {
        let mut running = FuturesUnordered::new();
        let mut next = 0;
        loop {
            tokio::select! {
                handed = queue.recv() => {
                    let Some(Handed { kind, call, origin, answer }) = handed else {
                        return Ok(());
                    };
                    let number = next;
                    next += 1;
                    waiting.insert(number, answer);
                    let call = store.with(|store| {
                        dispatch.start_call_concurrent(store, (kind.to_owned(), call))
                    })?;
                    blame.name(call.group(), origin);
                    running.push(async move {
                        (number, dispatch.finish_call_concurrent(store, call).await)
                    });
                }
                Some((number, result)) = running.next(), if !running.is_empty() => {
                    let (answer,) = result?;
                    if let Some(tell) = waiting.remove(&number) {
                        // The engine may have given up on it.
                        let _ = tell.send(Some(read(answer)));
                    }
                }
            }
        }
    };
    store.run_concurrent(work).await?
}

pub(super) fn read(answer: Result<String, String>) -> Result<String, Error> {
    answer.map_err(|error| {
        serde_json::from_str(&error)
            .unwrap_or_else(|_| Error::new(code::FAILED, "the plugin's error is not one"))
    })
}

impl Instance for Running {
    fn dispatch(&self, delivery: Delivery) -> BoxFuture<Answer> {
        let (answer, answered) = oneshot::channel();
        let Delivery {
            kind,
            chat,
            call,
            began,
        } = delivery;
        // The shared types have text keys only, so this cannot fail.
        let text = serde_json::to_string(&call).unwrap_or_default();
        // Refused only when the instance has ended, and then `answer` is
        // dropped, which says so.
        let _ = self.orders.send(Handed {
            kind: kind.name(),
            call: text,
            origin: Arc::new(Origin {
                id: call.id,
                chat,
                began,
            }),
            answer,
        });
        Box::pin(async move { answered.await.ok().flatten() })
    }

    fn cancel(&self, place: &Place) {
        self.calls.cancel(place);
    }

    fn cancel_delivery(&self, id: &str) {
        self.calls.cancel_delivery(id);
    }

    fn stop(&self) {
        self.stop.notify_one();
    }

    fn ended(&self) -> BoxFuture<End> {
        let mut ended = self.ended.clone();
        Box::pin(async move {
            // Without news its task was dropped, with the threads it ran on.
            let end = ended.wait_for(Option::is_some).await;
            end.ok().and_then(|end| end.clone()).unwrap_or(End {
                why: Why::Stopped,
                culprit: None,
            })
        })
    }

    fn idle(&self, long: Duration) -> BoxFuture<()> {
        let activity = Arc::clone(&self.activity);
        Box::pin(async move { activity.none_for(long).await })
    }
}
