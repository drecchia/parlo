//! What the message-history plugin decides, apart from the host's API.
//!
//! Off by default. On, a message's earlier versions are kept: every version
//! an edit replaced (ours too), and what someone else deleted for everyone.
//! The versions are local: nothing here is ever sent.
//!
//! Names follow `src/message_history.rs` of the branch; see `PARITY.md`.
//! Times are Unix seconds, as there; the contract's milliseconds stop where a
//! delivery comes in and a label goes out.

pub mod content;
pub mod diff;
mod host;
mod plugin;
pub mod record;
mod turns;
pub mod view;

use parlo_plugin_types::Content;
use serde::{Deserialize, Serialize};

pub use content::text_of;
pub use diff::{Piece, word_diff};
pub use host::{Host, HostCall};
pub use plugin::Plugin;

/// Days a kept version lives when the settings name none.
pub const DEFAULT_RETENTION_DAYS: u32 = 30;

/// About a hundred years: further means "never" anyway.
pub const MAX_RETENTION_DAYS: u32 = 36_500;

/// How often versions past their retention are deleted, in seconds.
pub const EXPIRY_INTERVAL: i64 = 86_400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setting {
    pub enabled: bool,
    /// Days a version is kept after its edit or deletion; `None` keeps it
    /// until the history is turned off.
    pub retention_days: Option<u32>,
    /// When the history was last turned off: nothing from before is kept.
    pub off: Option<i64>,
}

impl Setting {
    /// From the settings `enabled`, `retention` and `days`, which counts only
    /// for the choice `other`.
    pub fn read(enabled: bool, retention: &str, days: Option<i64>) -> Self {
        let typed = || {
            days.and_then(|days| u32::try_from(days).ok())
                .unwrap_or(DEFAULT_RETENTION_DAYS)
        };
        let retention_days = match retention {
            "never" => None,
            "other" => Some(typed()),
            preset => Some(preset.parse().unwrap_or(DEFAULT_RETENTION_DAYS)),
        };
        Self {
            enabled,
            retention_days,
            off: None,
        }
    }

    /// The oldest edit or deletion time still kept at `now`. A number out of
    /// range is brought into it.
    pub fn cutoff(&self, now: i64) -> Option<i64> {
        self.retention_days
            .map(|days| now - i64::from(days.clamp(1, MAX_RETENTION_DAYS)) * 86_400)
            .max(self.off)
    }
}

/// Why a version was set aside.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RevisionKind {
    /// An edit replaced it.
    Edited,
    /// Its sender deleted it for everyone. Always the last version.
    Deleted,
}

/// One earlier version of a message, as its record holds it. The files of a
/// deleted one are the record's blobs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Revision {
    /// 1 for the first version kept, counting up. The order to show.
    pub number: u32,
    pub kind: RevisionKind,
    /// The message as it was, so it can be drawn as it was.
    pub content: Content,
    /// When the edit or deletion arrived here.
    pub at: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cutoff_follows_the_retention() {
        let mut setting = Setting {
            enabled: true,
            retention_days: Some(30),
            off: None,
        };
        assert_eq!(setting.cutoff(100 * 86_400), Some(70 * 86_400));
        setting.retention_days = None;
        assert_eq!(setting.cutoff(100 * 86_400), None);
        // A number out of range must not delete everything.
        setting.retention_days = Some(0);
        assert_eq!(setting.cutoff(100 * 86_400), Some(99 * 86_400));
        // Turning the history off counts when it is later.
        setting.off = Some(5);
        assert_eq!(setting.cutoff(100 * 86_400), Some(99 * 86_400));
        setting.retention_days = None;
        assert_eq!(setting.cutoff(100 * 86_400), Some(5));
    }

    #[test]
    fn the_days_count_only_for_the_choice_that_asks_for_them() {
        let days = |retention, days| Setting::read(true, retention, days).retention_days;
        assert_eq!(days("7", Some(45)), Some(7));
        assert_eq!(days("90", None), Some(90));
        assert_eq!(days("never", Some(45)), None);
        assert_eq!(days("other", Some(45)), Some(45));
        assert_eq!(days("other", None), Some(DEFAULT_RETENTION_DAYS));
        assert_eq!(days("", None), Some(DEFAULT_RETENTION_DAYS));
    }
}
