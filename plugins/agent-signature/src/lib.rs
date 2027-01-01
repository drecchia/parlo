//! Puts the name of who is answering on the first line of what the user sends.
//! What a plugin sends, or forwards, is not the user's and stays as it is.
//!
//! It never waits for another send: each is decided on its own, from what is
//! known then, and the person is who was answering when the user pressed Send.
//!
//! Records, all but the first of a chat and gone with it:
//!
//! - `answering`, of the app: who was chosen, and the line above the message
//!   box, with its past;
//! - `shown`: the line the chat last showed, and when we last wrote there;
//! - `skip`: when the user asked for the next message without the name;
//! - `put-back`: when they put the name back before such a message;
//! - `skipped`: the send that used that up, so that only one does;
//! - `open/<send>`: a send, until its message is stored.

mod line;
mod view;
mod when;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hasher};
use std::time::SystemTime;

use parlo_plugin::types::{
    ChatRef, Content, Error, Event, Hook, Keep, Menu, MenuItem, MessageStored, Node, Op, Owner,
    Query, Ready, Record, RecordRef, SetTree, SettingRef, Star, Toast, Tone, Tree, UiAction, UiKey,
    Verdict, code, draft,
};
use parlo_plugin::{Delivery, Level, Plugin, has, log, outbox, store, ui};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;

use line::{Earlier, Line, Person, Shown};
use when::Answering;

const ANSWERING: &str = "answering";
const SHOWN: &str = "shown";
const SKIP: &str = "skip";
const PUT_BACK: &str = "put-back";
const SKIPPED: &str = "skipped";
const OPEN: &str = "open/";

const HOUR: i64 = 60 * 60 * 1000;
/// How long a send that never left is kept.
const LONGEST_OPEN: i64 = 24 * HOUR;

const AS_WRITTEN: Verdict = Verdict::Continue {
    text: None,
    mentions: None,
};

#[derive(Serialize, Deserialize)]
struct Open {
    /// On top of it, if it has a name.
    line: Option<String>,
    of_plugin: bool,
    /// Of the text as it came and as it left, to know its message by. Another
    /// plugin may change it before this one, or after.
    came: u64,
    left: u64,
    /// When the user pressed Send.
    at: i64,
}

thread_local! {
    /// The record `answering`, once it was read. Changed here first, so that no
    /// two changes at once lose one.
    static STATE: RefCell<Option<Answering>> = const { RefCell::new(None) };
}

struct Signature;
parlo_plugin::export!(Signature);

impl Plugin for Signature {
    async fn ready(_: Delivery, _: Ready) -> Result<(), Error> {
        let items = vec![MenuItem::Setting {
            setting: "signature".to_owned(),
        }];
        ui::set(&SetTree {
            anchor: "chat-menu".to_owned(),
            key: UiKey::Default(Star::Star),
            tree: Some(Tree::Menu(Menu { items })),
            keep: Keep::Stored,
            at: None,
        })
        .await?;
        draw_who().await
    }

    async fn transform(delivery: Delivery, hook: Hook) -> Result<Verdict, Error> {
        // An older Parlo says neither who sends nor when. Then nothing is
        // signed: a wrong name is worse than none. The band says so.
        let Some(sent_at) = hook.created_at else {
            return Ok(AS_WRITTEN);
        };
        let of_plugin = hook.sender.is_some();
        let (line, text) = if of_plugin {
            (None, None)
        } else {
            decide(&hook, sent_at, delivery.attempt > 0).await?
        };
        let open = Open {
            line,
            of_plugin,
            came: digest(&hook.text),
            left: digest(text.as_ref().unwrap_or(&hook.text)),
            at: sent_at,
        };
        let key = format!("{OPEN}{}", hook.ticket);
        store::batch(vec![put(&hook.chat, &key, json!(open))]).await?;
        // Without `mentions`, Parlo keeps those the text still names.
        Ok(Verdict::Continue {
            text,
            mentions: None,
        })
    }

    async fn event(_: Delivery, event: Event) -> Result<(), Error> {
        match event {
            Event::SettingsChanged(_) | Event::AppStarted(_) => draw_who().await,
            // An edit is stored too, and is not new.
            Event::MessageStored(stored) if stored.is_new => sent(stored).await,
            _ => Ok(()),
        }
    }

    async fn ui_action(_: Delivery, action: UiAction) -> Result<(), Error> {
        let UiKey::Chat(chat) = action.key else {
            return Err(unknown_action());
        };
        match action.action.as_str() {
            view::SKIP => {
                let ops = vec![
                    put(&chat, SKIP, json!(now())),
                    Op::Delete(of_chat(&chat, PUT_BACK)),
                    Op::Delete(of_chat(&chat, SKIPPED)),
                ];
                store::batch(ops).await?;
                draw(UiKey::Chat(chat), Some(view::skipping())).await
            }
            view::KEEP => {
                // `skip` stays, for a message that was sent before this click.
                store::batch(vec![put(&chat, PUT_BACK, json!(now()))]).await?;
                draw(UiKey::Chat(chat), None).await
            }
            action => {
                let id = action
                    .strip_prefix(view::ANSWERS)
                    .ok_or_else(unknown_action)?;
                let id = id.to_owned();
                with_answering(|answering| answering.chosen = Some(id)).await?;
                draw_who().await
            }
        }
    }
}

/// The line a send has on top, if any, and its text when that is new.
async fn decide(
    hook: &Hook,
    sent_at: i64,
    again: bool,
) -> Result<(Option<String>, Option<String>), Error> {
    let skip = asks_to_skip(&hook.chat, sent_at).await?;
    if skips(hook, skip, again).await? {
        return Ok((None, None));
    }
    let captions = setting::<bool>("captions").await?.unwrap_or(false);
    if !line::belongs(hook.kind, &hook.text, captions) {
        return Ok((None, None));
    }
    let (people, format) = people().await?;
    if let Some(typed) = on_top(&people, &format, &hook.text) {
        return Ok((Some(typed.text), None));
    }
    let answering = with_answering(|answering| answering.clone()).await?;
    let Some(line) = answering.line(sent_at, now()) else {
        return Ok((None, None));
    };
    if !is_due(hook, line, &answering).await? {
        return Ok((None, None));
    }
    let text = line::sign(&hook.text, line);
    Ok((Some(line.to_owned()), Some(text)))
}

/// Whether the user wanted a message of this moment without the name.
async fn asks_to_skip(chat: &ChatRef, sent_at: i64) -> Result<bool, Error> {
    let Some(asked) = get(chat, SKIP).await? else {
        return Ok(false);
    };
    let put_back = get(chat, PUT_BACK).await?;
    Ok(when::skips(asked, put_back, sent_at, now()))
}

/// Whether this send is the one that goes without the name. That is used up
/// here, whatever becomes of the send. `again`: an instance ended while it
/// looked at this one.
async fn skips(hook: &Hook, asked: bool, again: bool) -> Result<bool, Error> {
    if !asked {
        let by: Option<String> = if again {
            get(&hook.chat, SKIPPED).await?
        } else {
            None
        };
        return Ok(by.as_ref() == Some(&hook.ticket));
    }
    let used = Record {
        if_absent: true,
        ..record(of_chat(&hook.chat, SKIPPED), json!(hook.ticket))
    };
    let ops = vec![
        Op::Put(used),
        Op::Delete(of_chat(&hook.chat, SKIP)),
        Op::Delete(of_chat(&hook.chat, PUT_BACK)),
    ];
    match store::batch(ops).await {
        // The one before it was faster.
        Err(error) if error.code == code::EXISTS => return Ok(false),
        answer => answer?,
    }
    if let Err(error) = draw(UiKey::Chat(hook.chat.clone()), None).await {
        log(Level::Warn, &format!("the band: {}", error.code));
    }
    Ok(true)
}

async fn is_due(hook: &Hook, line: &str, answering: &Answering) -> Result<bool, Error> {
    let show = setting::<String>("show").await?.unwrap_or_default();
    if line::is_in_every(&show, hook.kind) {
        return Ok(true);
    }
    let hours = setting::<i64>("again-after").await?.unwrap_or(4);
    let mut earlier = Vec::new();
    for (ticket, open) in open(&hook.chat).await? {
        let has_name = open.of_plugin || open.line.is_some();
        if has_name && ticket != hook.ticket {
            earlier.push(Earlier {
                // An error is no answer, as `gone` is none.
                state: outbox::status(&ticket).await.ok().map(|held| held.state),
                line: open.line,
                at: open.at,
            });
        }
    }
    // After the states: a send that is gone by then may be told of here.
    let shown: Option<Shown> = get(&hook.chat, SHOWN).await?;
    // Someone else may have sent one since that another plugin still has.
    let shown = shown.filter(|shown| !answering.changed_since(shown.at, now()));
    let again_after = hours * HOUR;
    Ok(line::is_due(
        line,
        shown.as_ref(),
        &earlier,
        now(),
        again_after,
    ))
}

/// A message of ours is in the chat, from here or from the phone.
async fn sent(stored: MessageStored) -> Result<(), Error> {
    let chat = ChatRef {
        account: stored.message.account,
        chat: stored.message.chat,
    };
    // None for a view-once photo: Parlo files it without its caption.
    let text = text_of(&stored.content);
    let prints = [text, stored.original.as_deref()];
    let prints = prints.map(|text| text.filter(|text| !text.is_empty()).map(digest));
    if prints == [None, None] {
        // A file without a caption says nothing of who sent it.
        return Ok(());
    }

    let mut ops = Vec::new();
    let mut send = None;
    for (ticket, open) in open(&chat).await? {
        let is_this = send.is_none()
            && (prints.contains(&Some(open.left)) || prints.contains(&Some(open.came)));
        if is_this || now() - open.at > LONGEST_OPEN {
            ops.push(Op::Delete(of_chat(&chat, &format!("{OPEN}{ticket}"))));
        }
        if is_this {
            send = Some(open);
        }
    }
    let before: Option<Shown> = get(&chat, SHOWN).await?;
    let mut spoiled = false;
    let shown = if stored.details.forwarded || send.as_ref().is_some_and(|send| send.of_plugin) {
        before.map(Shown::broken)
    } else {
        // One from the phone can come long after it was written.
        let at = match &send {
            Some(send) => send.at,
            None => stored.details.at.min(now()),
        };
        let expected = send.and_then(|send| send.line);
        let has_name = expected.is_some();
        let line = match text {
            None => expected,
            Some(text) => {
                let (people, format) = people().await?;
                let line = on_top(&people, &format, text).map(|line| line.text);
                // The list may have changed since it was sent.
                line.or(expected.filter(|line| line::first_line(text) == line))
            }
        };
        spoiled = has_name && line.is_none();
        Shown::after(before, line, at)
    };
    if let Some(shown) = shown {
        ops.push(put(&chat, SHOWN, json!(shown)));
    }
    if !ops.is_empty() {
        store::batch(ops).await?;
    }
    if spoiled {
        ui::toast(&Toast {
            text: "Another plugin changed the line with the name. In Settings > Plugins, move Signature to the end of \"Order of changes\".".into(),
            tone: Tone::Warning,
            chat: None,
        })
        .await?;
    }
    Ok(())
}

/// The sends whose message is not known yet, oldest first.
async fn open(chat: &ChatRef) -> Result<Vec<(String, Open)>, Error> {
    let query = Query {
        account: Some(chat.account.clone()),
        owner: Some(Owner::Chat(chat.clone())),
        prefix: OPEN.to_owned(),
        ..Query::default()
    };
    let records = store::list(&query).await?.records.into_iter();
    Ok(records
        .filter_map(|record| {
            let ticket = record.at.key.strip_prefix(OPEN)?.to_owned();
            Some((ticket, serde_json::from_value(record.value).ok()?))
        })
        .collect())
}

/// The line of anyone on the list that a text begins with.
fn on_top(people: &[Person], format: &str, text: &str) -> Option<Line> {
    let mut lines = people.iter().filter_map(|one| one.line(format));
    lines.find(|line| line.is_on(text))
}

fn digest(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(text.trim().as_bytes());
    hasher.finish()
}

fn text_of(content: &Content) -> Option<&str> {
    match content {
        Content::Text { text } => Some(text),
        Content::Image { caption, .. }
        | Content::Video { caption, .. }
        | Content::Document { caption, .. } => Some(caption.as_deref().unwrap_or_default()),
        _ => None,
    }
}

async fn draw_who() -> Result<(), Error> {
    if !has(draft::option::HOOK_SENDER) {
        return draw(UiKey::Default(Star::Star), Some(view::unable())).await;
    }
    let (people, format) = people().await?;
    let (chosen, answering) = with_answering(|answering| {
        let chosen = answering.chosen.clone();
        let current = line::current(&people, chosen.as_deref());
        let line = current.and_then(|one| one.line(&format));
        answering.show(line.map(|line| line.text), now());
        (chosen, json!(answering))
    })
    .await?;
    store::batch(vec![Op::Put(record(answering_ref(), answering))]).await?;
    let tree = view::who(&people, chosen.as_deref(), &format);
    draw(UiKey::Default(Star::Star), Some(tree)).await
}

async fn draw(key: UiKey, tree: Option<Node>) -> Result<(), Error> {
    ui::set(&SetTree {
        anchor: draft::COMPOSER_BAND.to_owned(),
        key,
        tree: tree.map(Tree::Band),
        keep: Keep::Stored,
        at: None,
    })
    .await
}

/// Those who have a name, and the format of the line.
async fn people() -> Result<(Vec<Person>, String), Error> {
    let format = setting::<String>("format").await?;
    let format = format.unwrap_or_else(|| line::DEFAULT_FORMAT.to_owned());
    let mut people: Vec<Person> = setting("people").await?.unwrap_or_default();
    people.retain(|one| one.line(&format).is_some());
    Ok((people, format))
}

async fn with_answering<T>(act: impl FnOnce(&mut Answering) -> T) -> Result<T, Error> {
    if STATE.with_borrow(Option::is_none) {
        let stored = store::get(&answering_ref()).await?;
        // Another delivery may have read it meanwhile, and changed it.
        STATE.with_borrow_mut(|state| {
            state.get_or_insert_with(|| stored.unwrap_or_default());
        });
    }
    Ok(STATE.with_borrow_mut(|state| act(state.get_or_insert_default())))
}

async fn setting<T: DeserializeOwned>(key: &str) -> Result<Option<T>, Error> {
    let key = key.to_owned();
    store::setting(&SettingRef { key, chat: None }).await
}

async fn get<T: DeserializeOwned>(chat: &ChatRef, key: &str) -> Result<Option<T>, Error> {
    store::get(&of_chat(chat, key)).await
}

fn put(chat: &ChatRef, key: &str, value: serde_json::Value) -> Op {
    Op::Put(record(of_chat(chat, key), value))
}

fn record(at: RecordRef, value: serde_json::Value) -> Record {
    Record {
        at,
        value,
        if_absent: false,
        if_present: false,
        blobs: BTreeMap::new(),
        share: None,
        state: None,
        source: None,
    }
}

fn answering_ref() -> RecordRef {
    RecordRef {
        account: None,
        owner: Owner::default(),
        key: ANSWERING.to_owned(),
    }
}

fn of_chat(chat: &ChatRef, key: &str) -> RecordRef {
    RecordRef {
        account: None,
        owner: Owner::Chat(chat.clone()),
        key: key.to_owned(),
    }
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |since| {
        i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
    })
}

fn unknown_action() -> Error {
    Error::new(code::INVALID_PARAMS, "no such action")
}
