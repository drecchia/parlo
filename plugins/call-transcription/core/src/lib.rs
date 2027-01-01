//! What the call-transcription plugin decides, apart from the host's API.
//!
//! Two switches, both off by default. With recording on, a call's two sides
//! are written as Ogg Opus into a folder the user chose, as the call goes on.
//! With transcription on too, the recording goes to a provider once the call
//! is over, in parts of ten minutes; without it, nothing leaves this computer.
//!
//! - [`sound`]: the two sides on one clock;
//! - [`ogg_opus`]: the file, and the parts it is cut into;
//! - [`store`]: the folder, each call's `.json` and `.md`;
//! - [`view`]: the bands, the menu and the list of a chat's calls;
//! - [`Plugin`]: what each delivery does.
//!
//! Names follow `src/call_transcription/` of the branch; see `PARITY.md`.
//! Only voice is recorded, never video.

mod host;
pub mod ogg_opus;
mod plugin;
pub mod sound;
pub mod store;
pub mod texts;
mod turns;
pub mod view;

use parlo_plugin_types::Label;
use serde::{Deserialize, Serialize};

pub use host::{Host, HostCall, Sink, Source};
pub use plugin::{Plugin, Work};

/// How long one part of a recording lasts. Ten minutes of Opus is about two
/// megabytes, far under the 25 MB providers accept, and is transcribed well
/// within the request's time limit.
pub const PART_SECONDS: u64 = 10 * 60;

/// How long one part may take: usually well under a minute, but a busy
/// provider can be slow.
pub const TIMEOUT_MS: u64 = 300_000;

/// The model asked for when none was typed.
pub const DEFAULT_MODEL: &str = "whisper-1";

/// How the two sides are laid out in the recording.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Channels {
    /// Both sides mixed into one channel: what every provider takes.
    #[default]
    Mono,
    /// Our side on the left, the others on the right.
    Stereo,
}

impl Channels {
    /// From the setting `channels`.
    pub fn read(setting: &str) -> Self {
        match setting {
            "stereo" => Self::Stereo,
            _ => Self::Mono,
        }
    }
}

/// Where a call's transcription stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    /// The call is still being recorded.
    Recording,
    /// Recorded with transcription off: the audio only.
    Recorded,
    /// The parts are with the provider.
    Transcribing,
    Done,
    Failed,
}

impl State {
    /// Whether a crash or a quit cut its work off, when nothing goes on now.
    pub fn is_unfinished(self) -> bool {
        matches!(self, Self::Recording | Self::Transcribing)
    }
}

/// One recorded call, as its record holds it. The files are the user's: they
/// stay when the record goes with its chat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Record {
    /// When the call began, Unix seconds, as in its `.json`.
    pub began: i64,
    #[serde(default)]
    pub from_me: bool,
    pub state: State,
    /// The folder its files are in, as the host calls it.
    pub root: String,
    /// The files' common path in it, without what follows the first dot.
    pub stem: String,
    /// The recordings, in order: a second one began when the plugin failed
    /// during the call.
    pub audio: Vec<String>,
    /// All of them together, once the call is over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Why the last try failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Label>,
    /// The parts transcribed so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<Parts>,
    /// Nothing is left to do but its band, which an instance that ends right
    /// here leaves to the next.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undrawn: bool,
}

/// The texts of a recording's first parts, so that a crash or a failure does
/// not have them transcribed, and paid for, again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parts {
    /// Another one is asked from the start.
    pub provider: String,
    pub model: String,
    pub texts: Vec<String>,
}

impl Parts {
    /// The whole transcript. A part where nobody spoke has no text.
    pub fn joined(&self) -> String {
        let texts = self.texts.iter().map(|text| text.trim());
        let heard: Vec<_> = texts.filter(|text| !text.is_empty()).collect();
        heard.join("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_where_nobody_spoke_leaves_no_gap() {
        let parts = |texts: &[&str]| Parts {
            provider: "p".into(),
            model: "m".into(),
            texts: texts.iter().map(|text| (*text).to_owned()).collect(),
        };
        assert_eq!(parts(&["One ", " ", "", "two."]).joined(), "One\n\ntwo.");
        assert_eq!(parts(&["", ""]).joined(), "");
    }

    #[test]
    fn mono_unless_stereo_was_chosen() {
        assert_eq!(Channels::read("stereo"), Channels::Stereo);
        assert_eq!(Channels::read("mono"), Channels::Mono);
        assert_eq!(Channels::read(""), Channels::Mono);
    }
}
