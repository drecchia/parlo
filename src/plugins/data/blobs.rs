//! The files records keep, in a folder beside the database that names them.
//!
//! A file is there before a row names it, and goes only after no row does, so
//! a crash between the two leaves a file too many and never a record without
//! its file. [`Folder::sweep`] takes those out when the database opens. The
//! tables know when the last row went: a trigger writes the file down in
//! `plugin_files_gone`, also under a Parlo that knows nothing of files.
//!
//! What a record was read with stays good for the instance that read it: a file
//! that is [`Kept`] somewhere goes once it is not any more.

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rusqlite::{Connection, params};
use serde_json::json;

use super::{Error, atomically, ready, tables};
use crate::plugins::types::code;

/// Files the records of a plugin keep, in every account and in the app's
/// database together.
pub const BYTES_KEPT: i64 = 512 * 1024 * 1024;

/// What is known of the kept files of the whole profile. One for the app.
#[derive(Clone, Debug, Default)]
pub struct Files(Arc<Mutex<State>>);

#[derive(Debug, Default)]
struct State {
    /// How many [`Kept`] there are of a file.
    lent: HashMap<PathBuf, usize>,
    /// Those of them that no record names any more.
    doomed: HashSet<PathBuf>,
    /// Bytes by folder and plugin.
    bytes: HashMap<(PathBuf, String), i64>,
}

impl Files {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the plugin's records keep, of the databases opened so far.
    pub fn bytes_of(&self, plugin: &str) -> i64 {
        let state = self.state();
        let mine = state.bytes.iter().filter(|((_, of), _)| of == plugin);
        mine.map(|(_, bytes)| bytes).sum()
    }
}

/// The folder of one database: `plugins/records` in the state folder of the
/// account, or of the app.
#[derive(Clone, Debug)]
pub struct Folder {
    path: PathBuf,
    files: Files,
}

/// What Parlo says of a file beside its bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct About {
    pub mime: Option<String>,
    pub name: Option<String>,
}

/// Where the bytes of a blob are when a record takes it.
#[derive(Clone, Debug)]
pub enum Source {
    /// In a file of Parlo's that is replaced or deleted but never written
    /// again, such as the media cache. It is linked where the disk allows it.
    Ours(PathBuf),
    /// In a file that others may write to. It is copied.
    Users(PathBuf),
    Kept(Kept),
}

/// A file that was read from a record. It stays on the disk while one of these
/// does, and no longer than Parlo runs.
#[derive(Clone, Debug)]
pub struct Kept(Arc<Lent>);

#[derive(Debug)]
struct Lent {
    folder: Folder,
    file: String,
    size: i64,
    about: About,
}

impl Kept {
    pub fn path(&self) -> PathBuf {
        self.0.folder.path.join(&self.0.file)
    }

    pub fn size(&self) -> i64 {
        self.0.size
    }

    pub fn about(&self) -> &About {
        &self.0.about
    }
}

impl PartialEq for Kept {
    fn eq(&self, other: &Self) -> bool {
        self.0.file == other.0.file && self.0.folder.path == other.0.folder.path
    }
}

impl Eq for Kept {}

impl Hash for Kept {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.file.hash(state);
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        let path = self.folder.path.join(&self.file);
        let mut state = self.folder.files.state();
        let Some(count) = state.lent.get_mut(&path) else {
            return;
        };
        *count -= 1;
        if *count == 0 {
            state.lent.remove(&path);
            if state.doomed.remove(&path) {
                let _ = remove(&path);
            }
        }
    }
}

/// A file a batch may name.
#[derive(Clone, Debug)]
pub(super) struct Held {
    pub file: String,
    pub size: i64,
    pub about: About,
    /// Keeps it on the disk until the batch is over.
    kept: Option<Kept>,
}

/// The blobs of a batch, in the folder of the database it writes to and not
/// named there yet. Dropped, what no record took goes.
#[derive(Debug)]
pub struct Staged {
    folder: Folder,
    blobs: HashMap<String, Held>,
    made: Vec<String>,
}

impl Folder {
    pub fn new(path: PathBuf, files: Files) -> Self {
        Self { path, files }
    }

    pub fn files(&self) -> &Files {
        &self.files
    }

    /// Another folder next to this one.
    pub fn beside(&self, name: &str) -> PathBuf {
        self.path.with_file_name(name)
    }

    /// Makes sure that the bytes of each blob, by its id, are in the folder.
    /// It reads and writes whole files: call it on no thread that a message
    /// waits for, before the batch.
    pub fn stage(
        &self,
        blobs: impl IntoIterator<Item = (String, Source, About)>,
    ) -> Result<Staged, Error> {
        let mut staged = Staged {
            folder: self.clone(),
            blobs: HashMap::new(),
            made: Vec::new(),
        };
        let mut bytes = 0;
        for (id, source, about) in blobs {
            // Until it is linked: this may be the last one that is lent.
            let mut lent = None;
            let (path, link) = match source {
                Source::Kept(kept) if kept.0.folder.path == self.path => {
                    let held = Held {
                        file: kept.0.file.clone(),
                        size: kept.0.size,
                        about: kept.0.about.clone(),
                        kept: Some(kept),
                    };
                    staged.blobs.insert(id, held);
                    continue;
                }
                Source::Kept(kept) => (lent.insert(kept).path(), true),
                Source::Ours(path) => (path, true),
                Source::Users(path) => (path, false),
            };
            let size = fs::metadata(&path)
                .and_then(|metadata| match metadata.is_file() {
                    true => Ok(metadata.len()),
                    false => Err(ErrorKind::NotFound.into()),
                })
                .map_err(unreadable)?;
            bytes += i64::try_from(size).unwrap_or(i64::MAX / 2);
            if bytes > BYTES_KEPT {
                return Err(full());
            }
            let (file, size) = staged.add(&path, link).map_err(unreadable)?;
            let held = Held {
                file,
                size,
                about,
                kept: None,
            };
            staged.blobs.insert(id, held);
        }
        if !staged.made.is_empty() {
            // On Unix a name is on the disk once its folder is.
            #[cfg(unix)]
            let _ = fs::File::open(&self.path).and_then(|folder| folder.sync_all());
        }
        Ok(staged)
    }

    /// No blobs, for a batch that names none.
    pub fn nothing(&self) -> Staged {
        Staged {
            folder: self.clone(),
            blobs: HashMap::new(),
            made: Vec::new(),
        }
    }

    pub(super) fn lend(&self, file: String, size: i64, about: About) -> Kept {
        let path = self.path.join(&file);
        *self.files.state().lent.entry(path).or_default() += 1;
        Kept(Arc::new(Lent {
            folder: self.clone(),
            file,
            size,
            about,
        }))
    }

    /// Brings the folder in line with the database. Runs when it opens, after
    /// [`super::lifecycle::open`]. Where the tables cannot be read, no file
    /// goes.
    pub fn sweep(&self, connection: &Connection) -> Result<(), Error> {
        let mut named = HashSet::new();
        let installed = ready(connection)?;
        if installed {
            let mut statement =
                connection.prepare("SELECT DISTINCT file FROM plugin_record_files")?;
            for file in statement.query_map([], |row| row.get::<_, String>(0))? {
                named.insert(file?);
            }
        }
        match fs::read_dir(&self.path) {
            Ok(entries) => {
                for entry in entries {
                    let name = entry.map_err(unreadable)?.file_name();
                    // What is left in `named` at the end is not on the disk.
                    if !name.to_str().is_some_and(|name| named.remove(name)) {
                        self.remove(&self.path.join(name));
                    }
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(unreadable(error)),
        }
        if installed {
            // The disk lost these, not Parlo: a power cut, or someone's hand.
            atomically(connection, || {
                let mut lost =
                    connection.prepare("DELETE FROM plugin_record_files WHERE file = ?1")?;
                for file in &named {
                    lost.execute([file])?;
                }
                connection.execute("DELETE FROM plugin_files_gone", [])?;
                Ok::<_, Error>(())
            })?;
        }
        self.count(connection)
    }

    /// Removes the files that lost their last record. Call it after
    /// [`super::lifecycle::settle`]; a batch does so by itself. In a
    /// transaction it does nothing.
    pub fn tidy(&self, connection: &Connection) -> Result<(), Error> {
        if !connection.is_autocommit() || !ready(connection)? {
            return Ok(());
        }
        let gone: Vec<String> = connection
            .prepare_cached("SELECT file FROM plugin_files_gone")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if gone.is_empty() {
            return Ok(());
        }
        let removed: Vec<&String> = gone
            .iter()
            .filter(|file| self.remove(&self.path.join(file)))
            .collect();
        if !removed.is_empty() {
            atomically(connection, || {
                for file in removed {
                    connection
                        .prepare_cached("DELETE FROM plugin_files_gone WHERE file = ?1")?
                        .execute([file])?;
                }
                Ok::<_, Error>(())
            })?;
        }
        self.count(connection)
    }

    /// The account was unlinked: every file goes, whoever still has one. Call
    /// it after [`super::lifecycle::account_unlinked`].
    pub fn empty(&self) -> io::Result<()> {
        let mut state = self.files.state();
        state.bytes.retain(|(folder, _), _| *folder != self.path);
        match fs::remove_dir_all(&self.path) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Whether the file is gone. One that is lent goes later.
    fn remove(&self, path: &Path) -> bool {
        let mut state = self.files.state();
        if state.lent.contains_key(path) {
            state.doomed.insert(path.to_owned());
            return false;
        }
        remove(path).is_ok()
    }

    fn count(&self, connection: &Connection) -> Result<(), Error> {
        let mut bytes = Vec::new();
        if ready(connection)? {
            let mut statement = connection.prepare_cached(
                "SELECT plugin, SUM(size) FROM
                 (SELECT DISTINCT plugin, file, size FROM plugin_record_files) GROUP BY plugin",
            )?;
            for row in statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))? {
                bytes.push(row?);
            }
        }
        let mut state = self.files.state();
        state.bytes.retain(|(folder, _), _| *folder != self.path);
        for (plugin, bytes) in bytes {
            state.bytes.insert((self.path.clone(), plugin), bytes);
        }
        Ok(())
    }

    /// Takes the room for what the plugin's records keep here now, inside the
    /// transaction that wrote them: another account's worker may be writing at
    /// the same time.
    pub(super) fn reserve(
        &self,
        connection: &Connection,
        plugin: &str,
        before: i64,
    ) -> Result<(), Error> {
        let after = bytes_here(connection, plugin)?;
        let mut state = self.files.state();
        let elsewhere: i64 = state
            .bytes
            .iter()
            .filter(|((folder, of), _)| of == plugin && *folder != self.path)
            .map(|(_, bytes)| bytes)
            .sum();
        if after > before && elsewhere + after > BYTES_KEPT {
            return Err(full());
        }
        let here = (self.path.clone(), plugin.to_owned());
        state.bytes.insert(here, after);
        Ok(())
    }
}

/// What the plugin's records keep in this database. A file that two of them
/// name counts once.
pub(super) fn bytes_here(connection: &Connection, plugin: &str) -> rusqlite::Result<i64> {
    connection
        .prepare_cached(
            "SELECT ifnull(SUM(size), 0) FROM
             (SELECT DISTINCT file, size FROM plugin_record_files WHERE plugin = ?1)",
        )?
        .query_row([plugin], |row| row.get(0))
}

/// Takes the files from the plugin's records and leaves the rest of them, for
/// the button on its page. [`Folder::tidy`] then frees the disk.
pub fn drop_files(connection: &Connection, plugin: &str) -> Result<(), Error> {
    if ready(connection)? {
        connection.execute(
            "DELETE FROM plugin_record_files WHERE plugin = ?1",
            [plugin],
        )?;
    }
    Ok(())
}

/// The files of a record, by the plugin's names for them.
pub(super) fn of_record(
    connection: &Connection,
    folder: &Folder,
    seq: i64,
) -> Result<Vec<(String, Kept)>, Error> {
    let mut statement = connection.prepare_cached(
        "SELECT name, file, size, mime, called FROM plugin_record_files WHERE record = ?1",
    )?;
    let files = statement.query_map([seq], |row| {
        let about = About {
            mime: row.get(3)?,
            name: row.get(4)?,
        };
        Ok((row.get(0)?, folder.lend(row.get(1)?, row.get(2)?, about)))
    })?;
    Ok(files.collect::<rusqlite::Result<_>>()?)
}

impl Staged {
    pub(super) fn get(&self, id: &str) -> Option<&Held> {
        self.blobs.get(id)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.blobs.is_empty()
    }

    pub fn folder(&self) -> &Folder {
        &self.folder
    }

    /// Whether all of them are still there. An account that opened again in
    /// between swept its folder.
    pub(super) fn are_there(&self) -> bool {
        self.blobs
            .values()
            .all(|held| self.folder.path.join(&held.file).is_file())
    }

    /// After the batch, whether it was written or not. A file that cannot be
    /// asked about stays for the sweep.
    pub(super) fn finish(mut self, connection: &Connection) {
        if self.is_empty() {
            return;
        }
        let named = |file: &str| -> rusqlite::Result<bool> {
            Ok(tables(connection)?.extended
                && connection
                    .prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM plugin_record_files WHERE file = ?1)",
                    )?
                    .query_row([file], |row| row.get(0))?)
        };
        for file in std::mem::take(&mut self.made) {
            if matches!(named(&file), Ok(false)) {
                let _ = remove(&self.folder.path.join(file));
            }
        }
        // One that was on its way out has a record again.
        for held in self.blobs.values().filter(|held| held.kept.is_some()) {
            if !matches!(named(&held.file), Ok(false)) {
                let path = self.folder.path.join(&held.file);
                self.folder.files.state().doomed.remove(&path);
            }
        }
        if let Err(error) = self.folder.count(connection) {
            log::warn!("could not count the files plugins keep: {error}");
        }
    }

    /// Links or copies a file into the folder, under a new name.
    fn add(&mut self, from: &Path, link: bool) -> io::Result<(String, i64)> {
        fs::create_dir_all(&self.folder.path)?;
        let mut id = [0; 16];
        getrandom::fill(&mut id).map_err(io::Error::other)?;
        let name = format!("{:032x}", u128::from_be_bytes(id));
        let to = self.folder.path.join(&name);
        self.made.push(name.clone());
        #[cfg(test)]
        super::tests::fuse::before_a_file()?;
        if !(link && fs::hard_link(from, &to).is_ok()) {
            let mut reader = fs::File::open(from)?;
            let mut writer = OpenOptions::new().write(true).create_new(true).open(&to)?;
            #[cfg(test)]
            super::tests::fuse::before_a_file()?;
            io::copy(&mut reader, &mut writer)?;
        }
        #[cfg(test)]
        super::tests::fuse::before_a_file()?;
        // Its row must not reach the disk before it does.
        if let Ok(file) = OpenOptions::new().write(true).open(&to) {
            let _ = file.sync_all();
        }
        let size = fs::metadata(&to)?.len();
        Ok((name, i64::try_from(size).unwrap_or(i64::MAX / 2)))
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        for file in &self.made {
            let _ = remove(&self.folder.path.join(file));
        }
    }
}

fn remove(path: &Path) -> io::Result<()> {
    #[cfg(test)]
    super::tests::fuse::before_a_file()?;
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Says nothing of the path.
fn unreadable(error: io::Error) -> Error {
    match error.kind() {
        ErrorKind::NotFound => Error::new(code::GONE, "the file is not there any more"),
        _ => Error::new(code::FAILED, "a file could not be kept"),
    }
}

fn full() -> Error {
    let mut error = Error::new(code::FULL, "the plugin's records keep too many files");
    error.0.detail = Some(json!({ "limit": BYTES_KEPT }));
    error
}

/// Writes the files of a record that was just put.
pub(super) fn hold(
    connection: &Connection,
    plugin: &str,
    record: i64,
    name: &str,
    held: &Held,
) -> rusqlite::Result<()> {
    connection
        .prepare_cached(
            "INSERT INTO plugin_record_files (record, name, plugin, file, size, mime, called)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(params![
            record,
            name,
            plugin,
            held.file,
            held.size,
            held.about.mime,
            held.about.name
        ])?;
    Ok(())
}
