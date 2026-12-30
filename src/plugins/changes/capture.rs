//! What goes into the log: the triggers on upstream's `messages` and what they
//! ask. They are `TEMP`, so they end with the connection and nothing is left in
//! the file for another program to fire.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rusqlite::functions::FunctionFlags;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Result};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::model;
use crate::plugins::content;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum What {
    Edited,
    /// Deleted for everyone.
    Revoked,
}

impl What {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Edited => "edited",
            Self::Revoked => "revoked",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Self> {
        [Self::Edited, Self::Revoked]
            .into_iter()
            .find(|what| what.name() == name)
    }
}

/// What a listener's condition is asked about. The kind and the text are those
/// of the message before the change.
#[derive(Clone, Copy, Debug)]
pub struct Facts<'a> {
    pub what: What,
    /// The id it goes by now.
    pub chat: &'a str,
    pub from_me: bool,
    pub kind: &'a str,
    /// Whether the text or caption has more than spaces.
    pub has_text: bool,
}

/// The plugins that listen to such a change now: enabled, with `previous`, the
/// chat in what they may see, their `when` holding. It is called inside the
/// user's own write, so it reads memory and never a database.
pub type Who = Arc<dyn Fn(&Facts<'_>) -> Vec<String> + Send + Sync>;

/// The time in Unix milliseconds. Asked inside the user's own write too.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

#[derive(Clone)]
pub enum Listeners {
    /// Not read yet, or the chats' locks are not known. If somebody listened
    /// last, what changes is kept until this is known, and nothing is
    /// delivered.
    Unknown,
    /// No plugin with `previous` is on, or none whose switch is.
    Nobody,
    These(Who),
}

/// What the triggers' functions share with the log.
pub(super) struct Shared {
    pub listeners: Listeners,
    /// Keep changes while the listeners are unknown.
    pub unsure: bool,
    /// Something changed that the next `pump` has to look at.
    pub touched: bool,
    /// The row whose update also writes the original message, which a deletion
    /// that waits for WhatsApp's answer never does.
    whole: Option<(String, String)>,
    pub clock: Clock,
    #[cfg(test)]
    pub asked: u32,
}

impl Shared {
    pub fn new(clock: Clock) -> Self {
        Self {
            listeners: Listeners::Unknown,
            unsure: false,
            touched: true,
            whole: None,
            clock,
            #[cfg(test)]
            asked: 0,
        }
    }
}

pub(super) fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where the message went that is being deleted here: into the chat of the
/// number its privacy id turned out to be, or out of a broadcast list into its
/// sender's. NULL when it is really gone.
macro_rules! moved_to {
    ($chat:literal, $id:literal) => {
        concat!(
            "coalesce(
                (SELECT m.chat FROM lids l JOIN messages m
                    ON m.chat = l.pn || '@s.whatsapp.net' AND m.id = ",
            $id,
            "
                 WHERE ",
            $chat,
            " LIKE '%@lid' AND l.lid = substr(",
            $chat,
            ", 1, length(",
            $chat,
            ") - 4)),
                (SELECT m.chat FROM messages m
                 WHERE m.broadcast_list = ",
            $chat,
            " AND m.id = ",
            $id,
            " AND m.chat <> ",
            $chat,
            " LIMIT 1))"
        )
    };
}
pub(super) use moved_to;

/// An entry without a `seq` is a deletion made here that WhatsApp has not
/// accepted: `mark_revoking` writes the content alone. Accepted, the original
/// message goes (`forget_revoked`), and the entry takes its place in the log.
/// Refused, the content comes back, and the entry goes.
///
/// Both copies of a message can have been changed in the same way before a
/// merge finds that they are one. The second telling of it is no change.
///
/// The `LIMIT` keeps SQLite from asking `parlo_change` once for each field.
const TRIGGERS: &str = concat!(
    "
CREATE TEMP TRIGGER IF NOT EXISTS plugin_change_whole BEFORE UPDATE OF raw ON main.messages
WHEN OLD.content IS NOT NEW.content BEGIN
    SELECT parlo_change_whole(NEW.chat, NEW.id);
END;
CREATE TEMP TRIGGER IF NOT EXISTS plugin_change_captured AFTER UPDATE OF content ON main.messages
WHEN OLD.content IS NOT NEW.content BEGIN
    DELETE FROM plugin_changes WHERE message = NEW.id AND chat = NEW.chat AND seq IS NULL;
    INSERT INTO plugin_changes
        (seq, what, chat, message, from_me, at, previous, current, print, turns, path, thumbnail)
    SELECT iif(json_extract(found, '$.waits'), NULL, (SELECT next FROM plugin_change_log)),
        json_extract(found, '$.what'), NEW.chat, NEW.id, NEW.from_me <> 0,
        json_extract(found, '$.at'), json_extract(found, '$.previous'),
        json_extract(found, '$.current'), json_extract(found, '$.print'),
        json_extract(found, '$.turns'), json_extract(found, '$.path'),
        iif(json_extract(found, '$.what') = 'revoked', OLD.thumbnail, NULL)
    FROM (SELECT parlo_change(NEW.chat, NEW.id, NEW.from_me, NEW.edited, OLD.content, NEW.content)
          AS found LIMIT 1)
    WHERE found IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM plugin_changes c WHERE c.message = NEW.id
        AND (c.chat < NEW.chat OR c.chat > NEW.chat)
        AND c.print = json_extract(found, '$.print')
        AND (c.chat = NEW.broadcast_list OR (c.chat LIKE '%@lid' AND NEW.chat =
            (SELECT l.pn || '@s.whatsapp.net' FROM lids l
             WHERE l.lid = substr(c.chat, 1, length(c.chat) - 4)))));
    UPDATE plugin_change_log SET next = next + 1 WHERE EXISTS
        (SELECT 1 FROM plugin_changes c WHERE c.previous IS NOT NULL AND c.seq = next);
END;
CREATE TEMP TRIGGER IF NOT EXISTS plugin_change_accepted AFTER UPDATE OF raw ON main.messages
WHEN NEW.raw IS NULL AND EXISTS
    (SELECT 1 FROM plugin_changes WHERE message = NEW.id AND chat = NEW.chat AND seq IS NULL)
BEGIN
    UPDATE plugin_changes SET seq = (SELECT next FROM plugin_change_log)
    WHERE message = NEW.id AND chat = NEW.chat AND seq IS NULL;
    UPDATE plugin_change_log SET next = next + 1;
    SELECT parlo_change_touched();
END;
CREATE TEMP TRIGGER IF NOT EXISTS plugin_change_followed AFTER DELETE ON main.messages
WHEN EXISTS (SELECT 1 FROM plugin_changes WHERE message = OLD.id AND chat = OLD.chat)
BEGIN
    UPDATE plugin_changes SET chat = coalesce(",
    moved_to!("OLD.chat", "OLD.id"),
    ", chat)
    WHERE message = OLD.id AND chat = OLD.chat AND NOT EXISTS (
        SELECT 1 FROM plugin_changes c WHERE c.message = OLD.id
        AND c.chat = ",
    moved_to!("OLD.chat", "OLD.id"),
    "
        AND c.print = plugin_changes.print);
    DELETE FROM plugin_changes WHERE message = OLD.id AND chat = OLD.chat;
    SELECT parlo_change_touched();
END;"
);

const NAMES: [&str; 4] = [
    "plugin_change_whole",
    "plugin_change_captured",
    "plugin_change_accepted",
    "plugin_change_followed",
];

/// Gives the connection the functions the triggers call. None of them fails:
/// that would undo what the user did.
pub(super) fn register(connection: &Connection, shared: &Arc<Mutex<Shared>>) -> Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8;
    let of = Arc::clone(shared);
    connection.create_scalar_function("parlo_change", 6, flags, move |context| {
        let (Some(chat), Some(id)) = (text(context.get_raw(0)), text(context.get_raw(1))) else {
            return Ok(None);
        };
        let on = |index| matches!(context.get_raw(index), ValueRef::Integer(set) if set != 0);
        let (Some(old), Some(new)) = (text(context.get_raw(4)), text(context.get_raw(5))) else {
            return Ok(None);
        };
        Ok(change(&of, chat, id, on(2), on(3), old, new))
    })?;
    let of = Arc::clone(shared);
    connection.create_scalar_function("parlo_change_whole", 2, flags, move |context| {
        if let (Some(chat), Some(id)) = (text(context.get_raw(0)), text(context.get_raw(1))) {
            lock(&of).whole = Some((chat.to_owned(), id.to_owned()));
        }
        Ok(None::<i64>)
    })?;
    let of = Arc::clone(shared);
    connection.create_scalar_function("parlo_change_touched", 0, flags, move |_| {
        lock(&of).touched = true;
        Ok(None::<i64>)
    })
}

fn text(value: ValueRef<'_>) -> Option<&str> {
    match value {
        ValueRef::Text(bytes) => std::str::from_utf8(bytes).ok(),
        _ => None,
    }
}

pub(super) fn arm(connection: &Connection) -> Result<()> {
    connection.execute_batch(TRIGGERS)
}

/// Before anything drops the log's tables: a trigger that names a missing one
/// would refuse every edit.
pub fn disarm(connection: &Connection) -> Result<()> {
    NAMES.iter().try_for_each(|name| {
        connection.execute_batch(&format!("DROP TRIGGER IF EXISTS temp.{name}"))
    })
}

/// The entry this change makes, as the JSON the trigger files it from; `None`
/// when it is none or nobody listens.
fn change(
    shared: &Mutex<Shared>,
    chat: &str,
    id: &str,
    from_me: bool,
    edited: bool,
    old: &str,
    new: &str,
) -> Option<String> {
    let (listeners, unsure, whole, clock) = {
        let mut shared = lock(shared);
        #[cfg(test)]
        {
            shared.asked += 1;
        }
        let whole = shared
            .whole
            .take()
            .is_some_and(|(of, row)| of == chat && row == id);
        (
            shared.listeners.clone(),
            shared.unsure,
            whole,
            Arc::clone(&shared.clock),
        )
    };
    if matches!(listeners, Listeners::Nobody) || matches!(listeners, Listeners::Unknown) && !unsure
    {
        return None;
    }
    let previous: model::Content = serde_json::from_str(old).ok()?;
    let current: model::Content = serde_json::from_str(new).ok()?;
    let what = what_changed(&previous, &current, edited)?;
    let facts = Facts {
        what,
        chat,
        from_me,
        kind: content::kind(&previous),
        has_text: content::text(&previous).is_some_and(|text| !text.trim().is_empty()),
    };
    let turns = match &listeners {
        Listeners::These(who) => {
            let who = who(&facts);
            if who.is_empty() {
                return None;
            }
            Some(super::store::turns(
                who.into_iter().map(|plugin| (plugin, 0)),
            ))
        }
        _ => None,
    };
    let (current, path) = match what {
        What::Edited => (Some(content::content(&current)), None),
        What::Revoked => {
            let path = previous.media().and_then(|media| media.path.as_ref());
            (None, path.map(|path| path.to_string_lossy()))
        }
    };
    let entry = json!({
        "what": what.name(),
        "waits": what == What::Revoked && !whole,
        "at": clock(),
        "print": print(what, &previous),
        "previous": serde_json::to_string(&content::content(&previous)).ok()?,
        "current": current.and_then(|current| serde_json::to_string(&current).ok()),
        "turns": turns,
        "path": path,
    });
    lock(shared).touched = true;
    Some(entry.to_string())
}

/// An edit changes the text or the caption, and says so (`edited`): a new
/// version of Parlo that reads an old message better, a file that finished
/// downloading or a placeholder that was filled in is none.
fn what_changed(previous: &model::Content, current: &model::Content, edited: bool) -> Option<What> {
    use model::Content::{Call, DisappearingTimer, PhoneOnly, Revoked, Unsupported};
    if matches!(previous, Revoked) {
        return None;
    }
    if matches!(current, Revoked) {
        return Some(What::Revoked);
    }
    let says_something = |content: &model::Content| {
        !matches!(
            content,
            Unsupported { .. } | PhoneOnly { .. } | DisappearingTimer { .. } | Call { .. }
        )
    };
    let text = |content| content::text(content).unwrap_or_default();
    (edited
        && says_something(previous)
        && says_something(current)
        && text(previous) != text(current))
    .then_some(What::Edited)
}

/// Tells the same change of two copies of a message, also once the entry was
/// answered and its content is gone. What the text became is left out: a merge
/// takes several edits of the other copy in one step.
fn print(what: What, previous: &model::Content) -> String {
    let previous = match what {
        What::Edited => content::text(previous).unwrap_or_default(),
        // A message is deleted for everyone once.
        What::Revoked => "",
    };
    Sha256::digest(format!("{}/{previous}", what.name()))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
