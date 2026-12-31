//! What an entry of the change log becomes, where it is kept, and for how
//! long.
//!
//! A version belongs to its message, so the host removes it with the
//! message and moves it with a merged chat. Its key starts with the time, so
//! a listing across every message comes oldest first and an expiry reads
//! only what it deletes. The rest of the key is the entry's place in the
//! log: the same entry always gives the same key.

use parlo_plugin_types::Content;

use crate::content::is_version;
use crate::{Revision, RevisionKind, Setting, text_of};

/// Where every version's key starts.
pub const PREFIX: &str = "v/";

/// A change of a stored message, as the log tells it.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// The entry's place in the account's log.
    pub seq: u64,
    /// When it arrived here.
    pub at: i64,
    pub from_me: bool,
    pub previous: Content,
    /// The message now; `None` when it was deleted for everyone.
    pub current: Option<Content>,
}

fn time_key(at: i64) -> String {
    format!("{PREFIX}{:012}/", at.max(0))
}

pub fn key(at: i64, seq: u64) -> String {
    format!("{}{seq:020}", time_key(at))
}

/// The key of a version the branch kept, which has a number but no place
/// in a log.
pub fn legacy_key(at: i64, number: u32) -> String {
    format!("{}legacy-{number:010}", time_key(at))
}

/// The version `change` leaves behind and its key, or `None` when there is
/// nothing to keep. `kept` is what the message has already.
///
/// - An edit keeps the text or caption it replaced, whoever edited it. A
///   change that leaves the text alone is not a version.
/// - A deletion for everyone keeps the whole message, but only someone
///   else's: our own deletions are ours to make.
/// - An entry seen before, or older than the retention, keeps nothing.
pub fn revision_of<'a>(
    change: &Change,
    kept: impl IntoIterator<Item = (&'a str, &'a Revision)>,
    setting: Setting,
    now: i64,
) -> Option<(String, Revision)> {
    if !setting.enabled || setting.cutoff(now).is_some_and(|cutoff| change.at < cutoff) {
        return None;
    }
    let key = key(change.at, change.seq);
    let mut number = 1;
    for (known, revision) in kept {
        if known == key {
            return None;
        }
        number = number.max(revision.number.saturating_add(1));
    }
    if !is_version(&change.previous) {
        return None;
    }
    let kind = match &change.current {
        None if change.from_me => return None,
        None => RevisionKind::Deleted,
        Some(current) => {
            let text = |content| text_of(content).unwrap_or_default();
            if !is_version(current) || text(&change.previous) == text(current) {
                return None;
            }
            RevisionKind::Edited
        }
    };
    let revision = Revision {
        number,
        kind,
        content: change.previous.clone(),
        at: change.at,
    };
    Some((key, revision))
}

/// How many of `keys`, listed oldest first from [`PREFIX`], are to be
/// deleted, counted from the first: all of them while the history is off.
/// When it is every key of a page, the next page is read too.
pub fn expired<'a>(setting: Setting, now: i64, keys: impl IntoIterator<Item = &'a str>) -> usize {
    let keys = keys.into_iter();
    if !setting.enabled {
        return keys.count();
    }
    let Some(cutoff) = setting.cutoff(now) else {
        return 0;
    };
    let cutoff = time_key(cutoff);
    keys.take_while(|key| *key < cutoff.as_str()).count()
}

/// Makes the numbers of a message's versions, oldest first, go up. They do
/// already, unless versions of the branch were filed below newer ones. Says
/// for each whether it changed.
pub fn renumber<'a>(kept: impl IntoIterator<Item = &'a mut Revision>) -> Vec<bool> {
    let mut last = 0;
    kept.into_iter()
        .map(|revision| {
            let changes = revision.number <= last;
            if changes {
                revision.number = last + 1;
            }
            last = revision.number;
            changes
        })
        .collect()
}

#[cfg(test)]
mod tests;
