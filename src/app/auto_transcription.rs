//! Parlo (fork): the window's side of automatic transcription (#92). The
//! setting is process-wide; each account's worker keeps its own queue, so the
//! window hands every backend the configuration while the setting can run,
//! and `None` once it cannot.

use super::App;
use crate::backend::Command;
use crate::settings::{Settings, TranscriptionProvider};
use crate::transcribe::TranscriptionConfig;

/// The configuration automatic transcription runs with: only while it is on,
/// a provider is chosen and an API key is stored.
pub(crate) fn auto_transcription(
    settings: &Settings,
    key_set: bool,
) -> Option<TranscriptionConfig> {
    let usable = settings.transcription_provider != TranscriptionProvider::None && key_set;
    (settings.transcription_auto && usable).then(|| {
        TranscriptionConfig::resolve(
            settings.transcription_provider,
            &settings.transcription_base_url,
            &settings.transcription_model,
        )
    })
}

impl App {
    /// Tells every account's worker when automatic transcription starts,
    /// stops, or changes provider, endpoint or model.
    pub(crate) fn sync_auto_transcription(&mut self) {
        let config = auto_transcription(&self.settings, self.transcription_key_set);
        if config == self.auto_transcription {
            return;
        }
        self.auto_transcription = config;
        for account in &self.accounts {
            account.backend.send(Command::SetAutoTranscription(
                self.auto_transcription.clone(),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_runs_only_when_on_with_a_provider_and_a_key() {
        let mut settings = Settings::default();
        assert!(!settings.transcription_auto, "off by default");
        assert_eq!(auto_transcription(&settings, true), None);
        settings.transcription_auto = true;
        assert_eq!(auto_transcription(&settings, true), None, "no provider");
        settings.transcription_provider = TranscriptionProvider::Grok;
        assert_eq!(auto_transcription(&settings, false), None, "no key");
        let config = auto_transcription(&settings, true).expect("on");
        assert_eq!(config.provider, TranscriptionProvider::Grok);
        assert_eq!(config.base_url, "https://api.x.ai/v1");
    }

    #[test]
    fn the_setting_survives_a_restart() {
        let settings = Settings {
            transcription_auto: true,
            ..Settings::default()
        };
        let saved = serde_json::to_string(&settings).unwrap();
        let loaded: Settings = serde_json::from_str(&saved).unwrap();
        assert!(loaded.transcription_auto);
        // Settings written before the toggle existed keep it off.
        let older: Settings = serde_json::from_str("{}").unwrap();
        assert!(!older.transcription_auto);
    }
}
