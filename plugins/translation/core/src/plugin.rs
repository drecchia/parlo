mod adopt;
mod bands;
mod chats;
mod requests;
mod sends;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use futures_channel::oneshot;
use parlo_plugin_types::{
    ChatRef, Error, Event, Hook, Info, Keep, MessageRef, Needed, Node, Op, Owner, Page, Query,
    Ready, ReadyReason, Record, RecordRef, Refresh, SetTree, SettingRef, Stage, Star, TicketRef,
    Toast, Tone, Tree, UiAction, UiKey, code, draft,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::host::{HostCall, Output};
use crate::tasks::{Tasks, Turns};
use crate::ui::Action;
use crate::window::State;
use crate::{Answer, Config, Jobs, Settings};
use requests::Spending;

/// Marks, of the app: the bands are being drawn again.
const REDRAW: &str = "redraw";
const PAGE: usize = 50;

/// One instance's memory. It may end at any moment: what must outlive it is
/// in records.
#[derive(Default)]
pub struct Plugin {
    core: Rc<Core>,
    /// Whether this instance looked at what an earlier one left.
    awake: bool,
}

#[derive(Default)]
struct Core {
    tasks: Tasks,
    out: RefCell<Vec<Output>>,
    calls: RefCell<HashMap<u64, oneshot::Sender<Result<Value, Error>>>>,
    /// Numbers calls and jobs.
    last: Cell<u64>,
    /// Deliveries without a result yet.
    open: RefCell<HashSet<String>>,

    /// The requests of each account.
    accounts: RefCell<HashMap<String, Jobs>>,
    /// Who waits for the answer of each job.
    asking: RefCell<HashMap<u64, oneshot::Sender<Result<Answer, String>>>>,
    spending: RefCell<Spending>,
    /// Bands waiting for an answer.
    bands: RefCell<State>,
    /// Tries under way of texts going out: their ticket and serial.
    tries: RefCell<HashSet<(String, u64)>>,
    /// Held by whoever reads the text a chat holds and then changes it.
    sends: Turns,
    /// While the translations from before are filed: what else was.
    filed: RefCell<Option<BTreeSet<RecordRef>>>,
}

impl Plugin {
    /// Takes a `ready` delivery, by its id. As for the others, its result
    /// comes as an [`Output::Done`], now or from a later [`Plugin::answer`].
    #[must_use]
    pub fn ready(&mut self, delivery: String, ready: Ready) -> Vec<Output> {
        self.awake = true;
        self.deliver(delivery, |core| async move {
            // First what the menus and the counters say.
            let _ = core
                .logged("what was used before", core.adopt_usage())
                .await;
            core.publish().await?;
            if ready.reason != ReadyReason::Restarted {
                core.batch(vec![put(Owner::default(), REDRAW, &true)])
                    .await?;
            }
            core.clone().spawn(async move {
                let _ = core
                    .logged("the translations from before", core.adopt())
                    .await;
                core.draw_again().await;
            });
            Ok(Value::Null)
        })
    }

    #[must_use]
    pub fn event(&mut self, delivery: String, event: Event) -> Vec<Output> {
        self.deliver(delivery, |core| async move {
            match event {
                Event::MessageStored(stored) => core.sent(stored).await?,
                Event::SettingsChanged(changed) => core.settings_changed(changed).await?,
                Event::Unsupported => {}
            }
            Ok(Value::Null)
        })
    }

    /// Takes a `hook` delivery. Its result is a `Verdict`.
    #[must_use]
    pub fn hook(&mut self, delivery: String, hook: Hook) -> Vec<Output> {
        self.deliver(delivery, |core| async move {
            if hook.stage != Stage::Transform {
                return Err(Error::new(code::INVALID_PARAMS, "not a transform"));
            }
            core.transform(hook).await.map(|verdict| json!(verdict))
        })
    }

    #[must_use]
    pub fn ui_needed(&mut self, delivery: String, needed: Needed) -> Vec<Output> {
        self.deliver(delivery, |core| async move {
            match needed.key {
                UiKey::Message(message) => core.band_needed(message).await?,
                UiKey::Ticket(ticket) => core.ticket_needed(&ticket).await?,
                UiKey::Chat(chat) => core.chat_needed(&chat).await?,
                UiKey::Default(_) => {}
            }
            Ok(Value::Null)
        })
    }

    #[must_use]
    pub fn ui_action(&mut self, delivery: String, action: UiAction) -> Vec<Output> {
        let cause = delivery.clone();
        self.deliver(delivery, |core| async move {
            let unknown = || Error::new(code::INVALID_PARAMS, "unknown action");
            let chosen = Action::parse(&action.action).ok_or_else(unknown)?;
            let typed = |name: &str| action.values.get(name).cloned().unwrap_or_default();
            match (chosen, action.key) {
                (Action::Translate { target, asked }, UiKey::Message(message)) => {
                    let target = or_typed(target, typed(crate::ui::TARGET));
                    core.band_asked(message, target, asked).await?;
                }
                (Action::Hide, UiKey::Message(message)) => core.hide(&message).await?,
                (Action::Contact { language }, UiKey::Chat(chat)) => {
                    let language = or_typed(language, typed(crate::ui::CONTACT));
                    core.set_contact(&chat, &language, &cause).await?;
                }
                (Action::Mine { language }, UiKey::Chat(chat)) => {
                    let language = or_typed(language, typed(crate::ui::MINE));
                    core.set_mine(&chat, &language, &cause).await?;
                }
                (Action::TurnOff, UiKey::Chat(chat)) => core.turn_off(&chat, &cause).await?,
                (Action::SendTranslated, UiKey::Ticket(ticket)) => {
                    core.release(&ticket, true, cause).await?;
                }
                (Action::SendOriginal, UiKey::Ticket(ticket)) => {
                    core.release(&ticket, false, cause).await?;
                }
                (Action::Retry, UiKey::Ticket(ticket)) => core.retry(ticket, cause).await?,
                (Action::Test, UiKey::Default(_)) => {
                    core.clone().spawn(async move { core.test().await });
                }
                (Action::ResetUsage, UiKey::Default(_)) => core.reset_usage(),
                _ => return Err(unknown()),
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
        if !std::mem::replace(&mut self.awake, true) {
            let core = Rc::clone(&self.core);
            self.core.tasks.spawn(async move { core.wake_up().await });
        }
        self.core.go_on()
    }
}

fn or_typed(chosen: String, typed: String) -> String {
    let language = if chosen.is_empty() { typed } else { chosen };
    language.trim().to_owned()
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

    /// After Parlo opened: the menus follow the interface language, and what
    /// an earlier instance was drawing goes on.
    async fn wake_up(&self) {
        let made_in: Option<String> = self.get(app(chats::MENUS)).await.ok().flatten();
        if let (Some(made_in), Ok(locale)) = (made_in, self.locale().await)
            && made_in != locale
        {
            let _ = self.logged("the menus", self.publish()).await;
            self.draw_chats().await;
        }
        if let Ok(Some(true)) = self.get(app(REDRAW)).await {
            self.redraw().await;
        }
    }

    /// After `ready`: bands and lines are as old as the version that drew
    /// them, and a trap took those of the session.
    async fn draw_again(&self) {
        for anchor in [crate::ui::MESSAGE_BAND, draft::TICKET_BAND] {
            let _ = self.logged("a refresh", self.refresh(anchor, None)).await;
        }
        if let Ok(Some(true)) = self.get(app(REDRAW)).await {
            self.redraw().await;
        }
    }

    async fn redraw(&self) {
        self.draw_chats().await;
        if self
            .logged("the bands", self.redraw_bands())
            .await
            .is_some()
        {
            let done = self.batch(vec![Op::Delete(app(REDRAW))]);
            let _ = self.logged("the end of the drawing", done).await;
        }
    }

    async fn call<T: DeserializeOwned>(&self, call: HostCall) -> Result<T, Error> {
        let (sender, answer) = oneshot::channel();
        let id = self.next();
        self.calls.borrow_mut().insert(id, sender);
        self.out.borrow_mut().push(Output::Call { id, call });
        let answer = answer
            .await
            .unwrap_or_else(|_| Err(Error::new(code::CANCELLED, "the call was dropped")))?;
        serde_json::from_value(answer)
            .map_err(|_| Error::new(code::FAILED, "Parlo's answer was not understood"))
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
        self.note(format!("{what}: {}", error.code));
    }

    fn note(&self, line: String) {
        let id = self.next();
        let call = HostCall::Log(line);
        self.out.borrow_mut().push(Output::Call { id, call });
    }

    async fn get<T: DeserializeOwned>(&self, at: RecordRef) -> Result<Option<T>, Error> {
        self.call(HostCall::StoreGet(at)).await
    }

    async fn batch(&self, ops: Vec<Op>) -> Result<(), Error> {
        self.filed_meanwhile(&ops);
        self.call(HostCall::StoreBatch(ops)).await
    }

    /// Every record under `key`, of one account or of all.
    async fn list(&self, account: Option<&str>, key: &str) -> Result<Vec<Record>, Error> {
        let mut records = Vec::new();
        let mut after = None;
        loop {
            let page: Page = self
                .call(HostCall::StoreList(Query {
                    account: account.map(str::to_owned),
                    owner: None,
                    prefix: key.to_owned(),
                    after,
                    limit: Some(PAGE),
                }))
                .await?;
            records.extend(page.records);
            after = page.after;
            if after.is_none() {
                return Ok(records);
            }
        }
    }

    async fn setting<T: DeserializeOwned + Default>(
        &self,
        key: &str,
        chat: Option<&ChatRef>,
    ) -> Result<T, Error> {
        let setting = SettingRef {
            key: key.to_owned(),
            chat: chat.cloned(),
        };
        let value: Option<T> = self.call(HostCall::StoreSetting(setting)).await?;
        Ok(value.unwrap_or_default())
    }

    async fn config(&self) -> Result<Config, Error> {
        let provider: String = self.setting("provider", None).await?;
        let settings = Settings {
            provider: Some(provider).filter(|provider| !provider.is_empty()),
            classifier_model: self.setting("classifier-model", None).await?,
            model: self.setting("model", None).await?,
            ..Settings::default()
        };
        Ok(settings.config())
    }

    async fn locale(&self) -> Result<String, Error> {
        let info: Info = self.call(HostCall::Info).await?;
        Ok(info.locale)
    }

    async fn set_tree(
        &self,
        anchor: &str,
        key: UiKey,
        tree: Option<Tree>,
        keep: Keep,
    ) -> Result<(), Error> {
        let anchor = anchor.to_owned();
        self.call(HostCall::UiSet(SetTree {
            anchor,
            key,
            tree,
            keep,
        }))
        .await
    }

    async fn refresh(&self, anchor: &str, chat: Option<&ChatRef>) -> Result<(), Error> {
        self.call(HostCall::UiRefresh(Refresh {
            anchor: anchor.to_owned(),
            chat: chat.cloned(),
        }))
        .await
    }

    async fn toast(&self, text: parlo_plugin_types::Label, tone: Tone) {
        let toast = self.call(HostCall::UiToast(Toast { text, tone }));
        let _: Option<()> = self.logged("a notice", toast).await;
    }
}

const EVERY: UiKey = UiKey::Default(Star::Star);

fn band(node: Node) -> Option<Tree> {
    Some(Tree::Band(node))
}

fn chat_of(message: &MessageRef) -> ChatRef {
    ChatRef {
        account: message.account.clone(),
        chat: message.chat.clone(),
    }
}

fn chat_of_ticket(ticket: &TicketRef) -> ChatRef {
    ChatRef {
        account: ticket.account.clone(),
        chat: ticket.chat.clone(),
    }
}

/// A record of the app.
fn app(key: &str) -> RecordRef {
    at(Owner::default(), key)
}

fn at(owner: Owner, key: &str) -> RecordRef {
    RecordRef {
        account: None,
        owner,
        key: key.to_owned(),
    }
}

fn put(owner: Owner, key: &str, value: &impl Serialize) -> Op {
    Op::Put(Record {
        at: at(owner, key),
        value: json!(value),
    })
}
