//! Parlo (fork): the window's side of automatic transcription (#92). The
//! setting in Settings is process-wide and covers every chat; while it is
//! off, a chat may be chosen on its own, which the account's archive keeps.
//! Each account's worker keeps its own queue, so the window hands every
//! backend the setup while a provider is usable, and `None` once it is not.

use super::App;
use crate::backend::Command;
use crate::model::{Chat, ChatId};
use crate::settings::Settings;
use crate::transcribe::TranscriptionConfig;
use crate::transcribe::auto::{ChatAuto, Setup, usable};
use crate::transcribe::migration;

/// The setup automatic transcription runs with: only while a provider is
/// usable, for every chat when Settings says so, else for chosen chats.
pub(crate) fn auto_transcription(settings: &Settings) -> Option<Setup> {
    TranscriptionConfig::from_settings(settings)
        .ok()
        .map(|config| Setup {
            config,
            every_chat: settings.transcription_auto,
        })
}

/// What `chat`'s switch shows under these settings.
pub(crate) fn chat_auto(settings: &Settings, chat: &Chat) -> ChatAuto {
    if !usable(settings) {
        ChatAuto::Unavailable
    } else if settings.transcription_auto {
        ChatAuto::EveryChat
    } else {
        ChatAuto::Chosen(chat.auto_transcribe)
    }
}

impl App {
    /// What the open account's `chat` shows in its own switch.
    pub(crate) fn chat_auto_transcription(&self, chat: &Chat) -> ChatAuto {
        chat_auto(&self.settings, chat)
    }

    /// Chooses `chat` for automatic transcription, or lets it go. The
    /// choice belongs to the open account, like the chat itself.
    pub(crate) fn set_chat_auto_transcribe(&mut self, chat: ChatId, on: bool) {
        if let Some(known) = self.chat_mut(&chat) {
            known.auto_transcribe = on;
        }
        self.backend
            .send(Command::SetChatAutoTranscribe { chat, on });
    }

    /// At startup: moves transcription's own provider settings from before
    /// #125 over to Settings > Providers, removes its old API key while one
    /// may be left, then hands every worker its setup.
    pub(crate) fn start_transcription(&mut self, wake: impl Fn() + Send + 'static) {
        if migration::apply(&mut self.settings) {
            self.mark_settings_dirty();
        }
        if self.settings.transcription_migration.legacy_key {
            migration::remove_legacy_key_in_background(wake);
        }
        self.sync_auto_transcription();
    }

    /// Tells every account's worker when automatic transcription can start,
    /// stops, covers every chat or only chosen ones, or changes provider,
    /// endpoint or model.
    pub(crate) fn sync_auto_transcription(&mut self) {
        if migration::settle(&mut self.settings) {
            self.mark_settings_dirty();
        }
        let config = auto_transcription(&self.settings);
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

    fn with_provider(settings: &mut Settings) -> crate::llm_providers::Provider {
        let provider = crate::llm_providers::Provider {
            name: "Grok".into(),
            kind: crate::llm_providers::Kind::Grok,
            endpoint: "https://api.x.ai/v1".into(),
            ..Default::default()
        };
        settings.llm_providers.push(provider.clone());
        provider
    }

    #[test]
    fn it_runs_only_with_a_chosen_provider() {
        let mut settings = Settings::default();
        assert!(!settings.transcription_auto, "off by default");
        assert_eq!(auto_transcription(&settings), None, "no provider");
        settings.transcription_auto = true;
        assert_eq!(auto_transcription(&settings), None, "no provider");
        let provider = with_provider(&mut settings);
        assert_eq!(auto_transcription(&settings), None, "not chosen");
        settings.transcription_llm_provider = Some(provider.id.clone());
        let setup = auto_transcription(&settings).expect("usable");
        assert!(setup.every_chat);
        assert_eq!(setup.config.provider, provider);
        assert_eq!(setup.config.model, crate::transcribe::DEFAULT_MODEL);
        // Off in Settings, a usable provider still serves chosen chats.
        settings.transcription_auto = false;
        let setup = auto_transcription(&settings).expect("usable");
        assert!(!setup.every_chat);
        // Removed from Settings > Providers, it stops.
        settings.llm_providers.clear();
        assert_eq!(auto_transcription(&settings), None);
    }

    #[test]
    fn a_chats_switch_follows_settings_first() {
        let mut settings = Settings::default();
        let mut chat = Chat::new("5511999999999@s.whatsapp.net".into(), "Ana".into());
        chat.auto_transcribe = true;
        assert_eq!(chat_auto(&settings, &chat), ChatAuto::Unavailable);
        let provider = with_provider(&mut settings);
        assert_eq!(chat_auto(&settings, &chat), ChatAuto::Unavailable);
        settings.transcription_llm_provider = Some(provider.id);
        assert_eq!(chat_auto(&settings, &chat), ChatAuto::Chosen(true));
        chat.auto_transcribe = false;
        assert_eq!(chat_auto(&settings, &chat), ChatAuto::Chosen(false));
        settings.transcription_auto = true;
        assert_eq!(chat_auto(&settings, &chat), ChatAuto::EveryChat);
        assert!(crate::transcribe::auto::offered(&chat));
        assert!(!crate::transcribe::auto::offered(&Chat::new(
            "1@newsletter".into(),
            "News".into()
        )));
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
