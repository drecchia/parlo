//! Parlo (fork): the history of deleted and edited messages.
//!
//! Off by default. On, the archive keeps a message's earlier versions: every
//! version an edit replaced (ours too), and what someone else deleted for
//! everyone, as long as this device had received it first. A message that
//! arrived already edited or deleted has nothing earlier to keep. The rows
//! live in the archive's `message_revisions` table
//! (`crate::archive::message_history`), are written by triggers on
//! `messages`, and expire after the retention set in Settings, counted from
//! the edit or deletion. The versions are local: nothing here is ever sent,
//! forwarded, or receipted.
//!
//! This module holds what the worker and the window share: the versions as
//! the window receives them, the word diff between two of them, and the
//! window's per-account copy ([`Store`]).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::model::{ChatId, Content};

/// Days a kept version lives when Settings names none.
pub const DEFAULT_RETENTION_DAYS: u32 = 30;

/// The retention choices Settings offers besides "Never delete" and a number
/// of the person's own.
pub const RETENTION_PRESETS: [u32; 3] = [7, 30, 90];

/// The longest retention a typed number may ask for, about a hundred years:
/// further would overflow nothing, but means "never" anyway.
pub const MAX_RETENTION_DAYS: u32 = 36_500;

/// The setting as the worker takes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setting {
    /// Whether earlier versions are kept at all.
    pub enabled: bool,
    /// Days a version is kept after its edit or deletion; `None` keeps it
    /// until the history is turned off.
    pub retention_days: Option<u32>,
}

impl Setting {
    pub fn from_settings(settings: &crate::settings::Settings) -> Self {
        Self {
            enabled: settings.message_history,
            retention_days: settings
                .message_history_days
                .map(|days| days.clamp(1, MAX_RETENTION_DAYS)),
        }
    }

    /// The oldest edit or deletion time, in Unix seconds, still kept at `now`.
    pub fn cutoff(&self, now: i64) -> Option<i64> {
        self.retention_days
            .map(|days| now - i64::from(days) * 86_400)
    }
}

/// Why a version was set aside.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RevisionKind {
    /// An edit replaced it.
    Edited,
    /// Its sender deleted it for everyone. Always the last version.
    Deleted,
}

impl RevisionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Edited => "edited",
            Self::Deleted => "deleted",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "edited" => Some(Self::Edited),
            "deleted" => Some(Self::Deleted),
            _ => None,
        }
    }
}

/// One earlier version of a message.
#[derive(Clone, Debug, PartialEq)]
pub struct Revision {
    /// 1 for the first version kept, counting up.
    pub number: u32,
    pub kind: RevisionKind,
    /// The message as it was before the edit or deletion. Media keeps the
    /// file it had then, if it had one; nothing is downloaded afterwards.
    pub content: Content,
    /// When the edit or deletion arrived here, in Unix seconds.
    pub at: i64,
    /// The preview picture the message had, for a deleted photo or video.
    pub thumbnail: Option<Vec<u8>>,
}

/// The text a version shows: its body, or its media's caption.
pub fn text_of(content: &Content) -> Option<&str> {
    match content {
        Content::Text { text, .. } | Content::Interactive { text, .. } => Some(text),
        Content::Image { caption, .. }
        | Content::Video { caption, .. }
        | Content::Document { caption, .. }
        | Content::StickerPack { caption, .. } => caption.as_deref(),
        _ => None,
    }
}

/// A piece of a word diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Same(String),
    Removed(String),
    Added(String),
}

/// Splits text into words and the spaces between them, keeping both, so the
/// pieces of a diff join back into the original texts.
fn tokens(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut space = None;
    for (index, ch) in text.char_indices() {
        let is_space = ch.is_whitespace();
        if space.is_some_and(|was| was != is_space) {
            out.push(&text[start..index]);
            start = index;
        }
        space = Some(is_space);
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// The longest texts the diff compares word by word. Longer ones are
/// shown as one removal and one addition: the table below grows with the
/// product of both lengths.
const DIFF_LIMIT: usize = 4_000;

/// The word diff from `old` to `new`: what stayed, what left, what came.
/// Adjacent pieces of one kind are merged.
pub fn word_diff(old: &str, new: &str) -> Vec<Piece> {
    let a = tokens(old);
    let b = tokens(new);
    let mut pieces = Vec::new();
    if a.len().saturating_mul(b.len()) > DIFF_LIMIT * DIFF_LIMIT / 16
        || a.len() > DIFF_LIMIT
        || b.len() > DIFF_LIMIT
    {
        if !old.is_empty() {
            pieces.push(Piece::Removed(old.to_owned()));
        }
        if !new.is_empty() {
            pieces.push(Piece::Added(new.to_owned()));
        }
        return pieces;
    }
    // Longest common subsequence, filled from the end.
    let mut table = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            table[i][j] = if a[i] == b[j] {
                table[i + 1][j + 1] + 1
            } else {
                table[i + 1][j].max(table[i][j + 1])
            };
        }
    }
    let push = |pieces: &mut Vec<Piece>, piece: Piece| match (pieces.last_mut(), &piece) {
        (Some(Piece::Same(last)), Piece::Same(text))
        | (Some(Piece::Removed(last)), Piece::Removed(text))
        | (Some(Piece::Added(last)), Piece::Added(text)) => last.push_str(text),
        _ => pieces.push(piece),
    };
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            push(&mut pieces, Piece::Same(a[i].to_owned()));
            i += 1;
            j += 1;
        } else if i < a.len() && (j == b.len() || table[i + 1][j] >= table[i][j + 1]) {
            // What left reads before what came in its place.
            push(&mut pieces, Piece::Removed(a[i].to_owned()));
            i += 1;
        } else {
            push(&mut pieces, Piece::Added(b[j].to_owned()));
            j += 1;
        }
    }
    pieces
}

/// The window's copy of one account's kept versions, for the chats it has
/// loaded, and which messages show theirs. Cheap to clone, which each frame
/// does for the views.
#[derive(Clone, Default)]
pub struct Store {
    versions: Arc<HashMap<ChatId, HashMap<String, Vec<Revision>>>>,
    /// Messages whose original is open under the bubble.
    shown: Arc<HashSet<(ChatId, String)>>,
    /// The setting this account's worker was last given.
    sent: Option<Setting>,
}

impl Store {
    /// Takes the versions the worker read for some messages of `chat`. An
    /// empty list means the message has none (any more).
    pub fn apply(&mut self, chat: ChatId, entries: Vec<(String, Vec<Revision>)>) {
        let versions = Arc::make_mut(&mut self.versions);
        let shown = Arc::make_mut(&mut self.shown);
        for (id, revisions) in entries {
            if revisions.is_empty() {
                if let Some(chat_versions) = versions.get_mut(&chat) {
                    chat_versions.remove(&id);
                }
                shown.remove(&(chat.clone(), id));
            } else {
                versions
                    .entry(chat.clone())
                    .or_default()
                    .insert(id, revisions);
            }
        }
    }

    /// Forgets every version, as when the history is turned off.
    pub fn clear(&mut self) {
        self.versions = Arc::default();
        self.shown = Arc::default();
    }

    /// The kept versions of a message, oldest first.
    pub fn of(&self, chat: &str, id: &str) -> Option<&[Revision]> {
        self.versions
            .get(chat)?
            .get(id)
            .map(Vec::as_slice)
            .filter(|revisions| !revisions.is_empty())
    }

    /// The kept versions of one chat, by message id.
    pub fn chat(&self, chat: &str) -> Option<&HashMap<String, Vec<Revision>>> {
        self.versions.get(chat)
    }

    pub fn is_shown(&self, chat: &str, id: &str) -> bool {
        self.shown.contains(&(chat.to_owned(), id.to_owned()))
    }

    /// Opens or closes the original under a message that has one.
    pub fn toggle(&mut self, chat: ChatId, id: String) {
        if self.of(&chat, &id).is_none() {
            return;
        }
        let key = (chat, id);
        let shown = Arc::make_mut(&mut self.shown);
        if !shown.remove(&key) {
            shown.insert(key);
        }
    }

    /// The setting to send this account's worker, when it differs from the
    /// one it was last given.
    pub fn due(&mut self, wanted: Setting) -> Option<Setting> {
        if self.sent == Some(wanted) {
            return None;
        }
        self.sent = Some(wanted);
        if !wanted.enabled {
            self.clear();
        }
        Some(wanted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(pieces: &[Piece], keep: fn(&Piece) -> Option<&str>) -> String {
        pieces.iter().filter_map(keep).collect()
    }

    fn old_side(piece: &Piece) -> Option<&str> {
        match piece {
            Piece::Same(text) | Piece::Removed(text) => Some(text),
            Piece::Added(_) => None,
        }
    }

    fn new_side(piece: &Piece) -> Option<&str> {
        match piece {
            Piece::Same(text) | Piece::Added(text) => Some(text),
            Piece::Removed(_) => None,
        }
    }

    #[test]
    fn a_word_diff_marks_the_changed_words_and_rebuilds_both_texts() {
        let old = "see you at five today";
        let new = "see you at six today, ok";
        let pieces = word_diff(old, new);
        assert_eq!(joined(&pieces, old_side), old);
        assert_eq!(joined(&pieces, new_side), new);
        assert_eq!(pieces[0], Piece::Same("see you at ".into()));
        assert_eq!(pieces[1], Piece::Removed("five".into()));
        assert!(matches!(&pieces[2], Piece::Added(text) if text.starts_with("six")));
    }

    #[test]
    fn identical_and_empty_texts_diff_cleanly() {
        assert_eq!(word_diff("same", "same"), vec![Piece::Same("same".into())]);
        assert_eq!(word_diff("", "new"), vec![Piece::Added("new".into())]);
        assert_eq!(word_diff("old", ""), vec![Piece::Removed("old".into())]);
        assert!(word_diff("", "").is_empty());
    }

    #[test]
    fn a_huge_text_falls_back_to_one_removal_and_one_addition() {
        let old = "a ".repeat(9_000);
        let new = "b ".repeat(9_000);
        let pieces = word_diff(&old, &new);
        assert_eq!(pieces, vec![Piece::Removed(old), Piece::Added(new)]);
    }

    #[test]
    fn the_cutoff_follows_the_retention() {
        let mut setting = Setting {
            enabled: true,
            retention_days: Some(30),
        };
        assert_eq!(setting.cutoff(100 * 86_400), Some(70 * 86_400));
        setting.retention_days = None;
        assert_eq!(setting.cutoff(100 * 86_400), None);
    }

    #[test]
    fn the_store_sends_a_setting_once_and_forgets_versions_when_off() {
        let mut store = Store::default();
        let on = Setting {
            enabled: true,
            retention_days: Some(30),
        };
        assert_eq!(store.due(on), Some(on));
        assert_eq!(store.due(on), None);
        store.apply(
            "chat".into(),
            vec![(
                "m".into(),
                vec![Revision {
                    number: 1,
                    kind: RevisionKind::Edited,
                    content: Content::text("before"),
                    at: 1,
                    thumbnail: None,
                }],
            )],
        );
        store.toggle("chat".into(), "m".into());
        assert!(store.is_shown("chat", "m"));
        store.toggle("chat".into(), "m".into());
        assert!(!store.is_shown("chat", "m"));
        // A message without versions never opens.
        store.toggle("chat".into(), "other".into());
        assert!(!store.is_shown("chat", "other"));
        store.toggle("chat".into(), "m".into());
        let off = Setting {
            enabled: false,
            ..on
        };
        assert_eq!(store.due(off), Some(off));
        assert!(store.of("chat", "m").is_none());
        assert!(!store.is_shown("chat", "m"));
    }

    #[test]
    fn an_empty_list_removes_a_message_and_closes_it() {
        let mut store = Store::default();
        let revision = Revision {
            number: 1,
            kind: RevisionKind::Deleted,
            content: Content::text("gone"),
            at: 1,
            thumbnail: None,
        };
        store.apply("c".into(), vec![("m".into(), vec![revision])]);
        store.toggle("c".into(), "m".into());
        store.apply("c".into(), vec![("m".into(), Vec::new())]);
        assert!(store.of("c", "m").is_none());
        assert!(!store.is_shown("c", "m"));
    }
}
