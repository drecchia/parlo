//! The change log: what a message said before it was edited or deleted for
//! everyone, for the plugins that have `messages:read { previous = true }`.
//!
//! One log for each account, in its archive. An entry is written by a `TEMP`
//! trigger in the transaction of the change, so every way an edit or a deletion
//! reaches the archive makes one, and one that rolls back makes none. Each
//! plugin gets its entries in order, one at a time, again until it answered.
//! `seq` tells it which it has seen.
//!
//! **What is an entry.** An edit that changed the text or the caption, and a
//! deletion for everyone, ours too, of a message that was here before. A
//! deletion made here counts once WhatsApp accepted it: refused, the message
//! comes back.
//!
//! **What takes one out.** An answer; the message going, one by one or with its
//! chat, in the same transaction; the plugin no longer listening
//! ([`Log::listen`]); the bounds. A message that moves to another chat, because
//! a privacy id became a number, takes its entries along.
//!
//! **Files.** Before the cache drops the file of a deleted message,
//! [`Log::take_files`] gives it a second name in the log's folder. The entry
//! names the cached one until then, so a crash in between loses nothing. It
//! goes once every plugin answered; a record that keeps it has a link of its
//! own by then.
//!
//! **Damage.** The log is the one plugin table that is written within the
//! user's own transactions. It is checked before that starts, and off for the
//! session when it is not sound.
//!
//! The worker calls all of this on the connection that writes, with no
//! transaction open where it says so.

mod capture;
mod files;
mod store;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, Result};

pub use capture::{Clock, Facts, Listeners, What, Who, disarm};
pub use files::Files;

use super::content;
use super::data::blobs::About;
use super::types::{Content, Event, Files as Blobs, MessageEdited, MessageRef, MessageRevoked};
use capture::{Shared, lock};

/// What the log keeps at most: 7 days, and this many entries and bytes.
const KEPT_FOR: i64 = 7 * 24 * 60 * 60 * 1000;
const ENTRIES: usize = 10_000;
const BYTES: usize = 64 * 1024 * 1024;

/// Waits before an entry is tried again. After as many failures it is set
/// aside until the next start or Resume, when it comes after all others.
const AGAIN: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(5)];
const TRIES: u32 = AGAIN.len() as u32 + 1;

/// How often the age of what waits is looked at while nothing happens.
const LOOK: Duration = Duration::from_secs(60 * 60);

/// The moment of a call.
#[derive(Clone, Copy, Debug)]
pub struct Now {
    /// Unix milliseconds.
    pub at: i64,
    /// Since any fixed moment of this process.
    pub clock: Duration,
}

/// What the log needs done. Each returns at once and never calls it back.
pub trait Outside {
    /// Whether the plugin still listens to this change and may see its chat;
    /// none while that is not known, and the change waits for it.
    /// What a closure of [`Listeners::These`] answers from memory is old
    /// where a chat just came or was merged; here the archive can be asked.
    fn wants(&mut self, plugin: &str, facts: &Facts<'_>) -> Option<bool>;

    /// Ends in one [`Log::answered`]. A failure is the entry's alone: it must
    /// not count against the plugin's events.
    fn deliver(&mut self, delivery: Delivery);

    /// A line for the plugin's own log.
    fn say(&mut self, plugin: &str, line: Line);
}

#[derive(Debug, PartialEq)]
pub struct Delivery {
    pub plugin: String,
    /// How often it was tried before.
    pub attempt: u32,
    pub change: Change,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub seq: i64,
    /// When it arrived here, in Unix milliseconds.
    pub at: i64,
    pub chat: String,
    pub message: String,
    pub from_me: bool,
    pub previous: Content,
    pub now: Changed,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Changed {
    Edited(Box<Content>),
    /// Both are the log's until the answer.
    Revoked {
        file: Option<PathBuf>,
        thumbnail: Option<PathBuf>,
    },
}

impl Change {
    /// The payload. `blob` gives the instance an id for a file of the log's.
    pub fn event(self, account: &str, mut blob: impl FnMut(PathBuf, About) -> String) -> Event {
        let message = MessageRef {
            account: account.to_owned(),
            chat: self.chat,
            id: self.message,
        };
        let seq = self.seq.unsigned_abs();
        let about = About::from(&self.previous);
        match self.now {
            Changed::Edited(current) => Event::MessageEdited(MessageEdited {
                seq,
                at: self.at,
                message,
                from_me: self.from_me,
                previous: self.previous,
                current: *current,
            }),
            Changed::Revoked { file, thumbnail } => Event::MessageRevoked(MessageRevoked {
                seq,
                at: self.at,
                message,
                from_me: self.from_me,
                previous: self.previous,
                blobs: Blobs {
                    file: file.map(|file| blob(file, about)),
                    thumbnail: thumbnail.map(|picture| blob(picture, jpeg())),
                },
            }),
        }
    }
}

impl From<&Content> for About {
    fn from(content: &Content) -> Self {
        let (mime, name) = match content {
            Content::Image { mime, .. }
            | Content::Video { mime, .. }
            | Content::Audio { mime, .. }
            | Content::Sticker { mime, .. } => (mime, &None),
            Content::Document { mime, name, .. } => (mime, name),
            _ => (&None, &None),
        };
        Self {
            mime: mime.clone(),
            name: name.clone(),
        }
    }
}

/// What a preview picture is.
pub fn jpeg() -> About {
    About {
        mime: Some("image/jpeg".to_owned()),
        name: None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The handler answered.
    Handled,
    /// It answered an error, or the instance ended or hung over it.
    Failed,
    /// It never ran or was cut short through no fault of its own: the plugin
    /// was stopped or updated, or its events are suspended. It comes again
    /// after [`Log::resume`].
    NotNow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    /// This entry failed too often and is set aside.
    Aside { seq: i64 },
    /// So many entries went undelivered: the log was full, or they were too
    /// old.
    Dropped { count: u32 },
}

#[derive(Default)]
struct Lane {
    flight: Option<Flight>,
    /// `Now::clock` of the next try.
    again: Option<Duration>,
    paused: bool,
    /// Set aside, until Resume or the next start.
    aside: HashSet<i64>,
    /// Those nobody can say it wants, until [`Log::listen`] is called again.
    unsure: HashSet<i64>,
}

struct Flight {
    seq: i64,
    files: Vec<String>,
}

pub struct Log {
    shared: Arc<Mutex<Shared>>,
    files: Files,
    lanes: BTreeMap<String, Lane>,
    off: bool,
    looked: Option<Duration>,
    left: Vec<PathBuf>,
}

impl Log {
    /// For the connection that writes to the account's archive, before anything
    /// else writes there, and after `data::lifecycle` dropped the tables of an
    /// account that was unlinked. Until [`Self::listen`], what changes is kept
    /// only if somebody listened last. Trouble turns the log off, no more.
    pub fn open(connection: &Connection, files: Files, clock: Clock) -> Self {
        let mut log = Self {
            shared: Arc::new(Mutex::new(Shared::new(clock))),
            files,
            lanes: BTreeMap::new(),
            off: false,
            looked: None,
            left: Vec::new(),
        };
        let opened = log.start(connection);
        log.check(connection, opened);
        log
    }

    fn start(&mut self, connection: &Connection) -> Result<()> {
        capture::register(connection, &self.shared)?;
        if !store::installed(connection)? {
            return Ok(());
        }
        if !store::is_sound(connection)? {
            log::warn!("the change log of an account is damaged and stays off");
            self.off = true;
            return Ok(());
        }
        store::catch_up(connection)?;
        self.link(connection)?;
        self.left = store::left_behind(connection)?;
        self.sweep(connection)?;
        if store::listening(connection)? {
            capture::arm(connection)?;
            lock(&self.shared).unsure = true;
        }
        Ok(())
    }

    /// What tells the time from now on.
    pub fn set_clock(&mut self, clock: Clock) {
        lock(&self.shared).clock = clock;
    }

    /// Cached files that Parlo was ended before it could drop. The caller drops
    /// those no message uses.
    pub fn left_in_cache(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.left)
    }

    /// Says who listens from now on: when that becomes known, and whenever a
    /// plugin is turned on or off, a setting its `when` names changes, or a
    /// chat is locked or unlocked. What a plugin no longer listens to leaves
    /// the log here, in the transaction the caller has open if there is one:
    /// the one that saves the setting.
    ///
    /// If the caller's transaction fails, it calls again with what holds.
    ///
    /// The caller created the tables of `data` before, with their marker in
    /// `meta`, if there are listeners.
    pub fn listen(&mut self, connection: &Connection, listeners: Listeners) -> Result<()> {
        if self.off {
            return Ok(());
        }
        let done = store::atomically(connection, || match &listeners {
            Listeners::Unknown => Ok(()),
            Listeners::Nobody => {
                disarm(connection)?;
                if store::installed(connection)? {
                    store::empty(connection)?;
                    store::set_listening(connection, false)?;
                }
                Ok(())
            }
            Listeners::These(who) => {
                store::install(connection)?;
                store::ask_again(connection, who)?;
                store::set_listening(connection, true)?;
                capture::arm(connection)
            }
        });
        if done.is_ok() {
            let mut shared = lock(&self.shared);
            shared.unsure = match listeners {
                Listeners::Unknown => {
                    shared.unsure || matches!(shared.listeners, Listeners::These(_))
                }
                Listeners::Nobody => false,
                Listeners::These(_) => true,
            };
            shared.listeners = listeners;
            shared.touched = true;
            drop(shared);
            // One that was not allowed its entry may be now.
            for lane in self.lanes.values_mut() {
                lane.paused = false;
                lane.unsure.clear();
            }
        }
        done
    }

    /// Takes over the files of deleted messages. Called with no transaction
    /// open, right before the cache drops any file.
    pub fn take_files(&mut self, connection: &Connection) {
        if self.off || !connection.is_autocommit() {
            return;
        }
        let done = store::installed(connection).and_then(|installed| {
            if installed {
                self.link(connection)?;
            }
            Ok(())
        });
        self.check(connection, done);
    }

    fn link(&self, connection: &Connection) -> Result<()> {
        for (seq, path) in store::to_take(connection)? {
            let taken = self.files.take(seq, &path);
            if let Err(error) = &taken
                && error.kind() != std::io::ErrorKind::NotFound
            {
                log::warn!("could not keep a deleted message's file: {error}");
            }
            store::taken(connection, seq, taken.ok().as_deref())?;
        }
        Ok(())
    }

    fn sweep(&self, connection: &Connection) -> Result<()> {
        let mut named = store::files_named(connection)?;
        let flights = self.lanes.values().filter_map(|lane| lane.flight.as_ref());
        named.extend(flights.flat_map(|flight| flight.files.iter().cloned()));
        self.files.sweep(&named);
        Ok(())
    }

    /// Hands out what is due. Called with no transaction open, after every
    /// commit of the worker's and at [`Self::deadline`]; it costs nothing when
    /// nothing changed.
    pub fn pump(&mut self, connection: &Connection, out: &mut dyn Outside, now: Now) {
        if self.off || !connection.is_autocommit() {
            return;
        }
        let looks = self
            .looked
            .is_none_or(|looked| now.clock.saturating_sub(looked) >= LOOK);
        let due = self.deadline().is_some_and(|at| at <= now.clock);
        if !std::mem::take(&mut lock(&self.shared).touched) && !looks && !due {
            return;
        }
        let done = self.hand_out(connection, out, now);
        self.check(connection, done);
    }

    fn hand_out(&mut self, connection: &Connection, out: &mut dyn Outside, now: Now) -> Result<()> {
        if !store::installed(connection)? {
            return Ok(());
        }
        self.looked = Some(now.clock);
        self.link(connection)?;
        for (plugin, count) in store::trim(connection, now.at)? {
            out.say(&plugin, Line::Dropped { count });
        }
        self.sweep(connection)?;
        if !matches!(lock(&self.shared).listeners, Listeners::These(_)) {
            return Ok(());
        }
        for plugin in store::waited_for(connection)? {
            let lane = self.lanes.entry(plugin.clone()).or_default();
            if lane.flight.is_some()
                || lane.paused
                || lane.again.is_some_and(|again| again > now.clock)
            {
                continue;
            }
            lane.again = None;
            // Read once: thousands may wait that nobody can say it wants.
            for seq in store::waiting(connection, &plugin, TRIES)? {
                if lane.aside.contains(&seq) || lane.unsure.contains(&seq) {
                    continue;
                }
                let delivery = store::entry(connection, seq, &plugin)?
                    .map(|entry| prepare(&self.files, &plugin, seq, entry));
                let wanted = match &delivery {
                    Some((delivery, _)) => out.wants(&plugin, &delivery.change.facts()),
                    None => Some(false),
                };
                let (Some((delivery, files)), Some(true)) = (delivery, wanted) else {
                    if wanted.is_none() {
                        lane.unsure.insert(seq);
                    } else {
                        // It cannot be read, or is not this plugin's any more.
                        store::set_turn(connection, seq, &plugin, None)?;
                    }
                    continue;
                };
                // Counted first: one that takes Parlo down with it is not
                // tried first at every start.
                let tries = delivery.attempt.saturating_add(1);
                store::set_turn(connection, seq, &plugin, Some(tries))?;
                lane.flight = Some(Flight { seq, files });
                out.deliver(delivery);
                step();
                break;
            }
        }
        Ok(())
    }

    /// How a delivery ended. Then the next can leave.
    pub fn answered(
        &mut self,
        connection: &Connection,
        out: &mut dyn Outside,
        now: Now,
        plugin: &str,
        seq: i64,
        outcome: Outcome,
    ) {
        let Some(lane) = self.lanes.get_mut(plugin) else {
            return;
        };
        if lane.flight.as_ref().is_none_or(|flight| flight.seq != seq) {
            return;
        }
        lane.flight = None;
        let done = self.settle(connection, out, now, plugin, seq, outcome);
        self.check(connection, done);
        lock(&self.shared).touched = true;
        self.pump(connection, out, now);
    }

    fn settle(
        &mut self,
        connection: &Connection,
        out: &mut dyn Outside,
        now: Now,
        plugin: &str,
        seq: i64,
        outcome: Outcome,
    ) -> Result<()> {
        if self.off || !store::installed(connection)? {
            return Ok(());
        }
        let lane = self.lanes.entry(plugin.to_owned()).or_default();
        if outcome == Outcome::Handled {
            return store::set_turn(connection, seq, plugin, None);
        }
        // It may be gone by now.
        let Some(entry) = store::entry(connection, seq, plugin)? else {
            return Ok(());
        };
        if outcome == Outcome::NotNow {
            lane.paused = true;
            return store::set_turn(connection, seq, plugin, Some(entry.tries.saturating_sub(1)));
        }
        match AGAIN.get(entry.tries.saturating_sub(1) as usize) {
            Some(wait) => lane.again = Some(now.clock + *wait),
            None => {
                lane.aside.insert(seq);
                out.say(plugin, Line::Aside { seq });
            }
        }
        Ok(())
    }

    /// A plugin's code is ready to run, or the user pressed Resume.
    pub fn resume(&mut self) {
        for lane in self.lanes.values_mut() {
            lane.paused = false;
            lane.again = None;
            lane.aside.clear();
        }
        lock(&self.shared).touched = true;
    }

    /// When [`Self::pump`] has something to try again.
    pub fn deadline(&self) -> Option<Duration> {
        self.lanes
            .values()
            .filter(|lane| lane.flight.is_none() && !lane.paused)
            .filter_map(|lane| lane.again)
            .min()
    }

    /// The account was unlinked, and `data::lifecycle` drops the tables, after
    /// it called [`disarm`]. Then the files go too.
    pub fn unlinked(&mut self) {
        {
            let mut shared = lock(&self.shared);
            shared.listeners = Listeners::Unknown;
            shared.unsure = false;
        }
        self.lanes.clear();
        self.left.clear();
        self.files.sweep(&HashSet::new());
    }

    fn check(&mut self, connection: &Connection, done: Result<()>) {
        let Err(error) = done else { return };
        // Never SQLite's own text, which may quote what is stored.
        let code = error.sqlite_error_code();
        log::warn!("the change log of an account failed: {code:?}");
        if matches!(
            code,
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
        ) {
            self.off = true;
            let _ = disarm(connection);
        }
    }
}

impl Change {
    pub fn facts(&self) -> Facts<'_> {
        Facts {
            what: match self.now {
                Changed::Edited(_) => What::Edited,
                Changed::Revoked { .. } => What::Revoked,
            },
            chat: &self.chat,
            from_me: self.from_me,
            kind: content::kind_told(&self.previous),
            has_text: content::text_told(&self.previous)
                .is_some_and(|text| !text.trim().is_empty()),
        }
    }
}

/// The delivery, and the names of its files.
fn prepare(files: &Files, plugin: &str, seq: i64, entry: store::Entry) -> (Delivery, Vec<String>) {
    let mut names = Vec::new();
    let mut previous = entry.previous;
    let now = match (entry.what, entry.current) {
        (What::Edited, Some(current)) => Changed::Edited(Box::new(current)),
        _ => {
            let file = entry
                .file
                .filter(|name| files.path(name).is_file())
                .map(|name| {
                    let path = files.path(&name);
                    names.push(name);
                    path
                });
            content::set_here(&mut previous, file.is_some());
            let thumbnail = entry
                .thumbnail
                .filter(|bytes| !bytes.is_empty())
                .and_then(|bytes| {
                    files
                        .preview(seq, &bytes)
                        .inspect_err(|error| {
                            log::warn!("could not write a preview picture: {error}")
                        })
                        .ok()
                });
            if thumbnail.is_some() {
                names.push(files::preview_name(seq));
            }
            Changed::Revoked { file, thumbnail }
        }
    };
    let delivery = Delivery {
        plugin: plugin.to_owned(),
        attempt: entry.tries,
        change: Change {
            seq,
            at: entry.at,
            chat: entry.chat,
            message: entry.message,
            from_me: entry.from_me,
            previous,
            now,
        },
    };
    (delivery, names)
}

/// Where a test may end Parlo.
#[cfg(test)]
fn step() {
    tests::step();
}

#[cfg(not(test))]
fn step() {}
