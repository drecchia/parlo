//! The blob ids a plugin's instances were given: an id is no path, and good for
//! one instance until it ends, or for all of them until it is taken back.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::plugins::data::blobs::{About, Kept};
use crate::plugins::types::MessageRef;

/// What an id stands for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Blob {
    /// The file of a message. Where it is, and whether the plugin may still
    /// have it, is asked again each time it is used.
    Message(MessageRef),
    /// The file of a record it read.
    Kept(Kept),
    /// A file of Parlo's that nobody writes to again.
    File { path: PathBuf, about: About },
    /// A file in a folder the user granted, which others may write to.
    Users { path: PathBuf, about: About },
    /// What a plugin made.
    Made { made: Arc<Made>, about: About },
}

/// A file made of a plugin's bytes. It goes with the last who names it.
#[derive(Debug)]
pub struct Made {
    path: PathBuf,
    size: AtomicU64,
    /// Of all the plugin made and still has.
    all: Arc<AtomicU64>,
}

impl Made {
    /// The place of a new file. `all` counts those of the plugin.
    pub fn new(folder: &Path, all: Arc<AtomicU64>) -> std::io::Result<Self> {
        static LAST: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(folder)?;
        let number = LAST.fetch_add(1, Ordering::Relaxed);
        Ok(Self {
            path: folder.join(format!("{}-{number}", std::process::id())),
            size: AtomicU64::new(0),
            all,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn size(&self) -> u64 {
        self.size.load(Ordering::Relaxed)
    }

    /// Answers how much the plugin has with this.
    pub fn grow(&self, bytes: u64) -> u64 {
        self.size.fetch_add(bytes, Ordering::Relaxed);
        self.all.fetch_add(bytes, Ordering::Relaxed) + bytes
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        self.all.fetch_sub(self.size(), Ordering::Relaxed);
        // The next start takes one that is still open.
        let _ = std::fs::remove_file(&self.path);
    }
}

impl PartialEq for Made {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
    }
}

impl Eq for Made {}

impl Hash for Made {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.path.hash(state);
    }
}

/// Of one plugin.
#[derive(Debug, Default)]
pub struct Blobs(Mutex<State>, Arc<AtomicU64>);

#[derive(Debug, Default)]
struct State {
    given: HashMap<String, (u64, Blob)>,
    ids: HashMap<(u64, Blob), String>,
    last: u64,
}

/// In place of an instance: every one. The runtime counts them from zero.
const ANY: u64 = u64::MAX;

impl State {
    fn give(&mut self, instance: u64, blob: Blob) -> String {
        let given = (instance, blob);
        // One for every instance is taken back by its id, so it is its own.
        if instance != ANY
            && let Some(id) = self.ids.get(&given)
        {
            return id.clone();
        }
        let id = format!("blob-{}", self.last);
        self.last += 1;
        self.given.insert(id.clone(), given.clone());
        if instance != ANY {
            self.ids.insert(given, id.clone());
        }
        id
    }
}

impl Blobs {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The id for this instance: the same one each time.
    pub fn give(&self, instance: u64, blob: Blob) -> String {
        self.state().give(instance, blob)
    }

    /// Bytes of the files the plugin made that are still there.
    pub fn made_bytes(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.1)
    }

    /// An id that every instance can use until [`Self::take_back`], for a
    /// delivery that may be given to more than one.
    pub fn give_file(&self, path: PathBuf, about: About) -> String {
        self.state().give(ANY, Blob::File { path, about })
    }

    pub fn take_back(&self, id: &str) {
        self.state().given.remove(id);
    }

    pub fn get(&self, instance: u64, id: &str) -> Option<Blob> {
        let state = self.state();
        let (of, blob) = state.given.get(id)?;
        (*of == instance || *of == ANY).then(|| blob.clone())
    }

    /// Where the file is, but for a message's, which its worker knows.
    pub fn path(&self, instance: u64, id: &str) -> Option<PathBuf> {
        match self.get(instance, id)? {
            Blob::Message(_) => None,
            Blob::Kept(kept) => Some(kept.path()),
            Blob::File { path, .. } | Blob::Users { path, .. } => Some(path),
            Blob::Made { made, .. } => Some(made.path().to_owned()),
        }
    }

    /// Its ids are good no more, and the files that only it kept go.
    pub fn ended(&self, instance: u64) {
        let mut state = self.state();
        state.given.retain(|_, (of, _)| *of != instance);
        state.ids.retain(|(of, _), _| *of != instance);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_for_every_instance_is_there_until_it_is_taken_back() {
        let blobs = Blobs::default();
        let path = PathBuf::from("photo.jpg");
        let id = blobs.give_file(path.clone(), About::default());
        // Two deliveries of one file each take back their own.
        let other = blobs.give_file(path.clone(), About::default());
        blobs.ended(1);
        assert_eq!(blobs.path(1, &id), Some(path.clone()));
        assert_eq!(blobs.path(2, &id), Some(path));
        blobs.take_back(&id);
        assert_eq!(blobs.get(2, &id), None);
        assert!(blobs.get(2, &other).is_some());
    }
}
