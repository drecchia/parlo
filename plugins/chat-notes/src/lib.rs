//! Your own notes about each chat, which only you see. The chat's menu opens
//! them in a dialog; the menu of a message makes one about that message.
//!
//! `notes` decides, `view` draws, and this file makes Parlo's calls.
//!
//! The notes of a chat are one hidden setting of that chat, because of what
//! Parlo does with settings: they stay when the chat is cleared, go when it is
//! deleted, move along when its id changes, and cannot be read while it is
//! locked. The plugin does not have to run for any of it.
//!
//! No log lines: whatever there would be to say is in the notes.

mod notes;
mod view;

use std::time::{SystemTime, UNIX_EPOCH};

use futures_util::lock::Mutex;
use parlo_plugin::types::{
    ChatRef, CopyText, Error, Found, Keep, Label, Menu, MenuItem, MessageRef, Node, Op, Open,
    Owner, Query, Ready, Record, RecordRef, SetSetting, SetTree, SettingRef, Star, Toast, Tone,
    Tree, UiAction, UiKey, code,
};
use parlo_plugin::{Delivery, Plugin, chats, messages, store, ui};
use serde_json::{Value, json};

use notes::{Named, Notebook};
use view::Doing;

const NOTES: &str = "notes";
/// For a chat that still goes by a privacy id: see the manifest.
const NOTES_LID: &str = "notes-lid";
/// The record that says that a chat has notes, for a search to list. Together
/// with a badge, this one key outlives a clear (S8). It is `false` while the
/// first note is being written, and `true` once it is: a chat with `true` and no
/// notes is one whose settings Parlo could not read.
const BADGE: &str = "badge";

const ADD_TO_NOTES: &str = "Add to notes";
const FULL: &str =
    "There is no room for this in the notes of this chat. Remove or shorten one first.";
const ADDED: &str = "Added to your notes of this chat";
const COPIED: &str = "The notes were copied as Markdown";
const TOO_MANY: &str = "These are too many notes to copy at once. Search for fewer.";
const NOT_EMPTY: &str = "A note cannot be empty, so this one was kept. Use Remove to delete it.";
/// The texts that are not in a tree, for a test of the translations.
#[cfg(test)]
const TEXTS: [&str; 7] = [
    "Notes",
    ADD_TO_NOTES,
    FULL,
    ADDED,
    COPIED,
    TOO_MANY,
    NOT_EMPTY,
];

/// The codes of errors of the plugin's own: a chat has notes that cannot be read.
/// Nothing may be written there. Parlo does not give them, which may pass; or
/// what it gives is no notebook, which will not.
const UNREADABLE: &str = "notes-unreadable";
const DAMAGED: &str = "notes-damaged";

/// What to tell the user of such an error; none for any other.
fn why(error: &Error) -> Option<&'static str> {
    match &*error.code {
        UNREADABLE => Some(view::UNREADABLE),
        DAMAGED => Some(view::DAMAGED),
        _ => None,
    }
}

/// One click at a time. Each reads the notes of a chat and writes them back,
/// and two clicks on different messages would else come at once.
static TURN: Mutex<()> = Mutex::new(());

struct Notes;
parlo_plugin::export!(Notes);

impl Plugin for Notes {
    async fn ready(_: Delivery, _: Ready) -> Result<(), Error> {
        for (anchor, label, action) in [
            ("chat-menu", "Notes", "open"),
            ("message-menu", ADD_TO_NOTES, "keep"),
        ] {
            let items = vec![MenuItem::action(label.into(), action)];
            let everywhere = UiKey::Default(Star::Star);
            set_tree(anchor, everywhere, Some(Tree::Menu(Menu { items }))).await?;
        }
        Ok(())
    }

    async fn ui_action(delivery: Delivery, action: UiAction) -> Result<(), Error> {
        let _turn = TURN.lock().await;
        match &action.key {
            UiKey::Message(message) => keep(message, delivery.id).await,
            UiKey::Chat(chat) if action.action == "open" => {
                let book = match load(chat).await {
                    Err(error) if let Some(why) = why(&error) => {
                        return show(chat, view::unreadable(why), Some(delivery.id)).await;
                    }
                    book => book?,
                };
                // In case an instance ended between a badge and a note.
                set_badge(chat, settled(&book)).await?;
                let tree = view::notebook(&book, Doing::Nothing);
                show(chat, tree, Some(delivery.id)).await
            }
            UiKey::Chat(chat) => in_dialog(chat, &action, delivery.id).await,
            _ => Err(Error::new(code::INVALID_PARAMS, "not a chat or a message")),
        }
    }
}

/// "Add to notes": makes the note, then opens it to be written in. A second
/// click on the same message opens the same note.
async fn keep(message: &MessageRef, cause: String) -> Result<(), Error> {
    let read = messages::read(vec![message.clone()]).await?;
    let read = match read.into_iter().next() {
        Some(Found::Message(read)) => read,
        Some(Found::Error(error)) => return Err(error),
        None => return Err(Error::new(code::GONE, "the message is gone")),
    };
    // Its chat by the id it goes by now.
    let MessageRef { account, chat, id } = read.message.clone();
    let chat = ChatRef { account, chat };
    let before = match load(&chat).await {
        Err(error) if let Some(why) = why(&error) => {
            return show(&chat, view::unreadable(why), Some(cause)).await;
        }
        before => before?,
    };
    let mut book = before.clone();
    let note = book.about(&id, now(), notes::quote(&read));
    if !save(&chat, &before, &book).await? {
        return toast(FULL, Tone::Warning).await;
    }
    set_mark(read.message, true).await?;
    let tree = view::notebook(&book, Doing::Editing(note));
    match show(&chat, tree, Some(cause)).await {
        Ok(()) => Ok(()),
        // Another dialog is open, or the click was too long ago.
        Err(_) => done(ADDED).await,
    }
}

/// A button of the dialog. Its action says all there is to know, since this
/// instance may not be the one that drew it.
async fn in_dialog(chat: &ChatRef, action: &UiAction, cause: String) -> Result<(), Error> {
    let typed = |name: &str| action.values.get(name).map_or("", String::as_str);
    let (what, id) = action
        .action
        .split_once(':')
        .unwrap_or((&action.action, "0"));
    let id: u32 = id
        .parse()
        .map_err(|_| Error::new(code::INVALID_PARAMS, "unknown action"))?;

    if matches!(what, "search" | "copy") {
        let query = typed(view::SEARCH);
        let (books, skipped) = every_book().await?;
        let found = notes::find(&books, query);
        if what == "copy" {
            copy(notes::markdown(&found), cause).await?;
        }
        return show(chat, view::found(query, &found, skipped), None).await;
    }

    let before = match load(chat).await {
        Err(error) if let Some(why) = why(&error) => {
            // A field stays as it is, with what was typed.
            return match what {
                "add" | "save" => toast(why, Tone::Warning).await,
                _ => show(chat, view::unreadable(why), None).await,
            };
        }
        before => before?,
    };
    let mut book = before.clone();
    let mut doing = Doing::Nothing;
    let mut removed = None;
    match what {
        "list" => {}
        "add" => book.add(id, now(), typed(&view::new_field(id))),
        "edit" => doing = Doing::Editing(id),
        "save" => {
            if !book.edit(id, typed(&view::field(id))) {
                toast(NOT_EMPTY, Tone::Warning).await?;
            }
        }
        "pin" => book.pin(id, true),
        "unpin" => book.pin(id, false),
        "remove" => doing = Doing::Removing(id),
        "erase" => removed = book.remove(id),
        _ => return Err(Error::new(code::INVALID_PARAMS, "unknown action")),
    }
    if book != before && !save(chat, &before, &book).await? {
        // The dialog stays as it is, with what was typed.
        return toast(FULL, Tone::Warning).await;
    }
    if let Some(id) = removed.and_then(|note| note.message) {
        let ChatRef { account, chat } = chat.clone();
        set_mark(MessageRef { account, chat, id }, false).await?;
    }
    show(chat, view::notebook(&book, doing), None).await
}

/// The notes of a chat. When the chat had a privacy id before, those it had
/// under that one are taken in first. An error that [`why`] knows when they
/// cannot be read; if that is only those of the privacy id, the others with
/// `partly`.
async fn load(chat: &ChatRef) -> Result<Notebook, Error> {
    let key = key_of(chat);
    let own = read(chat, key).await?;
    let other = match key {
        NOTES => match read(chat, NOTES_LID).await {
            Err(error) if error.code == DAMAGED && own.is_some() => {
                let book = own.unwrap_or_default();
                return Ok(Notebook {
                    partly: true,
                    ..book
                });
            }
            other => other?,
        },
        _ => None,
    };
    if own.is_none() && other.is_none() && store::get::<bool>(&badge_of(chat)).await? == Some(true)
    {
        return Err(unreadable());
    }
    let mut book = own.unwrap_or_default();
    if let Some(other) = other {
        book.absorb(other);
        // In this order, and done again if it ends in between.
        write(chat, NOTES, json!(book.write())).await?;
        write(chat, NOTES_LID, Value::Null).await?;
    }
    Ok(book)
}

/// Whether there was room. Nothing is written when there is none. The badge comes
/// before the first note, so a search finds every note, and is settled after.
async fn save(chat: &ChatRef, before: &Notebook, book: &Notebook) -> Result<bool, Error> {
    if !book.fits(before) {
        return Ok(false);
    }
    if before.notes.is_empty() && !book.notes.is_empty() {
        set_badge(chat, Some(false)).await?;
    }
    write(chat, key_of(chat), json!(book.write())).await?;
    set_badge(chat, settled(book)).await?;
    Ok(true)
}

/// What the record [`BADGE`] says of notes that are written.
fn settled(book: &Notebook) -> Option<bool> {
    (!book.notes.is_empty() || book.partly).then_some(true)
}

fn key_of(chat: &ChatRef) -> &'static str {
    match chat.chat.ends_with("@lid") {
        true => NOTES_LID,
        false => NOTES,
    }
}

async fn read(chat: &ChatRef, key: &str) -> Result<Option<Notebook>, Error> {
    let setting = SettingRef {
        key: key.to_owned(),
        chat: Some(chat.clone()),
    };
    let stored: Option<String> = match store::setting(&setting).await {
        Err(error) if [code::UNAVAILABLE, code::FAILED].contains(&&*error.code) => {
            return Err(unreadable());
        }
        stored => stored?,
    };
    let stored = stored.filter(|stored| !stored.is_empty());
    stored
        .as_deref()
        .map(Notebook::read)
        .transpose()
        // The parser's own words could quote a note.
        .map_err(|_| Error::new(DAMAGED, "the notes of a chat are damaged"))
}

fn unreadable() -> Error {
    Error::new(UNREADABLE, "the notes of a chat cannot be read")
}

async fn write(chat: &ChatRef, key: &str, value: Value) -> Result<(), Error> {
    store::set_setting(&SetSetting {
        key: key.to_owned(),
        chat: Some(chat.clone()),
        value,
        cause: None,
    })
    .await
}

/// The notes of every chat Parlo shows this plugin: the list leaves out those
/// that are locked. And how many chats have notes that cannot be read.
async fn every_book() -> Result<(Vec<Named>, usize), Error> {
    let mut books = Vec::new();
    let mut skipped = 0;
    let mut query = Query {
        prefix: BADGE.to_owned(),
        ..Query::default()
    };
    loop {
        let page = store::list(&query).await?;
        for record in page.records {
            let Owner::Chat(chat) = record.at.owner else {
                continue;
            };
            match named(&chat).await {
                Ok(named) => {
                    skipped += usize::from(named.book.partly);
                    books.push(named);
                }
                // Locked or deleted since the list was made.
                Err(error) if error.code == code::OUT_OF_SCOPE => {}
                Err(error) if why(&error).is_some() => skipped += 1,
                Err(error) => return Err(error),
            }
        }
        query.after = page.after;
        if query.after.is_none() {
            return Ok((books, skipped));
        }
    }
}

async fn named(chat: &ChatRef) -> Result<Named, Error> {
    Ok(Named {
        name: chats::get(chat).await?.name,
        book: load(chat).await?,
    })
}

fn badge_of(chat: &ChatRef) -> RecordRef {
    RecordRef::new(Owner::Chat(chat.clone()), BADGE)
}

/// The mark of a chat and the record beside it, or neither. The mark comes first
/// and goes last: only with it does the record outlive a clear.
async fn set_badge(chat: &ChatRef, says: Option<bool>) -> Result<(), Error> {
    let at = badge_of(chat);
    let key = UiKey::Chat(chat.clone());
    if let Some(says) = says {
        set_tree("chat-badge@1", key, Some(Tree::Badge(view::badge()))).await?;
        store::batch(vec![Op::Put(Record::new(at, json!(says)))]).await
    } else {
        store::batch(vec![Op::Delete(at)]).await?;
        set_tree("chat-badge@1", key, None).await
    }
}

/// The mark under a message.
async fn set_mark(message: MessageRef, on: bool) -> Result<(), Error> {
    let tree = on.then(|| Tree::Band(view::mark()));
    match set_tree("message-band", UiKey::Message(message), tree).await {
        // A note outlives its message.
        Err(error) if error.code == code::GONE => Ok(()),
        done => done,
    }
}

async fn set_tree(anchor: &str, key: UiKey, tree: Option<Tree>) -> Result<(), Error> {
    ui::set(&SetTree {
        anchor: anchor.to_owned(),
        key,
        tree,
        keep: Keep::Stored,
        at: None,
    })
    .await
}

/// Opens the dialog in answer to the click `cause`. Without one it only changes
/// the one that is open, and does nothing when the user closed it meanwhile.
async fn show(chat: &ChatRef, tree: Node, cause: Option<String>) -> Result<(), Error> {
    let opens = cause.is_some();
    let open = Open {
        anchor: "dialog@1".to_owned(),
        key: UiKey::Chat(chat.clone()),
        title: "Notes".into(),
        tree,
        cause,
    };
    match ui::open(&open).await {
        Err(error) if !opens && [code::NEEDS_GESTURE, code::BUSY].contains(&&*error.code) => Ok(()),
        done => done,
    }
}

async fn copy(text: String, cause: String) -> Result<(), Error> {
    match ui::copy(&CopyText { text, cause }).await {
        Err(error) if error.code == code::TOO_LARGE => toast(TOO_MANY, Tone::Warning).await,
        Err(error) => Err(error),
        Ok(()) => done(COPIED).await,
    }
}

/// Says that something worked. Parlo shows only so many notices in a minute, and
/// one it does not show is no reason to say that it failed.
async fn done(text: &str) -> Result<(), Error> {
    match toast(text, Tone::Success).await {
        Err(error) if error.code == code::RATE_LIMITED => Ok(()),
        shown => shown,
    }
}

async fn toast(text: &str, tone: Tone) -> Result<(), Error> {
    let text = Label::from(text);
    ui::toast(&Toast {
        text,
        tone,
        chat: None,
    })
    .await
}

/// Unix milliseconds.
fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as i64)
}
