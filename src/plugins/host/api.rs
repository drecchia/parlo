//! Answers what a plugin calls. `authorize` stands before each answer: here,
//! and once more in the worker for what is written to an account.

mod adoption;
mod calls;
mod exits;
mod files;
mod names;
mod sends;
mod serve;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::oneshot;

use super::super::authorize::{Place, Thing, out_of_scope};
use super::super::consent;
use super::super::data::blobs::{About, Folder, Kept, Source, Staged};
use super::super::data::store;
use super::super::engine::{BoxFuture, is_of_a_send};
use super::super::manifest::shared::Kind;
use super::super::manifest::{
    self, CALLS_AUDIO, LLM_USE, Setting, SettingScope, SettingType, is_path,
};
use super::super::runtime::{Flow, Function, Given, HostApi, HostCall, Level, is_function};
use super::super::types::{
    Batch, ChatRef, ChatRequest, Close, Completion, Copied, EnsureLocal, Error, Found, Info, Keep,
    Local, MessageRef, Messages, Op as RecordOp, Open, Owner, Post, Posted, Query, ReadMessages,
    RecordRef, Refresh, Resolve, Restore, Schedule, SetSetting, SettingRef, Sleep, TicketStatus,
    Toast, Transcribe, Transcript, UiKey, code, draft,
};
use super::super::ui::Anchor;
use super::super::ui::keeper::effective as kept_as;
use super::super::ui::tree::{self, Drawing};
use super::blobs::Blob;
use super::exits::{copy_of, is_the_users, waits};
use super::files::Files;
use super::gate::{Op, OutboxCall, Reply, SetTree};
use super::{Dialog, Link, Live, News, OpenCall, Shared, llm, lock, unavailable};

/// What one plugin reaches.
pub struct Api {
    shared: Weak<Shared>,
    live: Arc<Live>,
}

/// The components a tree may have, for `host.has`.
const COMPONENTS: [&str; 10] = [
    "Stack",
    "Text",
    "Progress",
    "Button",
    "Setting",
    draft::INPUT,
    draft::COLLAPSIBLE,
    draft::MESSAGE_PREVIEW,
    draft::LIST,
    draft::AUDIO_PLAYER,
];

/// The names of `option:` this Parlo has.
const OPTIONS: [&str; 18] = [
    draft::option::HOST_INFO,
    draft::option::IF_ABSENT,
    draft::option::BLOBS,
    draft::option::SHARE,
    draft::option::MESSAGE,
    draft::option::LOCAL,
    draft::option::TEXT,
    draft::option::SHOWN_WHEN,
    draft::option::COPY,
    draft::option::ALIGN,
    draft::option::TOAST_CHAT,
    draft::option::MENTION,
    draft::option::LENGTH,
    draft::option::CALL_OWNER,
    draft::option::FOLDER,
    draft::option::CHAT,
    draft::option::HOOK_SENDER,
    draft::option::ONE_SWITCH,
];

/// Whether this Parlo has a component or an option; none for any other name.
fn has_part(name: &str) -> Option<bool> {
    match name.strip_prefix("component:") {
        Some(name) => Some(COMPONENTS.contains(&name)),
        None => name.starts_with("option:").then(|| OPTIONS.contains(&name)),
    }
}

/// What `host.has` answers a plugin whose manifest names all that this Parlo
/// knows: by it one is chosen that is not here yet.
pub(in crate::plugins) fn has(name: &str) -> bool {
    has_part(name)
        .or_else(|| manifest::has_point(name))
        .unwrap_or_else(|| is_function(name, None))
}

impl Api {
    pub fn new(shared: Weak<Shared>, live: Arc<Live>) -> Self {
        Self { shared, live }
    }

    fn asked(&self, call: &HostCall) -> Result<Asked, Error> {
        let shared = self.shared.upgrade();
        let of_a_send = call.from.as_ref();
        Ok(Asked {
            of_a_send: of_a_send.is_some_and(|from| is_of_a_send(&from.id)),
            shared: shared.ok_or_else(|| unavailable("Parlo is closing"))?,
            live: Arc::clone(&self.live),
            began: call.from.as_ref().and_then(|from| from.began),
            instance: call.instance,
        })
    }
}

impl HostApi for Api {
    fn has(&self, name: &str) -> bool {
        has_part(name)
            .or_else(|| self.live.manifest.has(name))
            .unwrap_or(false)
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
        let asked = self.asked(&call);
        Box::pin(async move {
            let asked = asked?;
            let _open = OpenCall::new(&asked.shared);
            let request = &*call.request;
            match call.function {
                Function::UiSet => asked.set(request).await,
                Function::StoreGet => asked.get(request).await,
                Function::StoreList => asked.list(request).await,
                Function::StoreBatch => asked.batch(request).await,
                Function::StoreSetting => asked.setting(request).await,
                Function::EnsureLocal => asked.ensure_local(request).await,
                Function::Transcribe => asked.transcribe(request).await,
                Function::HostInfo => asked.info(),
                Function::HostSleep => asked.sleep(request).await,
                Function::StoreSetSetting => asked.set_setting(request).await,
                Function::LlmChat => asked.chat(request).await,
                Function::LlmRequest => asked.request(request).await,
                Function::UiToast => asked.toast(request).await,
                Function::UiOpen => asked.open(request).await,
                Function::UiClose => asked.close(request).await,
                Function::UiRefresh => asked.refresh(request).await,
                Function::MessagesRead => asked.read(request).await,
                Function::ChatsGet => asked.chat_of(request).await,
                Function::OutboxStatus => {
                    #[derive(serde::Deserialize)]
                    struct Whose {
                        #[serde(default)]
                        account: Option<String>,
                    }
                    if let Whose { account: Some(_) } = parse(request)? {
                        return asked.sent(request).await;
                    }
                    let TicketStatus { ticket } = parse(request)?;
                    asked.outbox(ticket, OutboxCall::Status).await
                }
                Function::OutboxSend => asked.send(request).await,
                Function::OutboxWithdraw => asked.withdraw(request).await,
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
                Function::ChatsAccounts => answer(&asked.shared.accounts_of(&asked.live)?),
                Function::ComposerCompareAndSet => asked.compose(request).await,
                Function::UiCopy => asked.copy_text(request),
                Function::HttpFetch => asked.fetch(request).await,
                Function::ProcessRun => asked.run(request).await,
                Function::ProcessFile => asked.give_file(request).await,
                Function::ScheduleSet => asked.set_schedule(request).await,
                Function::LegacyRead => asked.read_legacy(request).await,
                Function::LegacyFinish => asked.finish_legacy(request).await,
                Function::FilesList => asked.list_files(request).await,
                Function::FilesOpen => asked.open_file(request).await,
                Function::FilesWriteAtomic => asked.write_file(request).await,
                Function::FilesSaveAs => asked.save_file(request).await,
                Function::FilesOpenExternal => asked.open_outside(request).await,
                Function::CallsPause => asked.pause_call(request),
                Function::ChatsList => asked.list_chats(request).await,
                Function::ChatsContact => asked.contact(request).await,
                Function::ChatsLookupPhone => asked.lookup_phone(request).await,
                Function::MessagesQuery => asked.query(request).await,
                Function::ManageMarkRead => asked.mark_read(request).await,
                // They answer in `give` and `take`.
                Function::MediaOpen
                | Function::MediaCreate
                | Function::FilesCreate
                | Function::ServeInput
                | Function::ServeRespond
                | Function::CallsAudio => Err(unavailable("this function has another shape")),
            }
        })
    }

    fn give(&self, call: HostCall) -> BoxFuture<Result<Given, Error>> {
        let asked = self.asked(&call);
        Box::pin(async move {
            let asked = asked?;
            let _open = OpenCall::new(&asked.shared);
            match call.function {
                Function::MediaOpen => asked.open_blob(&call.request).await,
                Function::CallsAudio => asked.listen(&call.request),
                Function::ServeInput => asked.input(&call.request),
                _ => Err(unavailable("this function gives no bytes")),
            }
        })
    }

    fn take(&self, call: HostCall, bytes: Flow) -> BoxFuture<Result<String, Error>> {
        let asked = self.asked(&call);
        Box::pin(async move {
            let asked = asked?;
            let _open = OpenCall::new(&asked.shared);
            match call.function {
                Function::MediaCreate => asked.create_blob(&call.request, bytes).await,
                Function::FilesCreate => asked.create_file(&call.request, bytes).await,
                Function::ServeRespond => asked.respond(&call.request, bytes).await,
                _ => Err(unavailable("this function takes no bytes")),
            }
        })
    }

    fn now_ms(&self) -> i64 {
        match self.shared.upgrade() {
            Some(shared) => shared.now_ms(),
            None => jiff::Timestamp::now().as_millisecond(),
        }
    }

    fn instance_ended(&self, instance: u64) {
        self.live.blobs.ended(instance);
    }
}

/// The request of `ui.set`, whose tree is read for its anchor.
#[derive(serde::Deserialize)]
struct SetRequest {
    anchor: String,
    key: UiKey,
    #[serde(default)]
    tree: Option<Value>,
    keep: Keep,
    #[serde(default)]
    at: Option<i64>,
}

struct Asked {
    shared: Arc<Shared>,
    live: Arc<Live>,
    began: Option<i64>,
    instance: u64,
    /// It comes of a text the user sent.
    of_a_send: bool,
}

impl Asked {
    async fn ensure_local(&self, request: &str) -> Result<String, Error> {
        let EnsureLocal { message, manual } = self.named(request).await?;
        let (message, path, about) = self.local(message, manual).await?;
        let blob = Blob::Message(message);
        let blob = self.live.blobs.give(self.instance, blob);
        let extension = path.extension().and_then(|end| end.to_str());
        answer(&Local {
            blob,
            size: std::fs::metadata(&path).ok().map(|file| file.len()),
            extension: extension.map(str::to_ascii_lowercase),
            mime: about.mime,
        })
    }

    /// The message as it is called now, and its file.
    async fn local(
        &self,
        message: MessageRef,
        manual: bool,
    ) -> Result<(MessageRef, PathBuf, About), Error> {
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
        // Kept until the end: a file a record let go of stays as long.
        let blob = self.blob(&asked.blob)?;
        let provider = self.shared.provider_of(&self.live, &asked.provider)?;
        // From here on, deleting the message ends this. What happened before
        // is asked of the worker again: the message may be gone, or its chat
        // locked or left out.
        let (gone, path) = match &blob {
            Blob::Message(message) => {
                let gone = self.shared.upload_of(message)?;
                let (_, path, _) = self.local(message.clone(), false).await?;
                (Some(gone), path)
            }
            Blob::Kept(kept) => (None, kept.path()),
            other => (None, self.path_of_blob(other).await?),
        };
        let gone = async {
            match gone {
                Some(gone) => drop(gone.await),
                None => std::future::pending().await,
            }
        };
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
            () = gone => return Err(Error::new(code::GONE, "the message was removed")),
        };
        answer(&transcript)
    }

    fn info(&self) -> Result<String, Error> {
        // What the user agreed to, not what the manifest says by now.
        let grant = self.live.grant();
        let env = grant.consent.env.iter();
        answer(&Info {
            locale: self.shared.locale().to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            os: std::env::consts::OS.to_owned(),
            time_zone: jiff::tz::TimeZone::system()
                .iana_name()
                .unwrap_or("UTC")
                .to_owned(),
            env: env
                .filter_map(|name| {
                    Some((
                        name.clone(),
                        self.shared.variable(name)?.into_string().ok()?,
                    ))
                })
                .collect(),
        })
    }

    fn blob(&self, id: &str) -> Result<Blob, Error> {
        self.live
            .blobs
            .get(self.instance, id)
            .ok_or_else(|| Error::new(code::GONE, "this instance was given no such blob"))
    }

    async fn set_schedule(&self, request: &str) -> Result<String, Error> {
        let schedule: Schedule = parse(request)?;
        self.allow_account(schedule.account.as_deref())?;
        let plugin = self.live.id.clone();
        match schedule.account.clone() {
            Some(account) => {
                self.worker(&account, |reply| Op::Schedule {
                    plugin,
                    schedule,
                    reply,
                })
                .await?;
            }
            None => {
                self.shared
                    .files()
                    .ask(move |files| files.set_schedule(&plugin, &schedule.key, schedule.at))
                    .await??;
            }
        }
        empty()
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
        } = self.named(request).await?;
        let setting = self.declared(&key)?;
        if setting.kind == SettingType::Provider {
            return Err(Error::new(
                code::CAPABILITY_DENIED,
                "only the user picks a provider",
            ));
        }
        if is_the_users(setting) {
            return Err(Error::new(
                code::CAPABILITY_DENIED,
                "only the user fills this setting",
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
        // The words about other people's voices are the window's to show first.
        if self.live.manifest.hears_with() == Some(&key) && value == true {
            return Err(Error::new(
                code::CAPABILITY_DENIED,
                "only the user has it listen to calls, on the Plugins page",
            ));
        }
        if consent::decides(&self.live.manifest, &key) {
            self.shared
                .answers_the_user(&self.live.id, cause.as_deref(), chat.as_ref())?;
        }
        self.shared
            .has_setting(&self.live, setting, chat.as_ref(), true)?;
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

    async fn toast(&self, request: &str) -> Result<String, Error> {
        let Toast { text, tone, chat } = self.named(request).await?;
        if let Some(chat) = &chat {
            self.shared.allow_chat(&self.live, Thing::Own, chat)?;
        }
        if !self.shared.may_toast(&self.live.id) {
            let error = Error::new(code::RATE_LIMITED, "too many notices");
            return Err(error.retryable());
        }
        self.shared.tell(News::Says {
            plugin: self.live.id.clone(),
            text,
            tone,
            chat,
        });
        empty()
    }

    /// Reads a tree that is only kept in memory, with the files it shows.
    fn of_session(&self, anchor: Anchor, json: &str) -> Result<Drawing, Error> {
        tree::parse_session(anchor, json, &|id| self.live.blobs.path(self.instance, id))
    }

    async fn open(&self, request: &str) -> Result<String, Error> {
        let Open {
            anchor,
            key,
            title,
            tree,
            cause,
        } = self.named(request).await?;
        self.at_dialog(&anchor, &key)?;
        let json = serde_json::to_string(&tree)
            .map_err(|_| Error::new(code::INVALID_PARAMS, "the tree could not be read"))?;
        let Drawing::Band(tree) = self.of_session(Anchor::Dialog, &json)? else {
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

    async fn close(&self, request: &str) -> Result<String, Error> {
        let Close { anchor, key } = self.named(request).await?;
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
            UiKey::Message(_) | UiKey::Ticket(_) | UiKey::Item(_) | UiKey::Call(_) => Err(
                Error::new(code::INVALID_PARAMS, "a dialog is a chat's, or nobody's"),
            ),
        }
    }

    async fn refresh(&self, request: &str) -> Result<String, Error> {
        let Refresh { anchor, chat } = self.named(request).await?;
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
        let ReadMessages {
            messages: asked,
            copy,
        } = self.named(request).await?;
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
            let read = match read {
                Ok((mut read, row)) => {
                    if copy {
                        read.copy = Some(self.copied(&account, row).await);
                    }
                    Ok(read)
                }
                Err(error) => Err(error),
            };
            messages.push(read.map_or_else(Found::Error, Found::Message));
        }
        answer(&Messages { messages })
    }

    /// The line Ctrl+C copies, with the names the window has. While it does
    /// not answer, those of the chats.
    async fn copied(&self, account: &str, row: Box<crate::model::Message>) -> Copied {
        const PATIENCE: Duration = Duration::from_secs(5);
        let (reply, answer) = oneshot::channel();
        let link = self.shared.link(account);
        self.shared.tell(News::CopyLine {
            account: account.to_owned(),
            message: row.clone(),
            reply,
        });
        if let Ok(Ok(copied)) = tokio::time::timeout(PATIENCE, answer).await {
            return copied;
        }
        let name = |id: &str| link.as_ref().map(|link| link.name(id)).unwrap_or_default();
        copy_of(
            &row,
            &|id, hint| match (name(id), hint) {
                (name, Some(hint)) if name.is_empty() => hint.to_owned(),
                (name, _) => name,
            },
            &name,
        )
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
        let request: SetRequest = self.named(request).await?;
        let anchor = Anchor::from_literal(&request.anchor)
            .ok_or_else(|| Error::new(code::INVALID_PARAMS, "there is no such anchor"))?;
        if !anchor.takes(&request.key) {
            return Err(Error::new(
                code::INVALID_PARAMS,
                "this anchor has no trees for such a key",
            ));
        }
        let sets = request.tree.as_ref().is_some_and(|tree| !tree.is_null());
        let is_row = anchor == Anchor::TimelineBand;
        if (is_row && sets && request.at.is_none()) || (!is_row && request.at.is_some()) {
            return Err(Error::new(
                code::INVALID_PARAMS,
                "a timeline-band has `at`, and nothing else has it",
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
                let drawing = match kept_as(request.keep, &request.key) {
                    Keep::Session => self.of_session(anchor, &json)?,
                    Keep::Stored => tree::parse(anchor, &json)?,
                };
                Some((
                    json,
                    drawing.at(request.at.unwrap_or_default(), self.of_a_send),
                ))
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
                return empty();
            }
            UiKey::Message(message) => message.account.clone(),
            UiKey::Chat(chat) => chat.account.clone(),
            UiKey::Ticket(ticket) => ticket.account.clone(),
            UiKey::Item(item) => item.account.clone(),
            UiKey::Call(call) => call.account.clone(),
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
        empty()
    }

    async fn batch(&self, request: &str) -> Result<String, Error> {
        let Batch { ops } = self.named(request).await?;
        self.may_share(&ops)?;
        let done = match store::target(&ops)?.map(str::to_owned) {
            Some(account) => {
                let folder = self.ready(&account)?.folder.clone();
                let staged = self.stage(folder, &ops).await?;
                let plugin = self.live.id.clone();
                let began = self.began;
                self.worker(&account, |reply| Op::Batch {
                    plugin,
                    ops,
                    began,
                    staged,
                    reply,
                })
                .await?
            }
            None => {
                self.shared.allow(&self.live, Thing::Own, Place::App)?;
                let staged = self.stage(self.shared.app_folder(), &ops).await?;
                let plugin = self.live.id.clone();
                self.shared
                    .files()
                    .ask(move |files| files.batch(&plugin, &ops, staged))
                    .await?
            }
        };
        done.map_err(|refused| refused.told(|file| self.give(file)))?;
        empty()
    }

    /// The id for a file this instance read.
    fn give(&self, file: Kept) -> String {
        self.live.blobs.give(self.instance, Blob::Kept(file))
    }

    /// A record is shared only under the types the user agreed to.
    fn may_share(&self, ops: &[RecordOp]) -> Result<(), Error> {
        let grant = self.live.grant();
        for op in ops {
            if let RecordOp::Put(record) = op
                && let Some(share) = &record.share
                && !grant.consent.provides.contains(share)
            {
                return Err(not_declared("provides"));
            }
        }
        Ok(())
    }

    /// Has the files that a batch names in the folder it writes to, which can
    /// mean to copy them: not on a thread that others wait for.
    async fn stage(&self, folder: Folder, ops: &[RecordOp]) -> Result<Staged, Error> {
        let mut ids = BTreeSet::new();
        for op in ops {
            if let RecordOp::Put(record) = op {
                ids.extend(record.blobs.values().cloned());
            }
        }
        if ids.is_empty() {
            return Ok(folder.nothing());
        }
        let mut blobs = Vec::with_capacity(ids.len());
        for id in ids {
            let (source, about) = match self.blob(&id)? {
                Blob::Message(message) => {
                    let (_, path, about) = self.local(message, false).await?;
                    // It may be in the folder the user has downloads go to.
                    (Source::Users(path), about)
                }
                Blob::Kept(kept) => {
                    let about = kept.about().clone();
                    (Source::Kept(kept), about)
                }
                Blob::File { path, about } => (Source::Ours(path), about),
                Blob::Made { made, about } => (Source::Ours(made.path().to_owned()), about),
                blob @ Blob::Users { .. } => {
                    let path = self.path_of_blob(&blob).await?;
                    let Blob::Users { about, .. } = blob else {
                        continue;
                    };
                    (Source::Users(path), about)
                }
            };
            blobs.push((id, source, about));
        }
        tokio::task::spawn_blocking(move || folder.stage(blobs))
            .await
            .map_err(|_| Error::new(code::FAILED, "a file could not be kept"))?
            .map_err(Error::from)
    }

    async fn get(&self, request: &str) -> Result<String, Error> {
        let at: RecordRef = self.named(request).await?;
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
            Owner::Call(call) => {
                self.shared.allow_of_call(&self.live, Thing::Own, call)?;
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
        let query: Query = self.named(request).await?;
        if let Some(shared) = &query.shared {
            let kind = manifest::shared::kind(shared)
                .filter(|kind| self.live.grant().consent.consumes.contains(kind.name))
                .ok_or_else(|| not_declared("consumes"))?;
            return self.list_shared(kind, query).await;
        }
        let named = query.account.clone().or_else(|| match &query.owner {
            Some(Owner::Message(message)) => Some(message.account.clone()),
            Some(Owner::Chat(chat)) => Some(chat.account.clone()),
            Some(Owner::Ticket(ticket)) => Some(ticket.account.clone()),
            Some(Owner::Call(call)) => Some(call.account.clone()),
            _ => None,
        });
        let accounts = match named {
            Some(account) => {
                self.allow_account(Some(&account))?;
                vec![account]
            }
            // Those of its scope whose chats are known, in one order.
            None => self.accounts(),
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
        answer(&page.told(|file| self.give(file)))
    }

    /// Those the plugin is on for, of the ones that are open.
    fn accounts(&self) -> Vec<String> {
        let mut accounts = self.shared.ready_accounts();
        accounts.retain(|account| self.allow_account(Some(account)).is_ok());
        accounts
    }

    async fn list_shared(&self, kind: &'static Kind, query: Query) -> Result<String, Error> {
        let account = store::account_of(query.account.as_deref(), query.owner.as_ref())?;
        if account.is_some() {
            self.allow_account(account)?;
        }
        let accounts = self.accounts();
        let (shared, live) = (Arc::clone(&self.shared), Arc::clone(&self.live));
        let of = accounts.clone();
        let page = self
            .kept(&of, move |files| {
                files.list_shared(&live, &accounts, kind, &query, &|account, chat| {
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

    async fn setting(&self, request: &str) -> Result<String, Error> {
        let SettingRef { key, chat } = self.named(request).await?;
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
        // An address is in the keyring, and not among these.
        if setting.kind != SettingType::Secret {
            self.shared
                .has_setting(&self.live, setting, chat.as_ref(), false)?;
        }
        if waits(setting) {
            let (shared, live, setting) = (
                Arc::clone(&self.shared),
                Arc::clone(&self.live),
                setting.clone(),
            );
            let value =
                tokio::task::spawn_blocking(move || shared.value_for(&live, &setting, None)).await;
            return answer(&value.map_err(|_| unavailable("the setting could not be read"))?);
        }
        answer(&self.shared.value_for(&self.live, setting, chat.as_ref()))
    }

    fn allow_account(&self, account: Option<&str>) -> Result<(), Error> {
        let Some(account) = account else {
            return self.shared.allow(&self.live, Thing::Own, Place::App);
        };
        self.ready(account)?;
        self.shared
            .allow(&self.live, Thing::Own, Place::Account(account))
    }

    /// The account's worker, once its locks are known. One that does not exist
    /// is answered as one out of the scope.
    fn ready(&self, account: &str) -> Result<Arc<Link>, Error> {
        let link = self.shared.link(account);
        if let Some(link) = link.as_ref().filter(|link| link.is_ready()) {
            return Ok(Arc::clone(link));
        }
        if link.is_none() && !self.shared.has_account(account) {
            return Err(out_of_scope());
        }
        // A plugin that starts with Parlo, or is the first one that is on, may
        // ask before that: it can retry.
        self.shared
            .allow(&self.live, Thing::Own, Place::Account(account))?;
        Err(unavailable("the account is not open yet"))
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

fn not_declared(block: &str) -> Error {
    Error::new(
        code::CAPABILITY_DENIED,
        format!("the manifest's `[[{block}]]` does not name this type of record"),
    )
}

fn answer(value: &impl Serialize) -> Result<String, Error> {
    serde_json::to_string(value)
        .map_err(|_| Error::new(code::FAILED, "the answer could not be written"))
}

fn empty() -> Result<String, Error> {
    Ok("{}".to_owned())
}
