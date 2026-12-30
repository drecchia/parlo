//! What each delivery does. The calls are the host's ([`Host`]), and the
//! instance may end at any of them: what must last is in records.

mod adopt;
mod compile;
mod scenarios;
mod ticket;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::task::Waker;

use parlo_plugin_types::{
    ChatRef, Error, Event, Findings, Hook, Keep, Needed, Node, Op, Owner, Page, Query, Ready,
    Record, RecordRef, SetSetting, SetTree, SettingRef, SettingsChanged, Star, TicketRef, Toast,
    Tone, Tree, UiAction, UiKey, code, draft,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::host::{Host, HostCall};
use crate::i18n::{error_text, host_error};
use crate::records::{self, InUse, Kept};
use crate::scenario::{self, ChatScenario, Failure};
use crate::view::{self, State};
use crate::{Mode, NO_PROVIDER, Settings, findings, source_digest};
use compile::Job;

/// Work that goes on after its delivery was answered ([`Plugin::later`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Later {
    /// Compiles what is missing: the global scenario and, with a chat, its
    /// own. Also what the first delivery of an instance starts, since the
    /// one before may have ended in the middle.
    Compile(Option<ChatRef>),
    /// Compiles the global scenario and every chat's, for a new classifier.
    CompileAll,
    Rewrite(TicketRef),
    /// Files what Parlo kept of the chats while this was a part of it, then
    /// compiles what is missing.
    Adopt,
}

pub struct Plugin<H> {
    host: H,
    /// The compilations under way, and who waits for each.
    compiling: RefCell<HashMap<Job, Vec<Waker>>>,
    rewriting: RefCell<HashSet<TicketRef>>,
}

/// Everything a check, a compilation or a tree is decided by.
struct Standing {
    settings: Settings,
    own: Option<ChatScenario>,
    /// The last compilation of the scenario in force that failed.
    failed: Option<Failure>,
}

impl Standing {
    fn source(&self) -> String {
        self.own
            .as_ref()
            .map_or_else(|| self.settings.source(), |own| own.source(&self.settings))
    }

    fn scenario(&self) -> &str {
        self.own
            .as_ref()
            .map_or(&self.settings.scenario, |own| &own.text)
            .trim()
    }

    fn to_compile(&self) -> bool {
        scenario::to_compile(&self.settings, self.own.as_ref(), self.failed.as_ref())
    }

    /// The same, whatever failed before.
    fn stale(&self) -> bool {
        scenario::to_compile(&self.settings, self.own.as_ref(), None)
    }
}

impl<H: Host> Plugin<H> {
    pub fn new(host: H) -> Self {
        Self {
            host,
            compiling: RefCell::default(),
            rewriting: RefCell::default(),
        }
    }

    /// Publishes the menu and the bands every chat starts with.
    pub async fn ready(&self, _: Ready) -> Result<Option<Later>, Error> {
        // First of all: a text sent right after is checked with these.
        if let Err(error) = self.adopt_questions().await {
            self.host
                .log(&format!("the questions from before: {}", error.code));
        }
        self.set_tree(
            view::CHAT_MENU,
            UiKey::Default(Star::Star),
            Some(Tree::Menu(view::chat_menu(false))),
            Keep::Stored,
        )
        .await?;
        self.draw_global().await?;
        Ok(Some(Later::Adopt))
    }

    pub async fn event(&self, event: Event) -> Result<Option<Later>, Error> {
        match event {
            Event::SettingsChanged(changed) => self.settings_changed(changed).await,
            _ => Ok(None),
        }
    }

    async fn settings_changed(&self, changed: SettingsChanged) -> Result<Option<Later>, Error> {
        let later = match changed.key.as_str() {
            // Moving the threshold reviews it, for the classifier in use.
            "threshold" => {
                self.review_threshold().await?;
                None
            }
            "classifier-model" => Some(Later::CompileAll),
            "enabled" | "provider" | "rewrite-provider" => Some(Later::Compile(changed.chat)),
            _ => None,
        };
        self.draw_global().await?;
        Ok(later)
    }

    /// The text that is about to leave. A text that went unchecked for want
    /// of questions leaves them to be compiled for the next.
    pub async fn guard(&self, hook: Hook) -> (Result<Findings, Error>, Option<Later>) {
        // The user passed over it: Send anyway is never checked again, nor
        // paid for.
        if !hook.accepted.is_empty() {
            return (Ok(Findings::default()), None);
        }
        let answer = self.check(&hook).await.map_err(|mut error| {
            // Not even the settings could be read: `on-error` decides, and
            // says why.
            if error
                .detail
                .as_ref()
                .is_none_or(|detail| detail.get("reason").is_none())
            {
                let reason = error_text(&host_error(&error));
                error.detail = Some(serde_json::json!({ "reason": reason }));
            }
            error
        });
        let later = answer.is_err().then_some(Later::Compile(Some(hook.chat)));
        (answer, later)
    }

    pub async fn ui_needed(&self, needed: Needed) -> Result<(), Error> {
        match (needed.anchor.as_str(), needed.key) {
            (draft::TICKET_BAND, UiKey::Ticket(ticket)) => self.draw_ticket(&ticket).await,
            (draft::COMPOSER_BAND, UiKey::Chat(chat)) => self.draw_chat(&chat).await,
            _ => self.draw_global().await,
        }
    }

    /// `cause` is the id of the delivery.
    pub async fn ui_action(&self, cause: &str, action: UiAction) -> Result<Option<Later>, Error> {
        let scenario = action.values.get(view::SCENARIO).map(String::as_str);
        match (&action.key, action.action.as_str()) {
            (UiKey::Ticket(ticket), act) => self.ticket_action(ticket, act, cause).await,
            (UiKey::Chat(chat), act) => self.scenario_action(chat, act, scenario, cause).await,
            (UiKey::Default(_), view::SAVE) => self.save_global(scenario).await,
            (UiKey::Default(_), view::KEEP_THRESHOLD) => {
                self.review_threshold().await?;
                self.draw_global().await?;
                Ok(None)
            }
            _ => Err(unknown_action()),
        }
    }

    /// Runs what a delivery left for later. It answers nobody, so what fails
    /// here is shown by itself, or only logged.
    pub async fn later(&self, later: Later) {
        let done = match &later {
            Later::Compile(chat) => self.compile_missing(chat.as_ref()).await,
            Later::CompileAll => self.compile_all().await,
            Later::Rewrite(ticket) => self.rewrite(ticket).await,
            Later::Adopt => {
                if let Err(error) = self.adopt().await {
                    self.host
                        .log(&format!("the chats from before: {}", error.code));
                }
                self.compile_missing(None).await
            }
        };
        if let Err(error) = done {
            let what = match later {
                Later::Rewrite(_) => "a rewrite",
                _ => "compiling",
            };
            self.host.log(&format!("{what} stopped: {}", error.code));
        }
    }

    // What is in force.

    /// The settings in force, for `chat` when there is one, with the
    /// questions made from the scenario it uses.
    async fn standing(&self, chat: Option<&ChatRef>) -> Result<Standing, Error> {
        let settings = self.settings(chat).await?;
        let own = match chat {
            Some(_) => self.text("chat-scenario", chat).await?,
            None => String::new(),
        };
        let own = own.trim();
        let mut standing = Standing {
            settings,
            own: None,
            failed: None,
        };
        let stored = match chat {
            Some(chat) if !own.is_empty() => {
                let kept: Kept = self.get(records::of_chat(chat)).await?.unwrap_or_default();
                let source = source_digest(own, &standing.settings.classifier_model());
                // One for an older text is not its own any more.
                let made = kept.compiled.filter(|made| made.scenario == own);
                standing.own = Some(ChatScenario {
                    text: own.to_owned(),
                    compiled: scenario::cached(&standing.settings, &made, &source).or(made),
                });
                kept.failed
            }
            _ => self.get(records::of_app(records::FAILED)).await?,
        };
        let source = standing.source();
        standing.failed = stored
            .filter(|failed| failed.source == source)
            // Nothing was asked, so nothing is kept: choosing one is enough.
            .or_else(|| {
                let missing = standing.settings.preparer().provider.is_err();
                (missing && standing.stale()).then(|| Failure {
                    source,
                    error: NO_PROVIDER.to_owned(),
                })
            });
        Ok(standing)
    }

    async fn settings(&self, chat: Option<&ChatRef>) -> Result<Settings, Error> {
        let in_use: InUse = self
            .get(records::of_app(records::IN_USE))
            .await?
            .unwrap_or_default();
        let defaults = Settings::default();
        Ok(Settings {
            enabled: self.flag("enabled", chat).await?,
            guarded: self.flag(view::GUARDED, chat).await?,
            provider: self.provider("provider").await?,
            classifier_model: self.text("classifier-model", None).await?,
            scenario: self.text("scenario", None).await?,
            compiled: in_use.compiled,
            threshold: self
                .setting::<f64>("threshold", None)
                .await?
                .map_or(defaults.threshold, |percent| percent / 100.0),
            threshold_model: in_use.threshold_model,
            mode: match self.text("mode", None).await?.as_str() {
                "block-and-rewrite" => Mode::BlockAndRewrite,
                _ => Mode::Block,
            },
            fail_open: self.flag("fail-open", None).await?,
            allow_send_anyway: self.flag("allow-send-anyway", None).await?,
            rewrite_provider: self.provider("rewrite-provider").await?,
            rewrite_model: self.text("rewrite-model", None).await?,
            rewrite_prompt: self.text("rewrite-prompt", None).await?,
            preparation_model: self.text("preparation-model", None).await?,
        })
    }

    async fn flag(&self, key: &str, chat: Option<&ChatRef>) -> Result<bool, Error> {
        Ok(self.setting(key, chat).await?.unwrap_or(false))
    }

    async fn text(&self, key: &str, chat: Option<&ChatRef>) -> Result<String, Error> {
        Ok(self.setting(key, chat).await?.unwrap_or_default())
    }

    async fn provider(&self, key: &str) -> Result<Option<String>, Error> {
        let id: Option<String> = self.setting(key, None).await?;
        Ok(id.filter(|id| !id.is_empty()))
    }

    // Trees.

    /// What does not depend on a chat: the plugin's part of Settings, and the
    /// line of the chats without a scenario of their own.
    async fn draw_global(&self) -> Result<(), Error> {
        let standing = self.standing(None).await?;
        let state = self.state(&standing, None);
        let star = UiKey::Default(Star::Star);
        self.set_band(
            draft::SETTINGS_BAND,
            star.clone(),
            view::settings(&standing.settings, state),
            Keep::Stored,
        )
        .await?;
        let line = view::composer(&standing.settings, None, state);
        self.set_band(draft::COMPOSER_BAND, star, line, Keep::Stored)
            .await
    }

    /// The line and the menu of one chat. Without a scenario of its own it
    /// has those of every chat.
    async fn draw_chat(&self, chat: &ChatRef) -> Result<(), Error> {
        let standing = self.standing(Some(chat)).await?;
        let state = self.state(&standing, Some(chat));
        let key = || UiKey::Chat(chat.clone());
        let own = standing.own.as_ref();
        let menu = own.map(|_| Tree::Menu(view::chat_menu(true)));
        self.set_tree(view::CHAT_MENU, key(), menu, Keep::Stored)
            .await?;
        let line = own.map(|own| Tree::Band(view::composer(&standing.settings, Some(own), state)));
        // A line that says "compiling" must not outlive who compiles.
        let keep = if state.running {
            Keep::Session
        } else {
            Keep::Stored
        };
        self.set_tree(draft::COMPOSER_BAND, key(), line, keep).await
    }

    fn state<'a>(&self, standing: &'a Standing, chat: Option<&ChatRef>) -> State<'a> {
        let job = Job::of(standing, chat);
        State {
            running: self.compiling.borrow().contains_key(&job),
            failed: standing.failed.as_ref(),
        }
    }

    async fn set_band(
        &self,
        anchor: &str,
        key: UiKey,
        tree: Node,
        keep: Keep,
    ) -> Result<(), Error> {
        self.set_tree(anchor, key, Some(Tree::Band(tree)), keep)
            .await
    }

    async fn set_tree(
        &self,
        anchor: &str,
        key: UiKey,
        tree: Option<Tree>,
        keep: Keep,
    ) -> Result<(), Error> {
        let request = SetTree {
            anchor: anchor.to_owned(),
            key,
            tree,
            keep,
        };
        self.host.call(HostCall::UiSet(request)).await.map(drop)
    }

    /// A toast that cannot be shown stops nothing.
    async fn toast(&self, text: parlo_plugin_types::Label, tone: Tone) {
        let toast = HostCall::Toast(Toast { text, tone });
        if let Err(error) = self.host.call(toast).await {
            self.host.log(&format!("a toast: {}", error.code));
        }
    }

    // Typed calls.

    async fn setting<T: DeserializeOwned>(
        &self,
        key: &str,
        chat: Option<&ChatRef>,
    ) -> Result<Option<T>, Error> {
        let call = HostCall::StoreSetting(SettingRef {
            key: key.to_owned(),
            chat: chat.cloned(),
        });
        read(self.host.call(call).await?)
    }

    async fn set_setting(
        &self,
        key: &str,
        chat: Option<&ChatRef>,
        value: Value,
    ) -> Result<(), Error> {
        let call = HostCall::SetSetting(SetSetting {
            key: key.to_owned(),
            chat: chat.cloned(),
            value,
            // The scenarios decide nothing the host does.
            cause: None,
        });
        self.host.call(call).await.map(drop)
    }

    async fn get<T: DeserializeOwned>(&self, at: RecordRef) -> Result<Option<T>, Error> {
        let value = self.host.call(HostCall::StoreGet(at)).await?;
        // One that no longer reads is one that is not there.
        Ok(serde_json::from_value(value).ok())
    }

    async fn write(&self, ops: Vec<Op>) -> Result<(), Error> {
        if ops.is_empty() {
            return Ok(());
        }
        self.host.call(HostCall::StoreBatch(ops)).await.map(drop)
    }

    /// What became of the chats' own scenarios, in one account or in all.
    async fn kept(&self, account: Option<&str>) -> Result<Vec<(ChatRef, Kept)>, Error> {
        let mut found = Vec::new();
        let mut after = None;
        loop {
            let query = Query {
                account: account.map(str::to_owned),
                prefix: records::COMPILED.to_owned(),
                after,
                ..Query::default()
            };
            let answer = self.host.call(HostCall::StoreList(query)).await?;
            let page: Page = serde_json::from_value(answer).map_err(|_| unreadable())?;
            for Record { at, value } in page.records {
                if let (Owner::Chat(chat), Ok(kept)) = (at.owner, serde_json::from_value(value)) {
                    found.push((chat, kept));
                }
            }
            after = page.after;
            if after.is_none() {
                return Ok(found);
            }
        }
    }
}

fn read<T: DeserializeOwned>(value: Value) -> Result<Option<T>, Error> {
    serde_json::from_value(value).map_err(|_| unreadable())
}

fn unreadable() -> Error {
    Error::new(code::FAILED, "Parlo's answer was not understood")
}

fn unknown_action() -> Error {
    Error::new(code::INVALID_PARAMS, "unknown action")
}

fn put(at: RecordRef, value: impl serde::Serialize) -> Op {
    Op::Put(Record {
        at,
        value: serde_json::json!(value),
    })
}
