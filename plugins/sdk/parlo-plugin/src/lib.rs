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
#[cfg(feature = "phase-6")]
use types::{CliEnd, CliRun, HttpRequest, HttpResponse};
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

    /// What the user or another plugin sends, before the guards see it. An error lets the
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

    /// Another program asks at a listener of the plugin. Its body is
    /// [`serve::input`]. It never comes twice; after an error the client gets
    /// 503. When the client leaves, the calls this waits in fail with
    /// `cancelled`, and a send of its `cause` that did not leave is taken back.
    #[cfg(feature = "phase-6")]
    fn http(
        _delivery: Delivery,
        _request: HttpRequest,
    ) -> impl Future<Output = Result<HttpResponse, Error>> {
        ready(Err(Error::new(
            code::UNAVAILABLE,
            "this plugin takes no requests",
        )))
    }

    /// A command of the plugin runs: [`serve::input`] is standard input,
    /// [`serve::respond`] standard output.
    #[cfg(feature = "phase-6")]
    fn cli(_delivery: Delivery, _run: CliRun) -> impl Future<Output = Result<CliEnd, Error>> {
        ready(Err(Error::new(
            code::UNAVAILABLE,
            "this plugin has no command",
        )))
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
        #[cfg(feature = "phase-6")]
        "http" => P::http(delivery, read(payload)?)
            .await
            .map(|answer| json(&answer)),
        #[cfg(feature = "phase-6")]
        "cli" => P::cli(delivery, read(payload)?)
            .await
            .map(|answer| json(&answer)),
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

    /// One page, newest first. Ask again with its `after` while it has one.
    #[cfg(feature = "phase-6")]
    pub async fn query(
        request: &super::types::QueryMessages,
    ) -> Result<super::types::MessagePage, Error> {
        let request = super::json(request);
        super::answer(super::bindings::parlo::draft_messages::messages::query(request).await)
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
    #[cfg(feature = "phase-6")]
    use super::types::{ChatPage, Contact, GetContact, ListChats, LookedUp, LookupPhone};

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

    /// One page, in the order of the chat list. Ask again with its `after`
    /// while it has one.
    #[cfg(feature = "phase-6")]
    pub async fn list(request: &ListChats) -> Result<ChatPage, Error> {
        let request = super::json(request);
        super::answer(super::bindings::parlo::draft_chats::chats::list(request).await)
    }

    #[cfg(feature = "phase-6")]
    pub async fn contact(request: &GetContact) -> Result<Contact, Error> {
        let request = super::json(request);
        super::answer(super::bindings::parlo::draft_chats::chats::contact(request).await)
    }

    /// The chat of a number or an id.
    #[cfg(feature = "phase-6")]
    pub async fn lookup_phone(request: &LookupPhone) -> Result<LookedUp, Error> {
        let request = super::json(request);
        super::answer(super::bindings::parlo::draft_chats::chats::lookup_phone(request).await)
    }
}

pub mod media {
    use super::types::{EnsureLocal, Error, Local};

    /// Downloads the message's media if it is not here.
    pub async fn ensure_local(request: &EnsureLocal) -> Result<Local, Error> {
        let request = super::json(request);
        super::answer(super::bindings::parlo::plugin::media::ensure_local(request).await)
    }

    /// Makes a blob of what comes, [`bytes`](super::bytes) or
    /// [`serve::input`](super::serve::input). It answers once the bytes ended.
    #[cfg(feature = "phase-6")]
    pub async fn create(
        request: &super::types::NewBlob,
        body: super::Bytes,
    ) -> Result<super::types::Created, Error> {
        let request = super::json(request);
        super::answer(super::bindings::parlo::draft_media::media::create(request, body).await)
    }

    /// The bytes of a blob, or a piece of them.
    #[cfg(feature = "phase-6")]
    pub async fn open(request: &super::types::OpenBlob) -> Result<super::Bytes, Error> {
        let request = super::json(request);
        let answer = super::bindings::parlo::draft_media::media::open(request).await;
        answer.map_err(super::refusal)
    }
}

/// Bytes that flow, one way. Dropping it tells the other end to stop.
#[cfg(feature = "phase-6")]
pub type Bytes = wit_bindgen::StreamReader<u8>;

/// The end that writes them. What the other end reads ends when this is
/// dropped.
#[cfg(feature = "phase-6")]
pub type BytesWriter = wit_bindgen::StreamWriter<u8>;

/// A stream to hand to a call, and where to write what it carries. The call
/// waits for the bytes, so write from a [`spawn`]ed task.
#[cfg(feature = "phase-6")]
pub fn stream() -> (BytesWriter, Bytes) {
    bindings::wit_stream::new()
}

/// A stream of bytes that are here already.
#[cfg(feature = "phase-6")]
pub fn bytes(bytes: Vec<u8>) -> Bytes {
    let (mut writer, body) = stream();
    // What nobody read any more comes back, and is of no use.
    spawn(async move { drop(writer.write_all(bytes).await) });
    body
}

/// The next piece of a stream, of `most` bytes or fewer; none at its end.
#[cfg(feature = "phase-6")]
pub async fn read_some(body: &mut Bytes, most: usize) -> Option<Vec<u8>> {
    loop {
        let (result, piece) = body.read(Vec::with_capacity(most.max(1))).await;
        if !piece.is_empty() {
            return Some(piece);
        }
        if !matches!(result, wit_bindgen::StreamResult::Complete(_)) {
            return None;
        }
    }
}

/// All of a stream, or `too-large` when it has more than `most` bytes.
#[cfg(feature = "phase-6")]
pub async fn read_all(mut body: Bytes, most: usize) -> Result<Vec<u8>, Error> {
    let mut all = Vec::new();
    while let Some(piece) = read_some(&mut body, 64 << 10).await {
        if all.len() + piece.len() > most {
            return Err(Error::new(code::TOO_LARGE, "there is more to read"));
        }
        all.extend(piece);
    }
    Ok(all)
}

/// The folders of a `folder@1` setting.
#[cfg(feature = "phase-6")]
pub mod files {
    use super::bindings::parlo::draft_files::files;
    use super::types::{
        CreateFile, Error, FileList, ListFiles, OpenFile, OpenOutside, OpenedFile, SaveFile, Saved,
        WriteFile, Written,
    };

    /// One page of one level. Ask again with its `after` while it has one.
    pub async fn list(request: &ListFiles) -> Result<FileList, Error> {
        super::answer(files::list(super::json(request)).await)
    }

    /// A blob of a file, which is read in place.
    pub async fn open(request: &OpenFile) -> Result<OpenedFile, Error> {
        super::answer(files::open(super::json(request)).await)
    }

    /// Writes a new file as the bytes come, and answers once they ended.
    pub async fn create(request: &CreateFile, body: super::Bytes) -> Result<Written, Error> {
        super::answer(files::create(super::json(request), body).await)
    }

    /// Writes a whole text file, over what is there.
    pub async fn write_atomic(request: &WriteFile) -> Result<(), Error> {
        super::done(files::write_atomic(super::json(request)).await)
    }

    /// The user picks where a copy goes.
    pub async fn save_as(request: &SaveFile) -> Result<Saved, Error> {
        super::answer(files::save_as(super::json(request)).await)
    }

    /// Opens a file in the program the system has for it, or shows it in its
    /// folder.
    pub async fn open_external(request: &OpenOutside) -> Result<(), Error> {
        super::done(files::open_external(super::json(request)).await)
    }
}

#[cfg(feature = "phase-6")]
pub mod calls {
    use super::bindings::parlo::draft_calls::calls;
    use super::types::{CallAudio, Error, PauseCall};

    /// The sound of a call that is up, for [`Frames`](super::types::Frames).
    /// The instance goes on while it is open.
    pub async fn audio(request: &CallAudio) -> Result<super::Bytes, Error> {
        let answer = calls::audio(super::json(request)).await;
        answer.map_err(super::refusal)
    }

    /// Stops and starts what [`audio`] hands over.
    pub async fn pause(request: &PauseCall) -> Result<(), Error> {
        super::done(calls::pause(super::json(request)).await)
    }

    /// Now, on the clock of [`Frame::ended_us`](super::types::Frame::ended_us).
    pub fn clock_us() -> u64 {
        #[cfg(target_os = "wasi")]
        return wasip2::clocks::monotonic_clock::now() / 1000;
        // Only so that a plugin can also be checked on its author's computer.
        #[cfg(not(target_os = "wasi"))]
        unreachable!("there is no such clock outside Parlo")
    }
}

/// What comes and goes with an `http` or a `cli` delivery, named by its `id`.
#[cfg(feature = "phase-6")]
pub mod serve {
    use super::bindings::parlo::draft_serve::serve;
    use super::types::{Error, Serve};

    /// The body of the request, or standard input.
    pub async fn input(delivery: &str) -> Result<super::Bytes, Error> {
        serve::input(request(delivery))
            .await
            .map_err(super::refusal)
    }

    /// Writes to standard output until the bytes end.
    pub async fn respond(delivery: &str, body: super::Bytes) -> Result<(), Error> {
        super::done(serve::respond(request(delivery), body).await)
    }

    fn request(delivery: &str) -> String {
        super::json(&Serve {
            cause: delivery.to_owned(),
        })
    }
}

#[cfg(feature = "phase-6")]
pub mod manage {
    use super::bindings::parlo::draft_manage::manage;
    use super::types::{Error, MarkRead, MarkedRead};

    /// Marks a chat as read.
    pub async fn mark_read(request: &MarkRead) -> Result<MarkedRead, Error> {
        super::answer(manage::mark_read(super::json(request)).await)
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
