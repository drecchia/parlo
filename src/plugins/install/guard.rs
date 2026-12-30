//! Remembers across a crash of Parlo which plugins were running.
//!
//! `running` holds one mark per plugin, set while Parlo is inside code that
//! could take it down for that plugin. The marks are not flushed to the disk:
//! what a process wrote outlives the process, and only a loss of power, which
//! no plugin causes, loses it.
//!
//! The first line counts the starts in a row that ended before
//! [`Guard::settled`], for a crash that no mark explains.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::disk::patiently;

/// Starts in a row that ended early, after which plugins stay off.
const EARLY_ENDS: u32 = 2;

/// What the last run left.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Left {
    /// The plugins that were running when Parlo went down.
    pub running: Vec<String>,
    /// The starts in a row that ended early, that one included.
    early: u32,
}

impl Left {
    /// Reads what is there. A line that makes no sense says nothing.
    pub fn read(path: &Path) -> Self {
        let Ok(bytes) = patiently(|| std::fs::read(path)) else {
            return Self::default();
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut lines = text.lines();
        let early = lines
            .next()
            .and_then(|line| line.chars().next()?.to_digit(10))
            .unwrap_or(0);
        Self {
            running: lines
                .filter_map(|line| line.strip_prefix("1 "))
                .map(str::to_owned)
                .collect(),
            early,
        }
    }

    /// Whether plugins should stay off this time. A crash with a plugin to
    /// blame is answered by turning that one off.
    pub fn crash_loop(&self) -> bool {
        self.running.is_empty() && self.early >= EARLY_ENDS
    }
}

/// Writes the marks of this run. There is no file until a plugin is on.
#[derive(Debug)]
pub struct Guard {
    path: PathBuf,
    open: Mutex<Open>,
}

#[derive(Debug, Default)]
struct Open {
    /// The starts in a row that ended early, if this one ends now.
    early: u32,
    file: Option<Arc<File>>,
    /// Where the next mark goes.
    end: u64,
    marks: Vec<(String, Mark)>,
}

impl Guard {
    /// For the run after the one that left `left`. The caller removed its file.
    pub fn new(path: PathBuf, left: &Left) -> Self {
        let early = if left.running.is_empty() {
            left.early
        } else {
            0
        };
        Self {
            path,
            open: Mutex::new(Open {
                early: (early + 1).min(EARLY_ENDS),
                ..Open::default()
            }),
        }
    }

    /// The mark of a plugin that is about to be on.
    pub fn mark(&self, plugin: &str) -> io::Result<Mark> {
        let mut open = lock(&self.open);
        if let Some((_, mark)) = open.marks.iter().find(|(id, _)| id == plugin) {
            return Ok(mark.clone());
        }
        let file = match &open.file {
            Some(file) => Arc::clone(file),
            None => {
                let header = format!("{} early ends\n", open.early);
                patiently(|| fastframe_file::write_private(&self.path, &header))?;
                let file = patiently(|| OpenOptions::new().write(true).open(&self.path))?;
                let file = Arc::new(file);
                open.end = header.len() as u64;
                open.file = Some(Arc::clone(&file));
                file
            }
        };
        let line = format!("0 {plugin}\n");
        write_at(&file, line.as_bytes(), open.end)?;
        let mark = Mark(Arc::new(Marked {
            file,
            at: open.end,
            inside: Mutex::new(0),
        }));
        open.end += line.len() as u64;
        open.marks.push((plugin.to_owned(), mark.clone()));
        Ok(mark)
    }

    /// Parlo has run long enough that a crash from now on is not one of its
    /// start.
    pub fn settled(&self) {
        let mut open = lock(&self.open);
        open.early = 0;
        if let Some(file) = &open.file {
            report(write_at(file, b"0", 0));
        }
    }

    /// Parlo is closing on purpose. A plugin that is still running then is
    /// ended with it, and did nothing wrong.
    pub fn close(&self) {
        self.settled();
        let open = lock(&self.open);
        // Held, so that no mark is written after.
        let marks: Vec<_> = open
            .marks
            .iter()
            .map(|(_, mark)| lock(&mark.0.inside))
            .collect();
        if let Some(file) = &open.file {
            for (_, mark) in &open.marks {
                report(write_at(file, b"0", mark.0.at));
            }
        }
        // Closed for good: a count that never comes back to nothing.
        for mut inside in marks {
            *inside += 1;
        }
    }
}

/// One plugin's mark. Cheap to clone, and to set: one byte.
#[derive(Clone, Debug)]
pub struct Mark(Arc<Marked>);

#[derive(Debug)]
struct Marked {
    file: Arc<File>,
    at: u64,
    /// How many threads are inside.
    inside: Mutex<u32>,
}

impl Mark {
    /// Marks the plugin as running until the answer is dropped. Around each
    /// turn of its code, its compilation and its instantiation, and not while
    /// it waits: a plugin that only waited would be blamed for any crash.
    pub fn enter(&self) -> Inside<'_> {
        let mut inside = lock(&self.0.inside);
        *inside += 1;
        if *inside == 1 {
            report(write_at(&self.0.file, b"1", self.0.at));
        }
        Inside(&self.0)
    }
}

#[derive(Debug)]
#[must_use = "the plugin is marked only while this lives"]
pub struct Inside<'a>(&'a Marked);

impl Drop for Inside<'_> {
    fn drop(&mut self) {
        let mut inside = lock(&self.0.inside);
        *inside -= 1;
        if *inside == 0 {
            report(write_at(&self.0.file, b"0", self.0.at));
        }
    }
}

/// A count and a position are whole whatever a panic interrupted.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Without a mark the plugin still runs; only a crash would not name it.
fn report(result: io::Result<()>) {
    if let Err(error) = result {
        log::warn!("cannot mark which plugin is running: {error}");
    }
}

#[cfg(unix)]
fn write_at(file: &File, bytes: &[u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, bytes, at)
}

#[cfg(windows)]
fn write_at(file: &File, mut bytes: &[u8], mut at: u64) -> io::Result<()> {
    while !bytes.is_empty() {
        let written = std::os::windows::fs::FileExt::seek_write(file, bytes, at)?;
        if written == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        bytes = &bytes[written..];
        at += written as u64;
    }
    Ok(())
}
