//! The strings the plugin shows, in English. `i18n/` translates them.

use parlo_plugin_types::{Error, Label, code};

pub const TITLE: &str = "Transcription";
pub const UNDER_WAY: &str = "Transcribing…";
pub const TRY_AGAIN: &str = "Try again";
pub const TRANSCRIBE: &str = "Transcribe";
pub const CUT: &str = "The transcript is too long to show whole here.";

pub const NOT_CONFIGURED: &str = "Choose a provider for transcription in Settings.";
pub const PROVIDER_REMOVED: &str = "This provider was removed. Choose another in Settings.";
pub const NO_KEY: &str = "No API key is saved for this provider. Add it in Settings > Providers.";
pub const KEY_ELSEWHERE: &str = "The provider's endpoint changed after its API key was saved. Enter the key again in Settings > Providers.";
pub const KEYRING_LOCKED: &str = "Could not read the OS keyring. Unlock it and try again.";
pub const DOWNLOAD_FAILED: &str = "Could not download the voice message";
pub const NOT_UNDERSTOOD: &str = "The transcription response was not understood";
pub const EMPTY: &str = "The transcription came back empty";
pub const FAILED: &str = "Transcription request failed";
pub const INTERRUPTED: &str = "The transcription was interrupted.";
pub const WAIT_SECONDS: &str = "The provider asks to wait {seconds} s before trying again.";
pub const WAIT_MINUTES: &str = "The provider asks to wait {minutes} min before trying again.";

/// Why a call failed, for the band. A code without a text of its own shows
/// the host's message, which reads in English unless `i18n/` has it.
pub fn reason(error: &Error) -> Label {
    match error.code.as_str() {
        code::PROVIDER_UNKNOWN => PROVIDER_REMOVED.into(),
        code::NO_KEY => NO_KEY.into(),
        code::KEY_OTHER_ORIGIN => KEY_ELSEWHERE.into(),
        code::KEYRING_UNAVAILABLE => KEYRING_LOCKED.into(),
        code::RATE_LIMITED => match error.retry_after_ms {
            Some(ms) if ms > 0 => wait(ms),
            _ => message(error),
        },
        _ => message(error),
    }
}

fn message(error: &Error) -> Label {
    match error.message.trim() {
        "" => FAILED.into(),
        message => message.into(),
    }
}

/// Rounded up, so that trying when it says so is never too early.
fn wait(ms: u64) -> Label {
    let seconds = ms.div_ceil(1000);
    let (key, name, amount) = if seconds <= 120 {
        (WAIT_SECONDS, "seconds", seconds)
    } else {
        (WAIT_MINUTES, "minutes", seconds.div_ceil(60))
    };
    Label::with(key, [(name, amount.to_string().into())])
}
