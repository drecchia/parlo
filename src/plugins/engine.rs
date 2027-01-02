//! Decides when a plugin runs and what it is given.
//!
//! Each enabled plugin has one task and at most one instance. The task keeps
//! the plugin's lanes (`lanes`), starts the instance when there is something
//! to deliver, and starts it again after it ends. What an instance is, and
//! what Parlo shows and writes, stay behind the traits of `ports`.
//!
//! With no plugin enabled there is no thread and no timer. With all of them
//! idle there is no timer either, once the idle ones have been stopped.

mod driver;
mod lanes;
mod ports;
#[cfg(test)]
mod tests;
mod threads;

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::Value;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use super::types::{ChatRef, ReadyReason, UiAction};
use driver::Cell;
pub(super) use lanes::NAMED;
use lanes::{Ids, Lanes};
pub use ports::{
    Answer, BoxFuture, Component, Delivery, End, Instance, Kind, Line, Outside, Place, Reply,
    Status, Toast, Why, WhyDropped, is_of_a_send,
};
use threads::Threads;

/// Whether a delivery may still be made: what the plugin asked for (`when`)
/// and what it is allowed (`authorize`). Asked right before each try, on the
/// plugin's task and with no lock of the engine held. It must not block.
pub type Allowed = Arc<dyn Fn() -> bool + Send + Sync>;

/// How long and how much. The defaults are the plan's starting values.
#[derive(Clone, Debug)]
pub struct Limits {
    /// An instance that does nothing for this long is stopped.
    pub idle: Duration,
    /// How long a `ready` handler may take, as everything waits for it, and
    /// how long an instance may take to start.
    pub ready: Duration,
    /// How long any other handler may take to answer, whatever it waits for.
    /// Longer work belongs in a task, which has no limit.
    pub deadline: Duration,
    /// How long it may still take once its delivery is cancelled.
    pub cancel: Duration,
    /// How long the old version may take to finish what it has in hand before
    /// an update replaces it.
    pub update: Duration,
    /// Chats whose events are handled at the same time.
    pub chats: usize,
    /// Hooks answered at the same time, of one chat too.
    pub hooks: usize,
    /// Events that wait, of all chats together.
    pub queue: usize,
    /// Before the instance starts again: after the first end within `window`,
    /// after the second, and so on. The last one repeats.
    pub delays: [Duration; 3],
    /// This many failed deliveries of a kind within `window` suspend it.
    pub strikes: usize,
    pub window: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(5 * 60),
            ready: Duration::from_secs(60),
            deadline: Duration::from_secs(10 * 60),
            cancel: Duration::from_secs(10),
            update: Duration::from_secs(10),
            chats: 8,
            hooks: 8,
            queue: 1024,
            delays: [1, 5, 30].map(Duration::from_secs),
            strikes: 3,
            window: Duration::from_secs(10 * 60),
        }
    }
}

/// Every enabled plugin. Calls return at once and may come from any thread;
/// dropping it stops everything.
pub struct Engine(Arc<Shared>);

struct Shared {
    limits: Limits,
    ids: Arc<Ids>,
    outside: Arc<dyn Outside>,
    threads: Arc<Threads>,
    plugins: Mutex<HashMap<String, Slot>>,
}

#[derive(Clone)]
struct Slot {
    cell: Arc<Cell>,
    /// Closes when the plugin's task has ended, and its instance before it.
    gone: watch::Receiver<()>,
}

impl Engine {
    /// Runs plugins on threads of its own, which exist while a plugin is
    /// enabled.
    pub fn new(limits: Limits, outside: Arc<dyn Outside>) -> Self {
        Self::with(limits, outside, Threads::own())
    }

    /// Runs plugins on a runtime that is already there.
    pub fn on(runtime: Handle, limits: Limits, outside: Arc<dyn Outside>) -> Self {
        Self::with(limits, outside, Threads::of(runtime))
    }

    fn with(limits: Limits, outside: Arc<dyn Outside>, threads: Threads) -> Self {
        Self(Arc::new(Shared {
            limits,
            ids: Arc::default(),
            outside,
            threads: Arc::new(threads),
            plugins: Mutex::default(),
        }))
    }

    /// Enables a plugin. `owed` is the `ready` it has not handled yet:
    /// `Enabled` when the user has just enabled it, at a launch whatever
    /// [`Outside::ready_owed`] said last, and `None` when it said `None`.
    /// Without one the instance starts at the first delivery.
    ///
    /// A plugin that is already enabled starts over, without its queues.
    pub fn enable(
        &self,
        plugin: &str,
        component: Arc<dyn Component>,
        owed: Option<ReadyReason>,
    ) -> io::Result<()> {
        let shared = &self.0;
        let lanes = Lanes::new(
            shared.limits.clone(),
            Arc::clone(&shared.ids),
            component,
            owed,
        );
        let cell = Arc::new(Cell::new(plugin, lanes, Arc::clone(&shared.outside)));
        let (running, gone) = watch::channel(());
        let mut plugins = shared.plugins();
        let before = plugins.get(plugin).cloned();
        shared.threads.spawn({
            let shared = Arc::clone(shared);
            let cell = Arc::clone(&cell);
            let before = before.as_ref().map(|slot| slot.gone.clone());
            async move {
                // Never two instances of one plugin.
                if let Some(before) = before {
                    closed(before).await;
                }
                driver::run(&cell).await;
                shared.forget(&cell);
                drop(running);
            }
        })?;
        plugins.insert(plugin.to_owned(), Slot { cell, gone });
        drop(plugins);
        if let Some(before) = before {
            before.cell.close(Duration::ZERO);
        }
        Ok(())
    }

    /// Replaces a plugin's component. The old version gets [`Limits::update`]
    /// to finish what it has in hand; what waits goes to the new one, after
    /// its `ready`. Ends every suspension.
    pub fn update(&self, plugin: &str, component: Arc<dyn Component>) {
        if let Some(cell) = self.0.cell(plugin) {
            cell.tell(|lanes| lanes.update(component, Instant::now()));
        }
    }

    /// Stops a plugin now, whatever it is doing, and forgets what waits for
    /// it. The future, which may be dropped, resolves once the instance is
    /// gone: only then can an uninstall delete the plugin's files and data.
    pub fn disable(&self, plugin: &str) -> impl Future<Output = ()> + Send + use<> {
        let slot = self.0.plugins().get(plugin).cloned();
        if let Some(slot) = &slot {
            slot.cell.close(Duration::ZERO);
        }
        async move {
            if let Some(slot) = slot {
                closed(slot.gone).await;
            }
        }
    }

    /// The user pressed Resume: ends every suspension and any wait for a
    /// restart, and sends a `ready` that was given up again.
    pub fn resume(&self, plugin: &str) {
        if let Some(cell) = self.0.cell(plugin) {
            cell.tell(Lanes::resume);
        }
    }

    /// Tries a `ready` again that was given up, for what it lacked is there now.
    pub fn ready_if_given_up(&self, plugin: &str) {
        if let Some(cell) = self.0.cell(plugin) {
            cell.tell(Lanes::ready_if_given_up);
        }
    }

    /// Queues an event about `chat`, or about none, behind the earlier ones of
    /// that chat.
    /// `began` comes back in [`Delivery::began`] at every try: a write is
    /// refused if its chat was cleared after the delivery was queued, not
    /// after it was given. `reply` hears once it is handled, or given up after
    /// every try.
    pub fn event(
        &self,
        plugin: &str,
        chat: Option<ChatRef>,
        payload: Value,
        began: Option<i64>,
        allowed: Allowed,
        reply: Option<Reply>,
    ) {
        if let Some(cell) = self.0.cell(plugin) {
            cell.tell(|lanes| lanes.event(chat, None, payload, began, allowed, reply));
        }
    }

    /// The same for an event of an account, which `chat` may name.
    pub fn event_of(
        &self,
        plugin: &str,
        chat: Option<ChatRef>,
        account: Option<String>,
        payload: Value,
        began: Option<i64>,
        allowed: Allowed,
    ) {
        if let Some(cell) = self.0.cell(plugin) {
            cell.tell(|lanes| lanes.event(chat, account, payload, began, allowed, None));
        }
    }

    /// Sends another `ready` of a restart, unless one is owed.
    pub fn ready_again(&self, plugin: &str) {
        if let Some(cell) = self.0.cell(plugin) {
            cell.tell(Lanes::owe_restarted);
        }
    }

    /// Queues `ticket.changed` of a send of the plugin's, in place of an older
    /// one of the same `ticket` that still waits.
    pub fn changed(
        &self,
        plugin: &str,
        chat: ChatRef,
        ticket: &str,
        payload: Value,
        allowed: Allowed,
    ) {
        if let Some(cell) = self.0.cell(plugin) {
            cell.tell(|lanes| lanes.changed(chat, ticket, payload, allowed));
        }
    }

    /// An event of `chat` that is given to the plugin once, whatever comes of
    /// it: whoever sends it keeps it and counts its failures. `attempt` is how
    /// often it was given before. What [`Reply::once`] says of the answer holds.
    #[expect(clippy::too_many_arguments, reason = "a delivery's own fields")]
    pub fn entry(
        &self,
        plugin: &str,
        chat: ChatRef,
        payload: Value,
        began: Option<i64>,
        allowed: Allowed,
        attempt: u32,
        reply: Reply,
    ) {
        if let Some(cell) = self.0.cell(plugin) {
            cell.tell(|lanes| lanes.entry(chat, payload, began, allowed, attempt, reply));
        }
    }

    /// A schedule that is due, of `account` or of none, under the id `name` that
    /// it keeps over every launch. It is given once, as [`Self::entry`] is, but
    /// its failures are the plugin's.
    #[expect(clippy::too_many_arguments, reason = "a delivery's own fields")]
    pub fn due(
        &self,
        plugin: &str,
        name: String,
        account: Option<String>,
        payload: Value,
        began: Option<i64>,
        allowed: Allowed,
        attempt: u32,
        reply: Reply,
    ) {
        if let Some(cell) = self.0.cell(plugin) {
            cell.tell(|lanes| lanes.due(name, account, payload, began, allowed, attempt, reply));
        }
    }

    /// Gives the plugin what the user confirmed in the Forward dialog, about
    /// messages of `account`, once. `again` is the id of an earlier try, which
    /// it keeps. Answers the id, or none when the plugin cannot be given it:
    /// then `reply` has its answer already.
    #[expect(clippy::too_many_arguments, reason = "a delivery's own fields")]
    pub fn forward(
        &self,
        plugin: &str,
        again: Option<String>,
        account: String,
        payload: Value,
        began: Option<i64>,
        allowed: Allowed,
        reply: Reply,
    ) -> Option<String> {
        let cell = self.0.cell(plugin)?;
        cell.tell(|lanes| lanes.forward(again, account, payload, began, allowed, reply))
    }

    /// Gives the plugin what another program asks, once. Answers the id of the
    /// delivery, or none when it cannot be given: then `reply` has its answer.
    /// The program going is for [`Self::leave`].
    pub fn serve(
        &self,
        plugin: &str,
        kind: Kind,
        payload: Value,
        allowed: Allowed,
        reply: Reply,
    ) -> Option<String> {
        let cell = self.0.cell(plugin)?;
        cell.tell(|lanes| lanes.serve(kind, payload, allowed, reply))
    }

    /// Nobody waits for the answer of this delivery any more. When this returns,
    /// all it still asks the host for is refused.
    pub fn leave(&self, plugin: &str, id: &str) {
        if let Some(cell) = self.0.cell(plugin) {
            cell.tell(|lanes| lanes.leave(id, Instant::now()));
        }
    }

    /// Queues what the user did with one of the plugin's controls, behind the
    /// earlier uses of that control's tree. `began` is as for an event. Answers
    /// the `id` of the delivery, by which the plugin says what it answers.
    pub fn action(
        &self,
        plugin: &str,
        action: UiAction,
        began: Option<i64>,
        allowed: Allowed,
    ) -> Option<String> {
        match self.0.cell(plugin) {
            Some(cell) => cell.tell(|lanes| lanes.action(action, began, allowed)),
            // A tree still on screen of a plugin that has just gone.
            None => {
                self.0.outside.toast(plugin, Toast::ActionLost);
                None
            }
        }
    }

    /// Asks for a tree that is missing on screen, about `chat` or none.
    pub fn needed(
        &self,
        plugin: &str,
        chat: Option<ChatRef>,
        payload: Value,
        began: Option<i64>,
        allowed: Allowed,
    ) {
        if let Some(cell) = self.0.cell(plugin) {
            cell.tell(|lanes| lanes.needed(chat, payload, began, allowed));
        }
    }

    /// Asks a hook about something the user sends in `chat`. `call` names it for
    /// [`Self::cancel_hook`].
    #[expect(clippy::too_many_arguments, reason = "a delivery's own fields")]
    pub fn hook(
        &self,
        plugin: &str,
        call: u64,
        chat: ChatRef,
        payload: Value,
        began: Option<i64>,
        allowed: Allowed,
        reply: Reply,
    ) {
        if let Some(cell) = self.0.cell(plugin) {
            cell.tell(|lanes| lanes.hook(call, chat, payload, began, allowed, reply));
        }
    }

    /// The answer of this hook is not waited for any more. What its handler
    /// still asks the host for fails.
    pub fn cancel_hook(&self, plugin: &str, call: u64) {
        if let Some(cell) = self.0.cell(plugin) {
            cell.tell(|lanes| lanes.cancel_hook(call));
        }
    }

    /// Forgets all that waits for `place` in every plugin and tells the
    /// instances to give up what they are doing for it. None of it is tried
    /// again.
    ///
    /// The future, which may be dropped, resolves once no delivery for
    /// `place` is running. An instance with a handler that has not returned
    /// after [`Limits::cancel`] is ended. `authorize` is what keeps it from
    /// the data meanwhile.
    pub fn cancel(&self, place: &Place) -> impl Future<Output = ()> + Send + use<> {
        let (running, mut done) = mpsc::channel(1);
        let slots: Vec<Slot> = self.0.plugins().values().cloned().collect();
        for slot in slots {
            slot.cell
                .tell(|lanes| lanes.cancel(place, &running, Instant::now()));
        }
        async move {
            // Nothing is ever sent: it closes with the last delivery.
            done.recv().await;
        }
    }

    /// How many deliveries of a kind a plugin works on at the same time.
    pub fn chats(&self) -> usize {
        self.0.limits.chats
    }

    /// What the plugin's page shows; `None` while it is not enabled.
    pub fn status(&self, plugin: &str) -> Option<Status> {
        self.0
            .cell(plugin)
            .map(|cell| cell.read(|lanes| lanes.status()))
    }

    /// Stops every plugin. Deliveries in hand get half of `within` to finish,
    /// what waits is dropped, and the future resolves when all instances are
    /// gone or `within` has passed, whatever a plugin does: a thread one still
    /// holds then is left behind. It needs no runtime of its own.
    pub fn shutdown(&self, within: Duration) -> impl Future<Output = ()> + Send + use<> {
        let slots: Vec<Slot> = self.0.plugins().values().cloned().collect();
        for slot in &slots {
            slot.cell.close(within / 2);
        }
        let (running, done) = watch::channel(());
        if !slots.is_empty() {
            let threads = Arc::clone(&self.0.threads);
            let wait = async move {
                let all = async {
                    for slot in slots {
                        closed(slot.gone).await;
                    }
                };
                let late = tokio::time::timeout(within, all).await.is_err();
                drop(running);
                if late {
                    threads.abandon();
                }
            };
            self.0.threads.watch(wait);
        }
        closed(done)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let slots: Vec<Slot> = self.0.plugins().values().cloned().collect();
        for slot in slots {
            slot.cell.close(Duration::ZERO);
        }
    }
}

impl Shared {
    fn plugins(&self) -> MutexGuard<'_, HashMap<String, Slot>> {
        self.plugins.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Not while `plugins` is locked across a call into the cell: that may
    /// call [`Outside`], which may ask the engine something.
    fn cell(&self, plugin: &str) -> Option<Arc<Cell>> {
        let plugins = self.plugins();
        let cell = &plugins.get(plugin)?.cell;
        (!cell.read(Lanes::is_closed)).then(|| Arc::clone(cell))
    }

    fn forget(&self, cell: &Arc<Cell>) {
        let mut plugins = self.plugins();
        if plugins
            .get(cell.plugin())
            .is_some_and(|slot| Arc::ptr_eq(&slot.cell, cell))
        {
            plugins.remove(cell.plugin());
        }
    }
}

/// Resolves when the sender is dropped.
async fn closed(mut gone: watch::Receiver<()>) {
    while gone.changed().await.is_ok() {}
}
