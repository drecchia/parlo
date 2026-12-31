//! Writes a plugin for Parlo.
//!
//! ```ignore
//! struct Hello;
//! parlo_plugin::export!(Hello);
//!
//! impl Plugin for Hello {
//!     async fn ui_action(_: Delivery, action: UiAction) -> Result<(), Error> {
//!         // Call the host: `store`, `media`, `llm`, `ui`, `outbox`.
//!         Ok(())
//!     }
//! }
//! ```
//!
//! Build it with `cargo build --release --target wasm32-wasip2`, as a
//! `cdylib`. The standard library works, but there are no files, network,
//! arguments or environment. A panic ends the instance and all its work; what
//! it printed goes to the plugin's log.
//!
//! Deliveries run at once, in one thread: another one may run at each
//! `.await`. Do not hold a `RefCell` borrow across one. The instance may end
//! at any moment, so what must not be lost belongs in the store.

use std::future::{Future, ready};

pub use parlo_plugin_types as types;
use serde::Serialize;
use serde::de::DeserializeOwned;
use types::{Call, Error, Event, Findings, Hook, Needed, Ready, Stage, UiAction, Verdict, code};
#[cfg(feature = "phase-5")]
use types::{ForwardConfirmed, Interception, ScheduleDue};

/// Made from `plugins/sdk/wit/plugin.wit`. Plugins use the typed calls instead.
#[doc(hidden)]
pub mod bindings {
    wit_bindgen::generate!({
        path: "../wit",
        world: "plugin",
        generate_all,
        pub_export_macro: true,
        default_bindings_module: "parlo_plugin::bindings",
    });
}

/// Makes a type that implements [`Plugin`] the plugin of this component.
#[macro_export]
macro_rules! export {
    ($plugin:ident) => {
        $crate::bindings::export!($plugin with_types_in $crate::bindings);
    };
}

/// What comes with every delivery. The same `id` comes again, with a higher
/// `attempt`, when an earlier try did not finish.
#[derive(Clone, Debug)]
pub struct Delivery {
    pub id: String,
    pub account: Option<String>,
    pub attempt: u32,
}

/// One handler per kind of delivery; write the ones the manifest asks for.
/// Work that takes long goes into a [`spawn`]ed task.
pub trait Plugin: 'static {
    /// Before anything else, after enabling, an update, or a restart. The
    /// moment to publish menus.
    fn ready(_delivery: Delivery, _ready: Ready) -> impl Future<Output = Result<(), Error>> {
        ready(Ok(()))
    }

    fn event(_delivery: Delivery, _event: Event) -> impl Future<Output = Result<(), Error>> {
        ready(Ok(()))
    }

    /// The user used a control of a band or a menu.
    fn ui_action(
        _delivery: Delivery,
        _action: UiAction,
    ) -> impl Future<Output = Result<(), Error>> {
        ready(Ok(()))
    }

    /// A tree is missing on screen, at an anchor the manifest calls
    /// `on-demand`. Answer with [`ui::set`], also when there is nothing to
    /// draw, or it is asked for again.
    fn ui_needed(_delivery: Delivery, _needed: Needed) -> impl Future<Output = Result<(), Error>> {
        ready(Ok(()))
    }

    /// What the user sends, before the guards see it. An error lets the
    /// manifest's `on-error` decide; a [`types::Label`] in the `reason` of its
    /// `detail` tells the user why.
    fn transform(_delivery: Delivery, _hook: Hook) -> impl Future<Output = Result<Verdict, Error>> {
        ready(Err(no_hook()))
    }

    /// The text that is about to leave. It cannot be changed here.
    fn guard(_delivery: Delivery, _hook: Hook) -> impl Future<Output = Result<Findings, Error>> {
        ready(Err(no_hook()))
    }

    /// A text the user sends, before anything else sees it: the plugin may take
    /// it for itself. Store what must not be lost before answering `Stop`.
    #[cfg(feature = "phase-5")]
    fn intercept(
        _delivery: Delivery,
        _hook: Hook,
    ) -> impl Future<Output = Result<Interception, Error>> {
        ready(Err(no_hook()))
    }

    /// The user confirmed these messages for a row of the plugin. Store what is
    /// needed, answer, and work afterwards: the dialog waits. An error keeps it
    /// open, with the [`types::Label`] in the `reason` of its `detail`.
    #[cfg(feature = "phase-5")]
    fn forward_confirmed(
        _delivery: Delivery,
        _forward: ForwardConfirmed,
    ) -> impl Future<Output = Result<(), Error>> {
        ready(Err(Error::new(
            code::UNAVAILABLE,
            "this plugin takes no forwards",
        )))
    }

    /// A moment set with [`schedule::set`] came, maybe late.
    #[cfg(feature = "phase-5")]
    fn schedule_due(
        _delivery: Delivery,
        _due: ScheduleDue,
    ) -> impl Future<Output = Result<(), Error>> {
        ready(Ok(()))
    }
}

/// Never a silent pass: the text would leave as if it had been checked.
fn no_hook() -> Error {
    Error::new(code::UNAVAILABLE, "this plugin has no such hook")
}

impl<P: Plugin> bindings::Guest for P {
    async fn dispatch(kind: String, call: String) -> Result<String, String> {
        let answer = deliver::<P>(&kind, &call).await;
        answer.map_err(|error| json(&error))
    }
}

async fn deliver<P: Plugin>(kind: &str, call: &str) -> Result<String, Error> {
    let Call {
        id,
        account,
        attempt,
        payload,
    } = serde_json::from_str(call).map_err(unreadable)?;
    let delivery = Delivery {
        id,
        account,
        attempt,
    };
    match kind {
        "ready" => P::ready(delivery, read(payload)?).await.map(nothing),
        "event" => P::event(delivery, read(payload)?).await.map(nothing),
        "ui.action" => P::ui_action(delivery, read(payload)?).await.map(nothing),
        "ui.needed" => P::ui_needed(delivery, read(payload)?).await.map(nothing),
        "hook" => {
            let hook: Hook = read(payload)?;
            match hook.stage {
                Stage::Transform => P::transform(delivery, hook)
                    .await
                    .map(|answer| json(&answer)),
                Stage::Guard => P::guard(delivery, hook).await.map(|answer| json(&answer)),
                #[cfg(feature = "phase-5")]
                Stage::Intercept => P::intercept(delivery, hook)
                    .await
                    .map(|answer| json(&answer)),
            }
        }
        #[cfg(feature = "phase-5")]
        "forward.confirmed" => P::forward_confirmed(delivery, read(payload)?)
            .await
            .map(nothing),
        #[cfg(feature = "phase-5")]
        "schedule.due" => P::schedule_due(delivery, read(payload)?).await.map(nothing),
        _ => Err(Error::new(
            code::UNAVAILABLE,
            format!("this plugin does not know the kind {kind:?}"),
        )),
    }
}

fn read<T: DeserializeOwned>(payload: serde_json::Value) -> Result<T, Error> {
    serde_json::from_value(payload).map_err(unreadable)
}

fn nothing((): ()) -> String {
    "null".to_owned()
}

/// The parser's message may quote what it read, so it stays out.
fn unreadable(error: serde_json::Error) -> Error {
    Error::new(
        code::INVALID_PARAMS,
        format!("the delivery could not be read, column {}", error.column()),
    )
}

/// Goes on with `task` after the handler that started it returns. It ends
/// with the instance.
pub fn spawn(task: impl Future<Output = ()> + 'static) {
    wit_bindgen::spawn_local(task);
}

/// Whether this Parlo offers a name: `"<interface>.<function>"`,
/// `"event:<name>"`, `"anchor:<literal>"`, `"component:<Name>"`,
/// `"hook:<stage>"` or `"option:<where>.<field>"`. The names that are drafts are in [`types::draft`]. Ask
/// before using one that an older Parlo may lack: calling a function it does not
/// offer ends the instance.
pub fn has(name: &str) -> bool {
    bindings::parlo::plugin::host::has(name)
}

#[derive(Clone, Copy, Debug)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

/// Writes a line to the plugin's own log. Never message text, a phone number
/// or a key.
pub fn log(level: Level, text: &str) {
    let level = match level {
        Level::Error => "error",
        Level::Warn => "warn",
        Level::Info => "info",
        Level::Debug => "debug",
    };
    bindings::parlo::plugin::host::log(level, text);
}

/// About this Parlo: the language of its window, such as `pt-BR`.
pub async fn info() -> Result<types::Info, Error> {
    answer(bindings::parlo::draft_host::host::info("{}".to_owned()).await)
}

/// Waits. It ends early, with `cancelled`, when nobody waits for the delivery
/// any more.
pub async fn sleep(time: std::time::Duration) -> Result<(), Error> {
    let ms = u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
    let request = json(&types::Sleep { ms });
    done(bindings::parlo::draft_host::host::sleep(request).await)
}

/// What the user sends while plugins look at it. `cause` in a request is the
/// `id` of the [`Delivery`] of the action it answers.
pub mod outbox {
    use super::bindings::parlo::draft_outbox::outbox;
    use super::types::{Error, Resolve, Restore, Ticket, TicketStatus};
    #[cfg(feature = "phase-5")]
    use super::types::{SendRequest, SendStatus, SendTicket, Withdrawn};

    /// `gone` when it left, was deleted, or never was this plugin's.
    pub async fn status(ticket: &str) -> Result<Ticket, Error> {
        let request = TicketStatus {
            ticket: ticket.to_owned(),
        };
        super::answer(outbox::status(super::json(&request)).await)
    }

    /// Lets a send go on that this plugin's `transform` holds.
    pub async fn resolve(request: &Resolve) -> Result<(), Error> {
        super::done(outbox::resolve(super::json(request)).await)
    }

    /// Ends a send and puts a text in the message box. On an error nothing
    /// changed.
    pub async fn restore(request: &Restore) -> Result<(), Error> {
        super::done(outbox::restore(super::json(request)).await)
    }

    /// Sends in the plugin's own name. An error means that nothing will leave.
    /// Ask again with the same token when the answer was lost.
    #[cfg(feature = "phase-5")]
    pub async fn send(request: &SendRequest) -> Result<SendTicket, Error> {
        super::answer(outbox::send(super::json(request)).await)
    }

    /// How a send of the plugin's own stands. `gone` 7 days after it ended.
    #[cfg(feature = "phase-5")]
    pub async fn sent(request: &SendStatus) -> Result<SendTicket, Error> {
        super::answer(outbox::status(super::json(request)).await)
    }

    /// Takes back a send that is not on its way yet.
    #[cfg(feature = "phase-5")]
    pub async fn withdraw(request: &SendStatus) -> Result<Withdrawn, Error> {
        super::answer(outbox::withdraw(super::json(request)).await)
    }
}

/// What a feature that was part of Parlo kept, for the official plugin that
/// takes its place. No other plugin may call it.
pub mod legacy {
    use super::bindings::parlo::draft_legacy::legacy;
    use super::types::{Error, FinishLegacy, LegacyRows, ReadLegacy};

    /// The same request again with the answer's `cursor` brings what follows.
    pub async fn read(request: &ReadLegacy) -> Result<LegacyRows, Error> {
        super::answer(legacy::read(super::json(request)).await)
    }

    /// Every item is filed, so Parlo does not offer them again. `skipped` when
    /// some could not be read or kept: Parlo then keeps where they were.
    pub async fn finish(skipped: bool) -> Result<(), Error> {
        super::done(legacy::finish(super::json(&FinishLegacy { skipped })).await)
    }
}

pub mod messages {
    use super::types::{Error, Found, MessageRef, Messages, ReadMessages};

    /// At most 100. One answer for each, in the order asked.
    pub async fn read(messages: Vec<MessageRef>) -> Result<Vec<Found>, Error> {
        let request = super::json(&ReadMessages {
            messages,
            #[cfg(feature = "phase-5")]
            copy: false,
        });
        ask(request).await
    }

    /// The same, each with the parts of the line Ctrl+C copies.
    #[cfg(feature = "phase-5")]
    pub async fn read_to_copy(messages: Vec<MessageRef>) -> Result<Vec<Found>, Error> {
        ask(super::json(&ReadMessages {
            messages,
            copy: true,
        }))
        .await
    }

    async fn ask(request: String) -> Result<Vec<Found>, Error> {
        let answer = super::bindings::parlo::draft_messages::messages::read(request).await;
        super::answer(answer).map(|Messages { messages }| messages)
    }
}

pub mod chats {
    #[cfg(feature = "phase-5")]
    use super::types::{Account, Accounts};
    use super::types::{Chat, ChatRef, Error, GetChat};

    pub async fn get(chat: &ChatRef) -> Result<Chat, Error> {
        let request = super::json(&GetChat { chat: chat.clone() });
        super::answer(super::bindings::parlo::draft_chats::chats::get(request).await)
    }

    /// Those the plugin is on for, in the accounts' order.
    #[cfg(feature = "phase-5")]
    pub async fn accounts() -> Result<Vec<Account>, Error> {
        let answer = super::bindings::parlo::draft_chats::chats::accounts("{}".to_owned()).await;
        super::answer(answer).map(|Accounts { accounts }| accounts)
    }
}

pub mod media {
    use super::types::{EnsureLocal, Error, Local};

    /// Downloads the message's media if it is not here.
    pub async fn ensure_local(request: &EnsureLocal) -> Result<Local, Error> {
        let request = super::json(request);
        super::answer(super::bindings::parlo::plugin::media::ensure_local(request).await)
    }
}

pub mod store {
    use super::types::{Batch, Error, Op, Page, Query, RecordRef, SetSetting, SettingRef};
    #[cfg(feature = "phase-5")]
    use super::types::{Record, SharedPage};
    use super::{DeserializeOwned, bindings::parlo::plugin::store};

    pub async fn get<T: DeserializeOwned>(at: &RecordRef) -> Result<Option<T>, Error> {
        super::answer(store::get(super::json(at)).await)
    }

    /// One page, ordered by key. Ask again with its `after` while it has one.
    pub async fn list(query: &Query) -> Result<Page, Error> {
        super::answer(store::list(super::json(query)).await)
    }

    /// The whole record, with the ids its files have for this instance.
    #[cfg(feature = "phase-5")]
    pub async fn record(at: &RecordRef) -> Result<Option<Record>, Error> {
        // A key comes before every longer one that begins with it.
        let page = list(&Query {
            account: at.account.clone(),
            owner: Some(at.owner.clone()),
            prefix: at.key.clone(),
            limit: Some(1),
            ..Query::default()
        })
        .await?;
        let first = page.records.into_iter().next();
        Ok(first.filter(|record| record.at.key == at.key))
    }

    /// What other plugins share under the `shared` type of the query.
    #[cfg(feature = "phase-5")]
    pub async fn shared(query: &Query) -> Result<SharedPage, Error> {
        if query.shared.is_none() {
            return Err(Error::new(
                super::code::INVALID_PARAMS,
                "the query names no type",
            ));
        }
        super::answer(store::list(super::json(query)).await)
    }

    /// Writes all of them, or none. They belong to one account, or to the app.
    pub async fn batch(ops: Vec<Op>) -> Result<(), Error> {
        super::done(store::batch(super::json(&Batch { ops })).await)
    }

    /// The value in force of a setting the manifest declares.
    pub async fn setting<T: DeserializeOwned>(setting: &SettingRef) -> Result<Option<T>, Error> {
        super::answer(store::setting(super::json(setting)).await)
    }

    /// Changes one of the plugin's own settings, but for a provider.
    pub async fn set_setting(request: &SetSetting) -> Result<(), Error> {
        let request = super::json(request);
        super::done(super::bindings::parlo::draft_store::store::set_setting(request).await)
    }
}

pub mod llm {
    use super::bindings::parlo::draft_llm::llm;
    use super::types::{ChatRequest, Completion, Error, Post, Posted, Transcribe, Transcript};

    /// Sends the audio to the provider the user picked.
    pub async fn transcribe(request: &Transcribe) -> Result<Transcript, Error> {
        let request = super::json(request);
        super::answer(super::bindings::parlo::plugin::llm::transcribe(request).await)
    }

    /// Asks a chat model of the provider the user picked.
    pub async fn chat(request: &ChatRequest) -> Result<Completion, Error> {
        super::answer(llm::chat(super::json(request)).await)
    }

    /// Posts JSON to a path of the provider's origin that the manifest names.
    pub async fn request(request: &Post) -> Result<Posted, Error> {
        super::answer(llm::request(super::json(request)).await)
    }
}

pub mod ui {
    use super::bindings::parlo::draft_ui::ui;
    use super::types::{Close, Error, Open, Refresh, SetTree, Toast};

    /// Shows a tree, or with none takes it away.
    pub async fn set(request: &SetTree) -> Result<(), Error> {
        let request = super::json(request);
        super::done(super::bindings::parlo::plugin::ui::set(request).await)
    }

    pub async fn toast(request: &Toast) -> Result<(), Error> {
        super::done(ui::toast(super::json(request)).await)
    }

    /// Opens a dialog in answer to the user, or changes the one that is open.
    pub async fn open(request: &Open) -> Result<(), Error> {
        super::done(ui::open(super::json(request)).await)
    }

    pub async fn close(request: &Close) -> Result<(), Error> {
        super::done(ui::close(super::json(request)).await)
    }

    /// Has what is on screen there asked for again.
    pub async fn refresh(request: &Refresh) -> Result<(), Error> {
        super::done(ui::refresh(super::json(request)).await)
    }

    /// Writes to the clipboard, in answer to the user.
    #[cfg(feature = "phase-5")]
    pub async fn copy(request: &super::types::CopyText) -> Result<(), Error> {
        super::done(ui::copy(super::json(request)).await)
    }
}

#[cfg(feature = "phase-5")]
pub mod schedule {
    use super::bindings::parlo::draft_schedule::schedule;
    use super::types::{Error, Schedule};

    /// Has [`Plugin::schedule_due`](super::Plugin::schedule_due) called at a
    /// moment, once. The same key again moves it.
    pub async fn set(request: &Schedule) -> Result<(), Error> {
        super::done(schedule::set(super::json(request)).await)
    }
}

#[cfg(feature = "phase-5")]
pub mod composer {
    use super::bindings::parlo::draft_composer::composer;
    use super::types::{CompareAndSet, Error};

    /// Writes in the message box of a chat, or its draft. `busy` when it holds
    /// something else than expected.
    pub async fn compare_and_set(request: &CompareAndSet) -> Result<(), Error> {
        super::done(composer::compare_and_set(super::json(request)).await)
    }
}

#[cfg(feature = "phase-5")]
pub mod http {
    use super::bindings::parlo::draft_http::http;
    use super::types::{Error, Fetch, Fetched};

    /// Asks an address the user typed in Settings. Every status is an answer.
    pub async fn fetch(request: &Fetch) -> Result<Fetched, Error> {
        super::answer(http::fetch(super::json(request)).await)
    }
}

#[cfg(feature = "phase-5")]
pub mod process {
    use super::bindings::parlo::draft_process::process;
    use super::types::{Error, GiveFile, GivenFile, Ran, Run};

    /// Runs a command the manifest names. Every exit is an answer.
    pub async fn run(request: &Run) -> Result<Ran, Error> {
        super::answer(process::run(super::json(request)).await)
    }

    /// The path of a file, for a program that opens it later.
    pub async fn file(request: &GiveFile) -> Result<String, Error> {
        super::answer(process::file(super::json(request)).await).map(|GivenFile { path }| path)
    }
}

/// The shared types have text keys only, so this cannot fail.
fn json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("the shared types are JSON")
}

fn answer<T: DeserializeOwned>(answer: Result<String, String>) -> Result<T, Error> {
    let text = answer.map_err(refusal)?;
    serde_json::from_str(&text)
        .map_err(|_| Error::new(code::FAILED, "Parlo's answer was not understood"))
}

/// For a call that answers nothing worth reading.
fn done(answer: Result<String, String>) -> Result<(), Error> {
    answer.map(drop).map_err(refusal)
}

fn refusal(error: String) -> Error {
    serde_json::from_str(&error).unwrap_or_else(|_| Error::new(code::FAILED, error))
}
