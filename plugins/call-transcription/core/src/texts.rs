//! The strings the plugin shows, in English. `i18n/` translates them.

use parlo_plugin_types::{Error, Label, code};

pub const TITLE: &str = "Call transcript";
pub const UNDER_WAY: &str = "Transcribing…";
pub const NOT_TRANSCRIBED: &str = "Not transcribed";
pub const TRANSCRIBE: &str = "Transcribe";
pub const TRY_AGAIN: &str = "Try again";
pub const OPEN: &str = "Open transcript";
pub const NOBODY: &str = "Nobody was heard on the recording.";

pub const RECORDING: &str = "Recording for transcription";
pub const PAUSED: &str = "Recording paused";
pub const PAUSE: &str = "Pause";
pub const RESUME: &str = "Resume";

pub const RECORDED: &str = "Recorded calls";
pub const LOADING: &str = "Loading…";
pub const NONE_YET: &str = "No recorded calls with this chat yet.";
pub const NEWEST: &str = "Only the newest {count} calls are shown. The others are in the folder.";
pub const SAVE: &str = "Save a copy";
pub const SAVE_PART: &str = "Save a copy of part {number}";
pub const STILL_RECORDING: &str = "Recording";
pub const NO_TRANSCRIPT: &str = "No transcript";
pub const FAILED: &str = "The transcription failed.";

pub const NOTHING: &str = "Nothing was recorded";
pub const NO_FOLDER: &str = "The folder for recordings can't be used. Choose another in Settings.";
pub const NOT_WRITTEN: &str = "The recording could not be written to its folder";
pub const NO_RECORDING: &str = "The recording is no longer in its folder";
pub const NOT_READ: &str = "The recording could not be read";
pub const NOT_SAVED: &str = "The transcript could not be saved in the folder";
pub const NO_FILE: &str = "The transcript is no longer in its folder";
pub const NO_PROVIDER: &str =
    "No provider is chosen for call transcription. Choose one in Settings.";
pub const PROVIDER_REMOVED: &str = "This provider was removed. Choose another in Settings.";
pub const NO_KEY: &str = "No API key is saved for this provider. Add it in Settings > Providers.";
pub const KEY_ELSEWHERE: &str = "The provider's endpoint changed after its API key was saved. Enter the key again in Settings > Providers.";
pub const KEYRING_LOCKED: &str = "Could not read the OS keyring. Unlock it and try again.";

/// Why a request to the provider failed. A code without a text of its own
/// shows the host's message, which reads in English unless `i18n/` has it.
pub fn reason(error: &Error) -> Label {
    match error.code.as_str() {
        code::PROVIDER_UNKNOWN => PROVIDER_REMOVED.into(),
        code::NO_KEY => NO_KEY.into(),
        code::KEY_OTHER_ORIGIN => KEY_ELSEWHERE.into(),
        code::KEYRING_UNAVAILABLE => KEYRING_LOCKED.into(),
        _ => match error.message.trim() {
            "" => FAILED.into(),
            message => message.into(),
        },
    }
}

/// A reason as the call's `.json` has it, which is in English.
pub fn english(label: &Label) -> String {
    match label {
        Label::Text(text) => text.clone(),
        Label::Verbatim { verbatim } => verbatim.clone(),
        Label::Key { key, .. } => key.clone(),
    }
}
