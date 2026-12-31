mod adopt;
mod bubbles;
mod chats;
mod jobs;
mod orca;
mod replies;

use std::cell::{Cell, RefCell};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use futures_channel::oneshot;
use parlo_plugin_types::{
    ChatRef, Error, Event, ForwardConfirmed, Hook, Item, Keep, Label, Op, Owner, Page, Query,
    Ready, ReadyReason, Record, RecordRef, SetTree, SettingRef, Star, Toast, Tone, Tree, UiAction,
    UiKey, code, draft,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::external_tools::{OrcaChats, Tool, tolerant};
use crate::host::{HostCall, Output};
use crate::tasks::{Tasks, Turns};
use crate::ui;

/// Mark, of the app: everything is being drawn again.
const REDRAW: &str = "redraw";
/// Of the app: when the plugin was last turned on. What had not left by then
/// does not leave by itself: the user, or Parlo, had turned it off.
const TURNED_ON: &str = "turned-on";
/// A record may hold two answers of 64 KiB.
const PAGE: usize = 20;

/// One instance's memory. It may end at any moment: what must outlive it is
/// in records.
pub struct Plugin {
    core: Rc<Core>,
}

struct Core {
    tasks: Tasks,
    out: RefCell<Vec<Output>>,
    calls: RefCell<HashMap<u64, oneshot::Sender<Result<Value, Error>>>>,
    /// Numbers calls.
    last: Cell<u64>,
    /// Deliveries without a result yet.
    open: RefCell<HashSet<String>>,
    /// Unix milliseconds.
    now: fn() -> i64,

    /// The records this instance is working on, by account and key, and
    /// whether one was asked for again meanwhile.
    running: RefCell<HashMap<(String, String), bool>>,
    orca_chats: RefCell<OrcaChats>,
    /// Held from reading a note until its bubble is set, so that an older one
    /// never lands on a newer one.
    drawing: Turns,
    /// The bubbles that ask what becomes of the text in the message box.
    asks: RefCell<HashSet<String>>,
    /// Held until the bots' chats from before are filed.
    filing: Turns,
}

impl Plugin {
    /// `now` tells the time in Unix milliseconds.
    pub fn new(now: fn() -> i64) -> Self {
        Self {
            core: Rc::new(Core {
                tasks: Tasks::default(),
                out: RefCell::default(),
                calls: RefCell::default(),
                last: Cell::default(),
                open: RefCell::default(),
                now,
                running: RefCell::default(),
                orca_chats: RefCell::default(),
                drawing: Turns::default(),
                asks: RefCell::default(),
                filing: Turns::default(),
            }),
        }
    }

    /// Takes a `ready` delivery, by its id. As for the others, its result
    /// comes as an [`Output::Done`], now or from a later [`Plugin::answer`].
    #[must_use]
    pub fn ready(&mut self, delivery: String, ready: Ready) -> Vec<Output> {
        self.deliver(delivery, |core| async move {
            let mut marks = Vec::new();
            if ready.reason != ReadyReason::Restarted {
                marks.push(put(Owner::default(), REDRAW, &true));
            }
            if ready.reason == ReadyReason::Enabled {
                marks.push(put(Owner::default(), TURNED_ON, &(core.now)()));
            }
            if !marks.is_empty() {
                core.batch(marks).await?;
            }
            core.publish().await?;
            core.clone().spawn(async move {
                let adopting = core.adopt();
                let _ = core.logged("what was there before", adopting).await;
                core.resume(None).await;
            });
            Ok(Value::Null)
        })
    }

    #[must_use]
    pub fn event(&mut self, delivery: String, event: Event) -> Vec<Output> {
        self.deliver(delivery, |core| async move {
            match event {
                Event::MessageStored(stored) => core.mentioned(stored).await?,
                Event::SettingsChanged(changed) => core.settings_changed(changed).await?,
                Event::AppStarted(started) => {
                    core.clone()
                        .spawn(async move { core.resume(Some(&started.account)).await });
                }
                Event::TicketChanged(changed) => core.reply_changed(&changed.ticket).await?,
                _ => {}
            }
            Ok(Value::Null)
        })
    }

    /// Takes a `hook` delivery. Its result is an `Interception`.
    #[must_use]
    pub fn hook(&mut self, delivery: String, hook: Hook) -> Vec<Output> {
        self.deliver(delivery, |core| async move {
            core.intercept(hook).await.map(|verdict| json!(verdict))
        })
    }

    /// Takes a `forward.confirmed` delivery.
    #[must_use]
    pub fn forward_confirmed(
        &mut self,
        delivery: String,
        confirmed: ForwardConfirmed,
    ) -> Vec<Output> {
        let cause = delivery.clone();
        self.deliver(delivery, |core| async move {
            core.confirmed(cause, confirmed).await.map(|()| Value::Null)
        })
    }

    #[must_use]
    pub fn ui_action(&mut self, delivery: String, action: UiAction) -> Vec<Output> {
        let cause = delivery.clone();
        self.deliver(delivery, |core| async move {
            match (ui::Action::parse(&action.action), action.key) {
                (Some(chosen), UiKey::Item(item)) => core.pressed(item, chosen, cause).await?,
                _ => return Err(Error::new(code::INVALID_PARAMS, "unknown action")),
            }
            Ok(Value::Null)
        })
    }

    /// Takes the answer to a call.
    #[must_use]
    pub fn answer(&mut self, id: u64, answer: Result<Value, Error>) -> Vec<Output> {
        let waiting = self.core.calls.borrow_mut().remove(&id);
        if let Some(waiting) = waiting {
            // Whoever asked may have given up.
            let _ = waiting.send(answer);
        }
        self.core.go_on()
    }

    fn deliver<F>(&mut self, delivery: String, work: impl FnOnce(Rc<Core>) -> F) -> Vec<Output>
    where
        F: Future<Output = Result<Value, Error>> + 'static,
    {
        if !self.core.open.borrow_mut().insert(delivery.clone()) {
            return Vec::new();
        }
        let core = Rc::clone(&self.core);
        let work = work(Rc::clone(&core));
        self.core.tasks.spawn(async move {
            let result = work.await;
            if let Err(error) = &result {
                core.log("a delivery failed", error);
            }
            core.open.borrow_mut().remove(&delivery);
            core.out
                .borrow_mut()
                .push(Output::Done { delivery, result });
        });
        self.core.go_on()
    }
}

impl Core {
    fn go_on(&self) -> Vec<Output> {
        self.tasks.run();
        self.out.take()
    }

    fn spawn(self: Rc<Self>, task: impl Future<Output = ()> + 'static) {
        self.tasks.spawn(task);
    }

    fn next(&self) -> u64 {
        self.last.set(self.last.get() + 1);
        self.last.get()
    }

    /// Goes on with what an earlier instance left, in one account or in all:
    /// bubbles to draw, questions to tools, and replies.
    async fn resume(self: &Rc<Self>, account: Option<&str>) {
        if let Ok(Some(true)) = self.get(&app(REDRAW)).await {
            let _ = self.logged("the drawing", self.redraw()).await;
        }
        let _ = self.logged("the bubbles", self.draw_left(account)).await;
        let at = app(TURNED_ON);
        let on = self.get::<i64>(&at);
        let Some(on) = self.logged("when it was turned on", on).await else {
            return;
        };
        let on = on.unwrap_or_default();
        let _ = self
            .logged("the questions", self.resume_jobs(account, on))
            .await;
        let _ = self
            .logged("the replies", self.resume_replies(account, on))
            .await;
    }

    /// The trees that are the same everywhere.
    async fn publish(&self) -> Result<(), Error> {
        self.publish_tools(&self.tools().await?).await?;
        self.set_tree("chat-menu", EVERY, Some(ui::chat_menu()))
            .await
    }

    async fn publish_tools(&self, tools: &[Item<Tool>]) -> Result<(), Error> {
        self.set_tree(draft::FORWARD_DESTINATION, EVERY, ui::destinations(tools))
            .await?;
        self.set_tree(draft::COMPOSER_MENTION, EVERY, ui::mentions(tools))
            .await
    }

    async fn redraw(&self) -> Result<(), Error> {
        self.redraw_badges().await?;
        self.redraw_bubbles().await?;
        self.batch(vec![Op::Delete(app(REDRAW))]).await
    }

    /// Makes the call at once; the answer may be awaited later, beside others.
    fn call<T: DeserializeOwned>(
        &self,
        call: HostCall,
    ) -> impl Future<Output = Result<T, Error>> + use<T> {
        let (sender, answer) = oneshot::channel();
        let id = self.next();
        self.calls.borrow_mut().insert(id, sender);
        self.out.borrow_mut().push(Output::Call {
            id,
            call: Box::new(call),
        });
        async move {
            let answer = answer
                .await
                .unwrap_or_else(|_| Err(Error::new(code::CANCELLED, "the call was dropped")))?;
            serde_json::from_value(answer)
                .map_err(|_| Error::new(code::FAILED, "Parlo's answer was not understood"))
        }
    }

    /// Runs what may fail without anything else depending on it.
    async fn logged<T>(
        &self,
        what: &str,
        work: impl Future<Output = Result<T, Error>>,
    ) -> Option<T> {
        work.await.map_err(|error| self.log(what, &error)).ok()
    }

    fn log(&self, what: &str, error: &Error) {
        let id = self.next();
        let call = HostCall::Log(format!("{what}: {}", error.code));
        self.out.borrow_mut().push(Output::Call {
            id,
            call: Box::new(call),
        });
    }

    async fn get<T: DeserializeOwned>(&self, at: &RecordRef) -> Result<Option<T>, Error> {
        self.call(HostCall::StoreGet(at.clone())).await
    }

    async fn batch(&self, ops: Vec<Op>) -> Result<(), Error> {
        self.call(HostCall::StoreBatch(ops)).await
    }

    /// Every record under `prefix`, of one account or of all.
    async fn list(&self, account: Option<&str>, prefix: &str) -> Result<Vec<Record>, Error> {
        let mut records = Vec::new();
        let mut after = None;
        loop {
            let page: Page = self
                .call(HostCall::StoreList(Query {
                    account: account.map(str::to_owned),
                    prefix: prefix.to_owned(),
                    after,
                    limit: Some(PAGE),
                    ..Query::default()
                }))
                .await?;
            records.extend(page.records);
            after = page.after;
            if after.is_none() {
                return Ok(records);
            }
        }
    }

    async fn tools(&self) -> Result<Vec<Item<Tool>>, Error> {
        let setting = SettingRef {
            key: chats::TOOLS.to_owned(),
            chat: None,
        };
        let tools = self.call(HostCall::StoreSetting(setting)).await?;
        Ok(tolerant(tools))
    }

    async fn set_tree(&self, anchor: &str, key: UiKey, tree: Option<Tree>) -> Result<(), Error> {
        self.call(HostCall::UiSet(SetTree {
            anchor: anchor.to_owned(),
            key,
            tree,
            keep: Keep::Stored,
            at: None,
        }))
        .await
    }

    /// A notice; with a chat, one that is left out while that chat is on
    /// screen.
    async fn toast(&self, text: Label, tone: Tone, chat: Option<&ChatRef>) {
        let chat = chat.cloned();
        let toast = self.call(HostCall::UiToast(Toast { text, tone, chat }));
        let _: Option<()> = self.logged("a notice", toast).await;
    }

    /// A chat's name, empty when it cannot be told.
    async fn chat_name(&self, chat: &ChatRef) -> String {
        let found = self.call::<parlo_plugin_types::Chat>(HostCall::ChatsGet(chat.clone()));
        let found = self.logged("a chat", found).await;
        found.map(|chat| chat.name).unwrap_or_default()
    }

    /// Takes a record for this instance to work on. False when it does.
    fn take(&self, at: &RecordRef) -> bool {
        match self.running.borrow_mut().entry(name(at)) {
            Entry::Vacant(free) => {
                free.insert(false);
                true
            }
            Entry::Occupied(mut taken) => {
                taken.insert(true);
                false
            }
        }
    }

    /// Whether a record this instance works on was asked for again, once for
    /// each time.
    fn asked_again(&self, at: &RecordRef) -> bool {
        let mut running = self.running.borrow_mut();
        running.get_mut(&name(at)).is_some_and(std::mem::take)
    }

    fn let_go(&self, at: &RecordRef) {
        self.running.borrow_mut().remove(&name(at));
    }
}

const EVERY: UiKey = UiKey::Default(Star::Star);

/// A record's account and key. Its chat may be given another id while this
/// instance works, so that is not a part of it.
fn name(at: &RecordRef) -> (String, String) {
    let account = chat_of(at).map_or_else(String::new, |chat| chat.account);
    (account, at.key.clone())
}

/// The chat a record belongs to.
fn chat_of(at: &RecordRef) -> Option<ChatRef> {
    match &at.owner {
        Owner::Chat(chat) => Some(chat.clone()),
        Owner::Message(message) => Some(ChatRef {
            account: message.account.clone(),
            chat: message.chat.clone(),
        }),
        _ => None,
    }
}

/// A record of the app.
fn app(key: &str) -> RecordRef {
    RecordRef::new(Owner::default(), key)
}

fn put(owner: Owner, key: impl Into<String>, value: &impl Serialize) -> Op {
    Op::Put(Record::new(RecordRef::new(owner, key), json!(value)))
}

/// Fails the whole batch when there is one already.
fn put_new(owner: Owner, key: impl Into<String>, value: &impl Serialize) -> Op {
    Op::Put(Record {
        if_absent: true,
        ..Record::new(RecordRef::new(owner, key), json!(value))
    })
}

/// Fails the whole batch when there is none any more: the user cleared the
/// chat, or deleted what this belongs to.
fn put_again(at: &RecordRef, value: &impl Serialize) -> Op {
    Op::Put(Record {
        if_present: true,
        ..Record::new(at.clone(), json!(value))
    })
}
