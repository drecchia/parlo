//! Answers what a plugin calls. `authorize` stands before each answer: here,
//! and once more in the worker for what is written to an account.

mod adoption;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::oneshot;

use super::super::authorize::{Place, Thing, out_of_scope};
use super::super::condition::effective;
use super::super::consent;
use super::super::data::store;
use super::super::engine::BoxFuture;
use super::super::manifest::{LLM_USE, MESSAGES_READ, Setting, SettingScope, SettingType, is_path};
use super::super::runtime::{Function, HostApi, HostCall, Level};
use super::super::types::{
    Batch, Chat, ChatRef, ChatRequest, Close, Completion, EnsureLocal, Error, Found, GetChat, Info,
    Keep, Local, MessageRef, Messages, Open, Owner, Post, Posted, Query, ReadMessages, RecordRef,
    Refresh, Resolve, Restore, SetSetting, SettingRef, Sleep, TicketStatus, Toast, Transcribe,
    Transcript, UiKey, code, draft,
};
use super::super::ui::Anchor;
use super::super::ui::keeper::effective as kept_as;
use super::super::ui::tree::{self, Drawing};
use super::files::Files;
use super::gate::{Op, OutboxCall, Reply, SetTree};
use super::{Dialog, Link, Live, News, OpenCall, Shared, llm, lock, unavailable};

/// What one plugin reaches.
pub struct Api {
    shared: Weak<Shared>,
    live: Arc<Live>,
    blobs: Arc<Blobs>,
}

/// The files the plugin's instances were given, by blob id. Where one is, is
/// asked again when it is used.
#[derive(Default)]
struct Blobs {
    given: Mutex<HashMap<String, Blob>>,
    last: AtomicU64,
}

#[derive(Clone, PartialEq)]
struct Blob {
    instance: u64,
    message: MessageRef,
}

impl Blobs {
    /// The id of a message's file for this instance: the same one each time.
    fn give(&self, blob: Blob) -> String {
        let mut given = lock(&self.given);
        let known = given.iter().find(|(_, known)| **known == blob);
        if let Some((id, _)) = known {
            return id.clone();
        }
        let id = format!("blob-{}", self.last.fetch_add(1, Ordering::Relaxed));
        given.insert(id.clone(), blob);
        id
    }

    fn get(&self, id: &str, instance: u64) -> Option<Blob> {
        lock(&self.given)
            .get(id)
            .filter(|blob| blob.instance == instance)
            .cloned()
    }

    fn ended(&self, instance: u64) {
        lock(&self.given).retain(|_, blob| blob.instance != instance);
    }
}

/// The components a tree may have, for `host.has`.
const COMPONENTS: [&str; 7] = [
    "Stack",
    "Text",
    "Progress",
    "Button",
    "Setting",
    draft::INPUT,
    draft::COLLAPSIBLE,
];

impl Api {
    pub fn new(shared: Weak<Shared>, live: Arc<Live>) -> Self {
        Self {
            shared,
            live,
            blobs: Arc::default(),
        }
    }
}

impl HostApi for Api {
    fn has(&self, name: &str) -> bool {
        match name.strip_prefix("component:") {
            Some(name) => COMPONENTS.contains(&name),
            None => self.live.manifest.has(name).unwrap_or(false),
        }
    }

    fn log(&self, level: Level, text: &str) {
        if let Some(shared) = self.shared.upgrade() {
            let level = match level {
                Level::Error => "error",
                Level::Warn => "warn",
                Level::Info => "info",
                Level::Debug => "debug",
            };
            shared.log(&self.live.id, level, text);
        }
    }

    fn call(&self, call: HostCall) -> BoxFuture<Result<String, Error>> {
        let shared = self.shared.upgrade();
        let live = Arc::clone(&self.live);
        let blobs = Arc::clone(&self.blobs);
        Box::pin(async move {
            let shared = shared.ok_or_else(|| unavailable("Parlo is closing"))?;
            let _open = OpenCall::new(&shared);
            let began = call.from.as_ref().and_then(|from| from.began);
            let asked = Asked {
                shared,
                live,
                began,
                blobs,
                instance: call.instance,
            };
            let request = &*call.request;
            match call.function {
                Function::UiSet => asked.set(request).await,
                Function::StoreGet => asked.get(request).await,
                Function::StoreList => asked.list(request).await,
                Function::StoreBatch => asked.batch(request).await,
                Function::StoreSetting => asked.setting(request),
                Function::EnsureLocal => asked.ensure_local(request).await,
                Function::Transcribe => asked.transcribe(request).await,
                Function::HostInfo => asked.info(),
                Function::HostSleep => asked.sleep(request).await,
                Function::StoreSetSetting => asked.set_setting(request).await,
                Function::LlmChat => asked.chat(request).await,
                Function::LlmRequest => asked.request(request).await,
                Function::UiToast => asked.toast(request),
                Function::UiOpen => asked.open(request),
                Function::UiClose => asked.close(request),
                Function::UiRefresh => asked.refresh(request).await,
                Function::MessagesRead => asked.read(request).await,
                Function::ChatsGet => asked.chat_of(request),
                Function::OutboxStatus => {
                    let TicketStatus { ticket } = parse(request)?;
                    asked.outbox(ticket, OutboxCall::Status).await
                }
                Function::OutboxResolve => {
                    let asks: Resolve = parse(request)?;
                    let call = OutboxCall::Resolve {
                        text: asks.text,
                        mentions: asks.mentions,
                        cause: asks.cause,
                    };
                    asked.outbox(asks.ticket, call).await
                }
                Function::OutboxRestore => {
                    let asks: Restore = parse(request)?;
                    let call = OutboxCall::Restore {
                        text: asks
                            .text
                            .map(|text| (text, asks.mentions.unwrap_or_default())),
                        cause: asks.cause,
                    };
                    asked.outbox(asks.ticket, call).await
                }
                Function::LegacyRead => asked.read_legacy(request).await,
                Function::LegacyFinish => asked.finish_legacy(request).await,
            }
        })
    }

    fn instance_ended(&self, instance: u64) {
        self.blobs.ended(instance);
    }
}

struct Asked {
    shared: Arc<Shared>,
    live: Arc<Live>,
    began: Option<i64>,
    blobs: Arc<Blobs>,
    instance: u64,
}

impl Asked {
    async fn ensure_local(&self, request: &str) -> Result<String, Error> {
        let EnsureLocal { message, manual } = parse(request)?;
        let (message, _) = self.local(message, manual).await?;
        let blob = self.blobs.give(Blob {
            instance: self.instance,
            message,
        });
        answer(&Local { blob })
    }

    /// The message as it is called now, and its file.
    async fn local(
        &self,
        message: MessageRef,
        manual: bool,
    ) -> Result<(MessageRef, PathBuf), Error> {
        let live = Arc::clone(&self.live);
        self.worker(&message.account.clone(), |reply| Op::EnsureLocal {
            live,
            message,
            manual,
            reply,
        })
        .await
    }

    async fn transcribe(&self, request: &str) -> Result<String, Error> {
        let asked: Transcribe = parse(request)?;
        self.shared
            .allow(&self.live, Thing::Call(LLM_USE), Place::App)?;
        let blob = self
            .blobs
            .get(&asked.blob, self.instance)
            .ok_or_else(|| Error::new(code::GONE, "this instance was given no such blob"))?;
        let provider = self.shared.provider_of(&self.live, &asked.provider)?;
        // From here on, deleting the message ends this. What happened before
        // is asked of the worker again: the message may be gone, or its chat
        // locked or left out.
        let gone = self.shared.upload_of(&blob.message)?;
        let (_, path) = self.local(blob.message, false).await?;
        if let Some(stand_in) = &*lock(&self.shared.stand_in) {
            return answer(&stand_in().map_err(|refusal| refusal.of_audio())?);
        }
        let transcript = tokio::select! {
            transcript = llm::transcribe(
                provider,
                &asked.model,
                asked.options.as_ref(),
                &path,
            ) => transcript?,
            _ = gone => return Err(Error::new(code::GONE, "the message was removed")),
        };
        answer(&transcript)
    }

    fn info(&self) -> Result<String, Error> {
        answer(&Info {
            locale: self.shared.locale().to_owned(),
        })
    }

    async fn sleep(&self, request: &str) -> Result<String, Error> {
        const LONGEST: Duration = Duration::from_secs(10 * 60);
        let Sleep { ms } = parse(request)?;
        tokio::time::sleep(Duration::from_millis(ms).min(LONGEST)).await;
        empty()
    }

    async fn set_setting(&self, request: &str) -> Result<String, Error> {
        let SetSetting {
            key,
            chat,
            value,
            cause,
        } = parse(request)?;
        let setting = self.declared(&key)?;
        if setting.kind == SettingType::Provider {
            return Err(Error::new(
                code::CAPABILITY_DENIED,
                "only the user picks a provider",
            ));
        }
        // An empty text is a value of its own: none.
        let empty_text = setting.kind == SettingType::String && value.is_string();
        if !value.is_null() && !empty_text && !setting.takes(&value) {
            return Err(Error::new(
                code::INVALID_PARAMS,
                "the setting cannot have this value",
            ));
        }
        // First whether it may see the chat at all: a locked one answers as one
        // that is not there.
        match &chat {
            Some(chat) => {
                self.shared.allow_chat(&self.live, Thing::Own, chat)?;
            }
            None => self.shared.allow(&self.live, Thing::Own, Place::App)?,
        }
        // Consent said "only while this is on": the plugin cannot be who turns
        // it on.
        if consent::decides(&self.live.manifest, &key) {
            self.shared
                .answers_the_user(&self.live.id, cause.as_deref(), chat.as_ref())?;
        }
        let plugin = self.live.id.clone();
        let Some(chat) = chat else {
            if setting.scope == SettingScope::Chat {
                return Err(Error::new(code::INVALID_PARAMS, "this setting is a chat's"));
            }
            self.shared
                .files()
                .ask(move |files| files.set_setting(&plugin, &key, value))
                .await?;
            return empty();
        };
        if setting.scope == SettingScope::App {
            return Err(Error::new(
                code::INVALID_PARAMS,
                "this setting is the app's",
            ));
        }
        // In force once this answers: the next call may count on it.
        self.worker(&chat.account, |reply| Op::SetSetting {
            plugin,
            key,
            chat: chat.chat,
            value,
            reply: Some(reply),
        })
        .await?;
        empty()
    }

    fn declared(&self, key: &str) -> Result<&Setting, Error> {
        let mut settings = self.live.manifest.settings.iter();
        settings.find(|setting| setting.key == key).ok_or_else(|| {
            Error::new(
                code::INVALID_PARAMS,
                "the manifest declares no such setting",
            )
        })
    }

    async fn chat(&self, request: &str) -> Result<String, Error> {
        let asked: ChatRequest = parse(request)?;
        self.shared
            .allow(&self.live, Thing::Call(LLM_USE), Place::App)?;
        let provider = self.shared.provider_of(&self.live, &asked.provider)?;
        if let Some(stand_in) = &*lock(&self.shared.stand_in) {
            let Transcript { text } =
                stand_in().map_err(|refusal| refusal.of_model(&asked.model))?;
            return answer(&Completion { text, tokens: 0 });
        }
        answer(&llm::chat(provider, asked).await?)
    }

    async fn request(&self, request: &str) -> Result<String, Error> {
        let asked: Post = parse(request)?;
        self.shared
            .allow(&self.live, Thing::Call(LLM_USE), Place::App)?;
        if !is_path(&asked.path) {
            return Err(Error::new(code::INVALID_PARAMS, "this is not a path"));
        }
        // What the user agreed to, not what the manifest says by now.
        if !self.live.grant().consent.paths.contains(&asked.path) {
            return Err(Error::new(
                code::CAPABILITY_DENIED,
                "the manifest does not name this path",
            ));
        }
        let provider = self.shared.provider_of(&self.live, &asked.provider)?;
        if let Some(stand_in) = &*lock(&self.shared.stand_in) {
            let model = asked.body["model"].as_str().unwrap_or_default();
            let Transcript { text } = stand_in().map_err(|refusal| refusal.of_model(model))?;
            return answer(&Posted { body: text });
        }
        answer(&llm::request(provider, asked).await?)
    }

    fn toast(&self, request: &str) -> Result<String, Error> {
        let Toast { text, tone } = parse(request)?;
        if !self.shared.may_toast(&self.live.id) {
            let error = Error::new(code::RATE_LIMITED, "too many notices");
            return Err(error.retryable());
        }
        self.shared.tell(News::Says {
            plugin: self.live.id.clone(),
            text,
            tone,
        });
        empty()
    }

    fn open(&self, request: &str) -> Result<String, Error> {
        let Open {
            anchor,
            key,
            title,
            tree,
            cause,
        } = parse(request)?;
        self.at_dialog(&anchor, &key)?;
        let json = serde_json::to_string(&tree)
            .map_err(|_| Error::new(code::INVALID_PARAMS, "the tree could not be read"))?;
        let Drawing::Band(tree) = tree::parse(Anchor::Dialog, &json)? else {
            return Err(Error::new(code::INVALID_PARAMS, "a dialog is no menu"));
        };
        self.shared.open_dialog(
            Dialog {
                plugin: self.live.id.clone(),
                key,
                title,
                tree,
            },
            cause.as_deref(),
        )?;
        empty()
    }

    fn close(&self, request: &str) -> Result<String, Error> {
        let Close { anchor, key } = parse(request)?;
        self.at_dialog(&anchor, &key)?;
        self.shared.close_dialog(&self.live.id, Some(&key));
        empty()
    }

    fn at_dialog(&self, anchor: &str, key: &UiKey) -> Result<(), Error> {
        let thing = Thing::Tree(Anchor::Dialog.literal());
        match key {
            _ if anchor != Anchor::Dialog.literal() => Err(Error::new(
                code::INVALID_PARAMS,
                "only a dialog is opened and closed",
            )),
            UiKey::Default(_) => self.shared.allow(&self.live, thing, Place::App),
            UiKey::Chat(chat) => self.shared.allow_chat(&self.live, thing, chat).map(drop),
            UiKey::Message(_) | UiKey::Ticket(_) => Err(Error::new(
                code::INVALID_PARAMS,
                "a dialog is a chat's, or nobody's",
            )),
        }
    }

    async fn refresh(&self, request: &str) -> Result<String, Error> {
        let Refresh { anchor, chat } = parse(request)?;
        let anchor = Anchor::from_literal(&anchor)
            .ok_or_else(|| Error::new(code::INVALID_PARAMS, "there is no such anchor"))?;
        let accounts = match &chat {
            Some(chat) => {
                let thing = Thing::Tree(anchor.literal());
                self.shared.allow_chat(&self.live, thing, chat)?;
                vec![chat.account.clone()]
            }
            None => {
                let plugin = self.live.id.clone();
                self.shared
                    .files()
                    .run(move |files| files.forget_empty(&plugin, anchor));
                self.shared.ready_accounts()
            }
        };
        for account in accounts {
            let (plugin, chat) = (self.live.id.clone(), chat.clone());
            self.worker(&account, |reply| Op::Refresh {
                plugin,
                anchor,
                chat: chat.map(|chat| chat.chat),
                reply,
            })
            .await?;
        }
        self.shared.tell(News::Refresh {
            plugin: self.live.id.clone(),
            anchor,
            chat,
        });
        empty()
    }

    async fn read(&self, request: &str) -> Result<String, Error> {
        const MOST: usize = 100;
        let ReadMessages { messages: asked } = parse(request)?;
        if asked.len() > MOST {
            return Err(Error::new(
                code::TOO_LARGE,
                format!("at most {MOST} messages at once"),
            ));
        }
        let mut messages = Vec::with_capacity(asked.len());
        for message in asked {
            let live = Arc::clone(&self.live);
            let account = message.account.clone();
            let read = self
                .worker(&account, |reply| Op::Read {
                    live,
                    message,
                    reply,
                })
                .await;
            messages.push(read.map_or_else(Found::Error, Found::Message));
        }
        answer(&Messages { messages })
    }

    fn chat_of(&self, request: &str) -> Result<String, Error> {
        let GetChat { chat } = parse(request)?;
        let thing = Thing::Call(MESSAGES_READ);
        let facts = self.shared.allow_chat(&self.live, thing, &chat)?;
        let link = self.ready(&chat.account)?;
        answer(&Chat {
            name: link.name(&chat.chat),
            kind: facts.kind,
            chat,
        })
    }

    async fn outbox(&self, ticket: String, call: OutboxCall) -> Result<String, Error> {
        let account = self
            .shared
            .account_of(&ticket)
            .ok_or_else(|| Error::new(code::GONE, "it is no longer held for this"))?;
        let live = Arc::clone(&self.live);
        let value: Value = self
            .worker(&account, |reply| Op::Outbox {
                live,
                ticket,
                call,
                reply,
            })
            .await?;
        answer(&value)
    }

    async fn set(&self, request: &str) -> Result<String, Error> {
        #[derive(serde::Deserialize)]
        struct Request {
            anchor: String,
            key: UiKey,
            #[serde(default)]
            tree: Option<Value>,
            keep: Keep,
        }
        let request: Request = parse(request)?;
        let anchor = Anchor::from_literal(&request.anchor)
            .ok_or_else(|| Error::new(code::INVALID_PARAMS, "there is no such anchor"))?;
        if !anchor.takes(&request.key) {
            return Err(Error::new(
                code::INVALID_PARAMS,
                "this anchor has no trees for such a key",
            ));
        }
        let tree = match request.tree {
            // Kept, it says that there is nothing to draw: it is not asked for
            // again.
            None | Some(Value::Null)
                if request.keep == Keep::Stored
                    && !matches!(request.key, UiKey::Ticket(_))
                    && self.live.is_asked(anchor) =>
            {
                Some((tree::EMPTY.to_owned(), tree::parse(anchor, tree::EMPTY)?))
            }
            None | Some(Value::Null) => None,
            Some(tree) => {
                let json = tree.to_string();
                let drawing = tree::parse(anchor, &json)?;
                Some((json, drawing))
            }
        };
        let account = match &request.key {
            UiKey::Default(_) => {
                self.shared
                    .allow(&self.live, Thing::Tree(anchor.literal()), Place::App)?;
                let live = Arc::clone(&self.live);
                self.shared
                    .files()
                    .ask(move |files| files.set_default_tree(&live, anchor, tree))
                    .await??;
                return done();
            }
            UiKey::Message(message) => message.account.clone(),
            UiKey::Chat(chat) => chat.account.clone(),
            UiKey::Ticket(ticket) => ticket.account.clone(),
        };
        let set = Box::new(SetTree {
            live: Arc::clone(&self.live),
            anchor,
            keep: kept_as(request.keep, &request.key),
            key: request.key,
            tree,
            began: self.began,
        });
        self.worker(&account, |reply| Op::SetTree { set, reply })
            .await?;
        done()
    }

    async fn batch(&self, request: &str) -> Result<String, Error> {
        let Batch { ops } = parse(request)?;
        match store::target(&ops)?.map(str::to_owned) {
            Some(account) => {
                let plugin = self.live.id.clone();
                let began = self.began;
                self.worker(&account, |reply| Op::Batch {
                    plugin,
                    ops,
                    began,
                    reply,
                })
                .await?;
            }
            None => {
                self.shared.allow(&self.live, Thing::Own, Place::App)?;
                let plugin = self.live.id.clone();
                self.shared
                    .files()
                    .ask(move |files| files.batch(&plugin, &ops))
                    .await??;
            }
        }
        done()
    }

    async fn get(&self, request: &str) -> Result<String, Error> {
        let at: RecordRef = parse(request)?;
        let account = store::account(&at)?.map(str::to_owned);
        match &at.owner {
            Owner::Message(message) => {
                let chat = ChatRef {
                    account: message.account.clone(),
                    chat: message.chat.clone(),
                };
                self.shared.allow_chat(&self.live, Thing::Own, &chat)?;
            }
            Owner::Ticket(ticket) => {
                self.shared
                    .allow_chat(&self.live, Thing::Own, &super::chat_of(ticket))?;
            }
            Owner::Chat(chat) => {
                self.shared.allow_chat(&self.live, Thing::Own, chat)?;
            }
            Owner::None(_) => self.allow_account(account.as_deref())?,
        }
        let plugin = self.live.id.clone();
        let accounts: Vec<String> = account.iter().cloned().collect();
        let value = self
            .kept(&accounts, move |files| {
                files.get(&plugin, account.as_deref(), &at)
            })
            .await?;
        answer(&value)
    }

    /// Reads on the files thread. What a worker has to tidy first, since that
    /// thread only reads the accounts, it is asked for, and the read is tried
    /// again. More may turn up in between, but not for ever.
    async fn kept<T: Send + 'static>(
        &self,
        accounts: &[String],
        read: impl Fn(&mut Files) -> Result<T, Error> + Send + Sync + 'static,
    ) -> Result<T, Error> {
        const TRIES: usize = 4;
        let read = Arc::new(read);
        let mut tries = 1;
        loop {
            let again = Arc::clone(&read);
            let answer = self.shared.files().ask(move |files| again(files)).await?;
            match answer {
                Err(error)
                    if error.retryable && error.code == code::UNAVAILABLE && tries < TRIES =>
                {
                    tries += 1;
                    for account in accounts {
                        self.worker(account, |reply| Op::Settle { reply }).await?;
                    }
                }
                answer => return answer,
            }
        }
    }

    async fn list(&self, request: &str) -> Result<String, Error> {
        let query: Query = parse(request)?;
        let named = query.account.clone().or_else(|| match &query.owner {
            Some(Owner::Message(message)) => Some(message.account.clone()),
            Some(Owner::Chat(chat)) => Some(chat.account.clone()),
            Some(Owner::Ticket(ticket)) => Some(ticket.account.clone()),
            _ => None,
        });
        let accounts = match named {
            Some(account) => {
                self.allow_account(Some(&account))?;
                vec![account]
            }
            // Those of its scope whose chats are known, in one order.
            None => {
                let mut accounts = self.shared.ready_accounts();
                accounts.retain(|account| self.allow_account(Some(account)).is_ok());
                accounts
            }
        };
        let shared = Arc::clone(&self.shared);
        let live = Arc::clone(&self.live);
        let of = accounts.clone();
        let page = self
            .kept(&of, move |files| {
                files.list(&live.id, &accounts, &query, |account, chat| {
                    let chat = ChatRef {
                        account: account.to_owned(),
                        chat: chat.to_owned(),
                    };
                    shared.allow_chat(&live, Thing::Own, &chat).is_ok()
                })
            })
            .await?;
        answer(&page)
    }

    fn setting(&self, request: &str) -> Result<String, Error> {
        let SettingRef { key, chat } = parse(request)?;
        let setting = self.declared(&key)?;
        match &chat {
            Some(chat) => {
                self.shared.allow_chat(&self.live, Thing::Own, chat)?;
            }
            None if setting.scope == SettingScope::Chat => {
                return Err(Error::new(
                    code::INVALID_PARAMS,
                    "this setting is asked about a chat",
                ));
            }
            None => self.shared.allow(&self.live, Thing::Own, Place::App)?,
        }
        self.shared.with_saved(&self.live, chat.as_ref(), |saved| {
            answer(&effective(setting, saved(&key)))
        })
    }

    fn allow_account(&self, account: Option<&str>) -> Result<(), Error> {
        let Some(account) = account else {
            return self.shared.allow(&self.live, Thing::Own, Place::App);
        };
        self.ready(account)?;
        self.shared
            .allow(&self.live, Thing::Own, Place::Account(account))
    }

    /// The account's worker, once its locks are known. One that is not there
    /// is answered as one out of the scope.
    fn ready(&self, account: &str) -> Result<Arc<Link>, Error> {
        let link = self.shared.link(account).ok_or_else(out_of_scope)?;
        // A plugin that starts with Parlo may ask before that: it can retry.
        if !link.is_ready() {
            self.shared
                .allow(&self.live, Thing::Own, Place::Account(account))?;
            return Err(unavailable("the account is not open yet"));
        }
        Ok(link)
    }

    async fn worker<T>(&self, account: &str, op: impl FnOnce(Reply<T>) -> Op) -> Result<T, Error> {
        let link = self.ready(account)?;
        let (reply, answer) = oneshot::channel();
        link.send(op(reply));
        // Dropped unanswered when the account goes away meanwhile.
        answer
            .await
            .unwrap_or_else(|_| Err(unavailable("the account is closing")))
    }
}

/// The parser's message may quote what it read, so it stays out.
fn parse<T: DeserializeOwned>(request: &str) -> Result<T, Error> {
    serde_json::from_str(request).map_err(|error| {
        Error::new(
            code::INVALID_PARAMS,
            format!("the request could not be read, column {}", error.column()),
        )
    })
}

fn answer(value: &impl Serialize) -> Result<String, Error> {
    serde_json::to_string(value)
        .map_err(|_| Error::new(code::FAILED, "the answer could not be written"))
}

fn empty() -> Result<String, Error> {
    Ok("{}".to_owned())
}

fn done() -> Result<String, Error> {
    Ok("null".to_owned())
}
