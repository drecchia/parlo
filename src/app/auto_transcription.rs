//! Parlo (fork): the window's side of automatic transcription (#92). The
//! setting in Settings is process-wide and covers every chat; while it is
//! off, a chat may be chosen on its own, which the account's archive keeps.
//! Each account's worker keeps its own queue, so the window hands every
//! backend the setup while a provider is usable, and `None` once it is not.

use super::App;
use crate::backend::Command;
use crate::model::{Chat, ChatId};
use crate::settings::{Settings, TranscriptionProvider};
use crate::transcribe::TranscriptionConfig;
use crate::transcribe::auto::Setup;

/// Whether automatic transcription can run at all: a provider is chosen and
/// an API key is stored.
pub(crate) fn usable(settings: &Settings, key_set: bool) -> bool {
    settings.transcription_provider != TranscriptionProvider::None && key_set
}

/// The setup automatic transcription runs with: only while a provider is
/// usable, for every chat when Settings says so, else for chosen chats.
pub(crate) fn auto_transcription(settings: &Settings, key_set: bool) -> Option<Setup> {
    usable(settings, key_set).then(|| Setup {
        config: TranscriptionConfig::resolve(
            settings.transcription_provider,
            &settings.transcription_base_url,
            &settings.transcription_model,
        ),
        every_chat: settings.transcription_auto,
    })
}

/// What one chat's own switch shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChatAuto {
    /// No provider or no API key: the switch is off and cannot be turned.
    Unavailable,
    /// Settings already covers every chat: the switch is on and cannot be
    /// turned here.
    EveryChat,
    /// The chat's own choice.
    Chosen(bool),
}

/// Whether `chat` can have a switch of its own: any chat but a channel,
/// whose posts are not voice messages sent to us.
pub(crate) fn offered(chat: &Chat) -> bool {
    !chat.is_channel()
}

/// What `chat`'s switch shows under these settings.
pub(crate) fn chat_auto(settings: &Settings, key_set: bool, chat: &Chat) -> ChatAuto {
    if !usable(settings, key_set) {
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
        chat_auto(&self.settings, self.transcription_key_set, chat)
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

    /// Tells every account's worker when automatic transcription can start,
    /// stops, covers every chat or only chosen ones, or changes provider,
    /// endpoint or model.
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
    fn it_runs_only_with_a_provider_and_a_key() {
        let mut settings = Settings::default();
        assert!(!settings.transcription_auto, "off by default");
        assert_eq!(auto_transcription(&settings, true), None, "no provider");
        settings.transcription_auto = true;
        assert_eq!(auto_transcription(&settings, true), None, "no provider");
        settings.transcription_provider = TranscriptionProvider::Grok;
        assert_eq!(auto_transcription(&settings, false), None, "no key");
        let setup = auto_transcription(&settings, true).expect("usable");
        assert!(setup.every_chat);
        assert_eq!(setup.config.provider, TranscriptionProvider::Grok);
        assert_eq!(setup.config.base_url, "https://api.x.ai/v1");
        // Off in Settings, a usable provider still serves chosen chats.
        settings.transcription_auto = false;
        let setup = auto_transcription(&settings, true).expect("usable");
        assert!(!setup.every_chat);
    }

    #[test]
    fn a_chats_switch_follows_settings_first() {
        let mut settings = Settings::default();
        let mut chat = Chat::new("5511999999999@s.whatsapp.net".into(), "Ana".into());
        chat.auto_transcribe = true;
        assert_eq!(chat_auto(&settings, true, &chat), ChatAuto::Unavailable);
        settings.transcription_provider = TranscriptionProvider::OpenAiCompatible;
        assert_eq!(chat_auto(&settings, false, &chat), ChatAuto::Unavailable);
        assert_eq!(chat_auto(&settings, true, &chat), ChatAuto::Chosen(true));
        chat.auto_transcribe = false;
        assert_eq!(chat_auto(&settings, true, &chat), ChatAuto::Chosen(false));
        settings.transcription_auto = true;
        assert_eq!(chat_auto(&settings, true, &chat), ChatAuto::EveryChat);
        assert!(offered(&chat));
        assert!(!offered(&Chat::new("1@newsletter".into(), "News".into())));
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
