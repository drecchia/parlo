//! What is not known of the settings that were saved: the values that do not
//! read, each by itself, and all of them while the database does not answer.

use std::collections::HashSet;
use std::hash::Hash;

/// Of the app's settings, or of the chats of an account.
pub(super) struct Gaps<K> {
    /// The database did not answer, or was not asked yet.
    all: bool,
    /// What was saved since, which is in memory.
    since: HashSet<K>,
    /// Its value is no JSON. Only to save another one helps.
    damaged: HashSet<K>,
    /// It is on its way to be read again.
    queued: bool,
    /// The log says that it could not be read.
    told: bool,
}

impl<K: Eq + Hash + Clone> Gaps<K> {
    pub(super) fn new(all: bool) -> Self {
        Self {
            all,
            since: HashSet::new(),
            damaged: HashSet::new(),
            queued: false,
            told: false,
        }
    }

    /// Whether the database has to answer first.
    pub(super) fn is_all(&self) -> bool {
        self.all
    }

    pub(super) fn is_none(&self) -> bool {
        !self.all && self.damaged.is_empty()
    }

    pub(super) fn has(&self, key: &K) -> bool {
        self.damaged.contains(key) || self.is_lost(key)
    }

    /// Whether there may be a value nobody has seen, which another one would
    /// take the place of.
    pub(super) fn is_lost(&self, key: &K) -> bool {
        self.all && !self.since.contains(key)
    }

    /// It was saved, so it is known. In memory first.
    pub(super) fn saved(&mut self, key: K) {
        self.damaged.remove(&key);
        if self.all {
            self.since.insert(key);
        }
    }

    /// Everything was read but these, after what was read is in memory. Whether
    /// that ends a failure, and which of these are new.
    pub(super) fn were_read(&mut self, damaged: HashSet<K>) -> (bool, Vec<K>) {
        let new = damaged.difference(&self.damaged).cloned().collect();
        let before = std::mem::replace(self, Self::new(false));
        self.damaged = damaged;
        (before.all, new)
    }

    /// The database did not answer. Whether the log has to say so.
    pub(super) fn failed(&mut self) -> bool {
        self.all = true;
        !std::mem::replace(&mut self.told, true)
    }

    /// Whether to have it read again: one is enough at a time.
    pub(super) fn queue(&mut self) -> bool {
        self.all && !std::mem::replace(&mut self.queued, true)
    }

    /// Now it is.
    pub(super) fn reads(&mut self) {
        self.queued = false;
    }

    pub(super) fn forget(&mut self, gone: impl Fn(&K) -> bool) {
        self.damaged.retain(|key| !gone(key));
        self.since.retain(|key| !gone(key));
    }
}
