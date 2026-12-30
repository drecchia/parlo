//! The files of deleted messages, in a folder of the log's own until every
//! plugin answered for them.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::step;

/// Most the files of entries that wait take together. Past it an entry comes
/// without its file.
pub const BYTES: u64 = 512 * 1024 * 1024;

pub struct Files {
    folder: PathBuf,
    cache: PathBuf,
}

impl Files {
    pub fn new(folder: PathBuf, cache: PathBuf) -> Self {
        Self { folder, cache }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }

    /// Makes a second name for a cached file, before the cache drops the first.
    /// The user's own files, outside the cache, are copied: they may be written
    /// to later. Taking it again after a crash finds what is there.
    pub fn take(&self, seq: i64, file: &Path) -> io::Result<String> {
        let name = match extension(file) {
            Some(extension) => format!("{seq}.{extension}"),
            None => format!("{seq}"),
        };
        let own = self.path(&name);
        if own.is_file() {
            return Ok(name);
        }
        let size = fs::metadata(file)?.len();
        if self.used()?.saturating_add(size) > BYTES {
            return Err(io::Error::other("the change log keeps too many files"));
        }
        fs::create_dir_all(&self.folder)?;
        let cached = self
            .cache
            .canonicalize()
            .and_then(|cache| Ok(file.canonicalize()?.starts_with(cache)))
            .unwrap_or(false);
        if !cached || fs::hard_link(file, &own).is_err() {
            let part = self.path(&format!("{seq}.part"));
            fs::copy(file, &part)?;
            // The row that names it is on the disk before the cache's copy
            // goes, and so must this be.
            fs::OpenOptions::new().write(true).open(&part)?.sync_all()?;
            fs::rename(&part, &own)?;
        }
        step();
        Ok(name)
    }

    /// Writes the preview picture out.
    pub fn preview(&self, seq: i64, bytes: &[u8]) -> io::Result<PathBuf> {
        let own = self.path(&preview_name(seq));
        if fs::metadata(&own).is_ok_and(|file| file.len() == bytes.len() as u64) {
            return Ok(own);
        }
        fs::create_dir_all(&self.folder)?;
        fs::write(&own, bytes)?;
        step();
        Ok(own)
    }

    /// Deletes what no entry names any more.
    pub fn sweep(&self, kept: &HashSet<String>) {
        for entry in fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let name = entry.file_name();
            if name.to_str().is_some_and(|name| kept.contains(name)) {
                continue;
            }
            if let Err(error) = fs::remove_file(entry.path()) {
                // Open in a viewer, say: the next sweep has it.
                log::warn!("could not remove a file of the change log: {error}");
            }
            step();
        }
    }

    fn used(&self) -> io::Result<u64> {
        match fs::read_dir(&self.folder) {
            Ok(entries) => entries
                .map(|entry| Ok(entry?.metadata()?.len()))
                .sum::<io::Result<u64>>(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(error),
        }
    }
}

pub fn preview_name(seq: i64) -> String {
    format!("{seq}-preview.jpg")
}

/// What opens the file goes by it. It came with the message, so only a plain
/// one is taken over.
fn extension(file: &Path) -> Option<&str> {
    file.extension()
        .and_then(OsStr::to_str)
        .filter(|extension| {
            extension.len() <= 8 && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
        // The name of a copy that was cut short.
        .filter(|extension| !extension.eq_ignore_ascii_case("part"))
}
