//! The log on real files, under upstream's own archive code.

mod kills;
mod official;
mod rules;
mod storm;

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rusqlite::params;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;
use crate::archive::Archive;
use crate::archive::plugins::plugin_fixture;
use crate::model::{self, Content as Here, Media, Message};

const ANA: &str = "15550000001@s.whatsapp.net";
const LID: &str = "71@lid";
const NUMBER: &str = "15550000071@s.whatsapp.net";
const HISTORY: &str = "parlo.history";
const OTHER: &str = "parlo.other";
const PICTURE: &[u8] = b"the preview picture";

thread_local! {
    static CLOCK: Cell<i64> = const { Cell::new(1_795_000_000_000) };
    static ROWS: Cell<usize> = const { Cell::new(0) };
    static HOOK: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

fn clock() -> i64 {
    CLOCK.get()
}

pub(super) fn row_read() {
    ROWS.set(ROWS.get() + 1);
}

/// Between any two things that reach the disk or a plugin.
pub(super) fn step() {
    let hook = HOOK.with_borrow(Clone::clone);
    if let Some(hook) = hook {
        hook();
    }
}

#[derive(Default)]
struct Out {
    /// Those told to the log last.
    wants: Option<Who>,
    /// Whose switch is not known, and in which chat.
    unsure: Option<(&'static str, &'static str)>,
    deliveries: Vec<Delivery>,
    lines: Vec<(String, Line)>,
}

impl Outside for Out {
    fn deliver(&mut self, delivery: Delivery) {
        self.deliveries.push(delivery);
    }
    fn wants(&mut self, plugin: &str, facts: &Facts<'_>) -> Option<bool> {
        if self.unsure == Some((plugin, facts.chat)) {
            return None;
        }
        let wants = |who: &Who| who(facts).iter().any(|one| one == plugin);
        Some(self.wants.as_ref().is_none_or(wants))
    }
    fn say(&mut self, plugin: &str, line: Line) {
        self.lines.push((plugin.to_owned(), line));
    }
}

/// An account, its worker and message history.
struct World {
    folder: PathBuf,
    archive: Archive,
    log: Log,
    out: Out,
    clock: Duration,
    /// Files whose drop waits for a batch.
    drops: Vec<PathBuf>,
}

fn everyone(plugins: &[&str]) -> Listeners {
    let plugins: Vec<String> = plugins.iter().map(|&plugin| plugin.to_owned()).collect();
    Listeners::These(Arc::new(move |_| plugins.clone()))
}

fn files(folder: &Path) -> Files {
    Files::new(folder.join("plugins/changes"), folder.join("cache"))
}

impl World {
    fn new(folder: &Path) -> Self {
        let mut world = Self::unknown(folder);
        world.listen(everyone(&[HISTORY]));
        world
    }

    /// As a start of Parlo leaves it, before the plugins' list was read.
    fn unknown(folder: &Path) -> Self {
        std::fs::create_dir_all(folder.join("cache")).unwrap();
        let archive = plugin_fixture(&folder.join("archive.db")).unwrap();
        archive
            .plugin_data()
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS records (key TEXT PRIMARY KEY, message TEXT NOT NULL,
                    what TEXT NOT NULL, previous TEXT NOT NULL, current TEXT, file TEXT, picture TEXT)",
            )
            .unwrap();
        let mut log = Log::open(archive.plugin_data(), files(folder), Arc::new(clock));
        let left = log.left_in_cache();
        let mut world = Self {
            folder: folder.to_owned(),
            archive,
            log,
            out: Out::default(),
            clock: Duration::ZERO,
            drops: Vec::new(),
        };
        let unused: Vec<PathBuf> = left
            .into_iter()
            .filter(|file| !world.archive.file_in_use(file).unwrap())
            .collect();
        world.drop_cached_media(&unused);
        world
    }

    fn listen(&mut self, listeners: Listeners) {
        if let Listeners::These(who) = &listeners {
            self.out.wants = Some(Arc::clone(who));
        }
        self.log
            .listen(self.archive.plugin_data(), listeners)
            .unwrap();
    }

    fn now(&self) -> Now {
        Now {
            at: clock(),
            clock: self.clock,
        }
    }

    fn pump(&mut self) {
        let now = self.now();
        self.log
            .pump(self.archive.plugin_data(), &mut self.out, now);
    }

    fn answer(&mut self, plugin: &str, seq: i64, outcome: Outcome) {
        let now = self.now();
        self.log.answered(
            self.archive.plugin_data(),
            &mut self.out,
            now,
            plugin,
            seq,
            outcome,
        );
    }

    /// What is handed out next, taken from the plugin's queue.
    fn next(&mut self) -> Option<Delivery> {
        self.pump();
        (!self.out.deliveries.is_empty()).then(|| self.out.deliveries.remove(0))
    }

    /// Everything that comes, answered at once.
    fn all(&mut self) -> Vec<Change> {
        let mut all = Vec::new();
        while let Some(delivery) = self.next() {
            let seq = delivery.change.seq;
            all.push(delivery.change);
            self.answer(&delivery.plugin, seq, Outcome::Handled);
        }
        all
    }

    /// Message history: one batch with `if-absent`, which takes the files over.
    fn keep(&self, change: &Change) {
        let key = format!("v/{:012}/{:020}", change.at / 1000, change.seq);
        let known: bool = self
            .archive
            .plugin_data()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM records WHERE key = ?1)",
                [&key],
                |row| row.get(0),
            )
            .unwrap();
        if known {
            return;
        }
        let folder = self.folder.join("records");
        std::fs::create_dir_all(&folder).unwrap();
        let take = |file: &Option<PathBuf>, name: &str| {
            file.as_ref().map(|file| {
                let own = folder.join(format!("{}-{name}", change.seq));
                if !own.exists() {
                    std::fs::hard_link(file, &own).unwrap();
                }
                step();
                own.to_string_lossy().into_owned()
            })
        };
        let (what, current, file, picture) = match &change.now {
            Changed::Edited(current) => ("edited", said(current), None, None),
            Changed::Revoked { file, thumbnail } => (
                "revoked",
                None,
                take(file, "file"),
                take(thumbnail, "picture"),
            ),
        };
        self.archive
            .plugin_data()
            .execute(
                "INSERT INTO records VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    key,
                    change.message,
                    what,
                    said(&change.previous).unwrap_or_default(),
                    current,
                    file,
                    picture
                ],
            )
            .unwrap();
        step();
    }

    /// Message history works through what there is.
    fn work(&mut self) {
        while let Some(delivery) = self.next() {
            self.keep(&delivery.change);
            self.answer(&delivery.plugin, delivery.change.seq, Outcome::Handled);
        }
    }

    /// `(message, what, previous, current)`, in the order of the keys.
    fn kept(&self) -> Vec<(String, String, String, Option<String>)> {
        self.archive
            .plugin_data()
            .prepare("SELECT message, what, previous, current FROM records ORDER BY key")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .collect::<Result<_>>()
            .unwrap()
    }

    // What upstream's worker does.

    fn insert(&self, message: &Message) {
        self.archive.ensure_chat(&message.chat, "Fixture").unwrap();
        self.archive.insert_message(message, Some(&[1, 2])).unwrap();
        step();
    }

    fn edit(&self, chat: &str, id: &str, content: &Here) -> bool {
        let done = self
            .archive
            .set_edited_content(chat, id, content, &[])
            .unwrap();
        step();
        done
    }

    fn revoke_here(&mut self, chat: &str, id: &str) -> bool {
        let files = self.archive.files_only_in(&[chat.to_owned()], id).unwrap();
        let done = self
            .archive
            .set_content(chat, id, &Here::Revoked, false)
            .unwrap();
        step();
        if done {
            self.drop_cached_media(&files);
        }
        done
    }

    fn start_revoke(&self, chat: &str, id: &str) -> Pending {
        let old = self.archive.message(chat, id).unwrap().unwrap();
        let files = self.archive.files_only_in(&[chat.to_owned()], id).unwrap();
        self.archive.mark_revoking(chat, id).unwrap();
        step();
        Pending {
            id: id.to_owned(),
            files,
            restore: (old.content, old.edited),
        }
    }

    fn accept(&mut self, chat: &str, pending: Pending) {
        if self.archive.forget_revoked(chat, &pending.id).unwrap() {
            step();
            let files: Vec<PathBuf> = pending
                .files
                .into_iter()
                .filter(|file| !self.archive.file_in_use(file).unwrap())
                .collect();
            self.drop_cached_media(&files);
        }
    }

    fn refuse(&self, chat: &str, pending: Pending) {
        let row = self.archive.message(chat, &pending.id).unwrap();
        if row.is_some_and(|row| row.content == Here::Revoked) {
            let (content, edited) = pending.restore;
            self.archive
                .set_content(chat, &pending.id, &content, edited)
                .unwrap();
        }
    }

    /// The one line the log adds there.
    fn drop_cached_media(&mut self, paths: &[PathBuf]) {
        if self.archive.in_batch() {
            self.drops.extend_from_slice(paths);
            return;
        }
        self.log.take_files(self.archive.plugin_data());
        let cache = self.folder.join("cache");
        for path in paths.iter().filter(|path| path.starts_with(&cache)) {
            let _ = std::fs::remove_file(path);
            step();
        }
    }

    fn close_batch(&mut self) {
        self.archive.end_batch().unwrap();
        step();
        let drops = std::mem::take(&mut self.drops);
        self.drop_cached_media(&drops);
    }

    fn cached(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.folder.join("cache").join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// The names in the log's folder.
    fn held(&self) -> BTreeSet<String> {
        std::fs::read_dir(self.folder.join("plugins/changes"))
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    /// Entries that still hold a content.
    fn open_entries(&self) -> i64 {
        self.count("SELECT count(*) FROM plugin_changes WHERE previous IS NOT NULL")
    }

    fn count(&self, sql: &str) -> i64 {
        self.archive
            .plugin_data()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }
}

struct Pending {
    id: String,
    files: Vec<PathBuf>,
    restore: (Here, bool),
}

fn said(content: &Content) -> Option<String> {
    content::text_told(content).map(str::to_owned)
}

fn text(chat: &str, id: &str, text: &str) -> Message {
    message(chat, id, Here::text(text))
}

fn message(chat: &str, id: &str, content: Here) -> Message {
    Message {
        id: id.into(),
        chat: chat.into(),
        sender: chat.into(),
        sender_name: None,
        from_me: false,
        timestamp: 100,
        history_order: None,
        content,
        status: model::Delivery::None,
        delivered_at: None,
        read_at: None,
        quoted: None,
        reactions: Vec::new(),
        edited: false,
        mentions: Vec::new(),
        forwarded: false,
        thumbnail: None,
    }
}

fn photo(caption: Option<&str>, path: Option<&Path>) -> Here {
    Here::Image {
        caption: caption.map(str::to_owned),
        media: Media {
            mime: "image/jpeg".into(),
            size: 10,
            width: None,
            height: None,
            album: None,
            path: path.map(Path::to_path_buf),
            state: Default::default(),
        },
        motion: None,
    }
}

fn stored(content: Value) -> Here {
    serde_json::from_value(content).unwrap()
}

fn temporary() -> TempDir {
    CLOCK.set(1_795_000_000_000);
    HOOK.set(None);
    tempfile::tempdir().unwrap()
}

/// The texts of edits: what was, and what came.
fn edits(changes: &[Change]) -> Vec<(String, String)> {
    changes
        .iter()
        .filter_map(|change| match &change.now {
            Changed::Edited(now) => Some((said(&change.previous)?, said(now)?)),
            Changed::Revoked { .. } => None,
        })
        .collect()
}

fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|&(was, came)| (was.to_owned(), came.to_owned()))
        .collect()
}
