//! Parlo (fork): the window's side of call transcription
//! ([`crate::call_transcription`]): the settings each account's worker is
//! told, what the workers report, and the actions of the bands, the banner,
//! the settings section and the "Recorded calls" list.

use super::App;
use crate::backend::Command;
use crate::call_transcription::window::{Listing, Records};
use crate::call_transcription::{self as feature, Action, Event};
use crate::model::AccountId;

/// Where the views find the records of the account on screen.
pub(crate) fn records_id() -> egui::Id {
    egui::Id::unique("call-transcription-records")
}

/// Where the views find whether recordings are transcribed.
fn transcribes_id() -> egui::Id {
    egui::Id::unique("call-transcription-transcribes")
}

/// Whether recordings are transcribed, as the app last published it.
pub(crate) fn transcribes(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<bool>(transcribes_id()))
        .unwrap_or_default()
}

/// The records of the account on screen, as the app last published them.
pub(crate) fn records(ctx: &egui::Context) -> Records {
    ctx.data(|data| data.get_temp::<Records>(records_id()))
        .unwrap_or_default()
}

/// The key the app's player knows a recording by.
pub(crate) fn player_key(audio: &std::path::Path) -> String {
    format!("call-recording:{}", audio.display())
}

impl App {
    /// Tells each account's worker the settings when they change, and puts
    /// the records of the account on screen where the views read them.
    pub(super) fn sync_call_transcription(&mut self, ctx: &egui::Context) {
        if !self.call_transcription.migrated {
            self.call_transcription.migrated = true;
            self.migrate_call_transcription();
        }
        let config = self.settings.call_transcription.clone();
        for account in &self.accounts {
            let resolved = config.for_account(&account.id, &self.settings.llm_providers);
            if self.call_transcription.due(&account.id, &resolved) {
                account
                    .backend
                    .send(Command::CallTranscription(feature::Command::Configure(
                        resolved,
                    )));
            }
        }
        let records = self.call_transcription.records(&self.account().id);
        let transcribes = self.settings.call_transcription.transcribes();
        ctx.data_mut(|data| {
            data.insert_temp(records_id(), records);
            data.insert_temp(transcribes_id(), transcribes);
        });
    }

    /// Settles settings from before the feature used Settings > Providers:
    /// their endpoint is not carried over, and the key they used leaves the
    /// keyring. The section asks for a provider while transcription is on.
    fn migrate_call_transcription(&mut self) {
        let before = self.settings.call_transcription.clone();
        if !self.settings.call_transcription.migrate() {
            return;
        }
        log::info!(
            "[CALL] call transcription now uses Settings > Providers; provider chosen: {}",
            self.settings.call_transcription.provider.is_some()
        );
        feature::provider::remove_legacy_key_in_background();
        if self.settings.call_transcription != before {
            self.mark_settings_dirty();
        }
    }

    fn backend_of(&self, account: &AccountId) -> Option<&crate::backend::Backend> {
        self.accounts
            .iter()
            .find(|candidate| &candidate.id == account)
            .map(|account| &account.backend)
    }

    /// A worker's report; the account it came from is the one active while
    /// its events are applied.
    pub(super) fn call_transcription_event(&mut self, event: Event) {
        let account = self.account().id.clone();
        match event {
            Event::All(records) => self.call_transcription.replace(&account, records),
            Event::Updated(record) => self.call_transcription.update(&account, record),
            Event::Recording { generation, state } => {
                self.call_transcription
                    .set_recording(&account, generation, state);
            }
            Event::FolderPicked(path) => {
                self.settings.call_transcription.folder = Some(path);
                self.mark_settings_dirty();
            }
            Event::Listed { chat, calls } => {
                if let Some(listing) = self.call_transcription.listing.as_mut()
                    && listing.account == account
                    && listing.chat == chat
                {
                    listing.calls = Some(calls);
                }
            }
        }
    }

    pub(super) fn call_transcription_action(&mut self, action: Action) {
        match action {
            Action::Pause(paused) => {
                if let Some((account, generation, _)) = self.call_transcription.recording.clone()
                    && let Some(backend) = self.backend_of(&account)
                {
                    backend.send(Command::CallTranscription(feature::Command::Pause {
                        generation,
                        paused,
                    }));
                }
            }
            Action::Retry { chat, call_id } => {
                self.backend
                    .send(Command::CallTranscription(feature::Command::Retry {
                        chat,
                        call_id,
                    }));
            }
            Action::PickFolder => {
                self.backend
                    .send(Command::CallTranscription(feature::Command::PickFolder));
            }
            Action::DefaultFolder => {
                self.settings.call_transcription.folder = None;
                self.mark_settings_dirty();
            }
            Action::Enable(false) => {
                self.call_transcription.confirming = false;
                if self.settings.call_transcription.enabled {
                    self.settings.call_transcription.enabled = false;
                    self.mark_settings_dirty();
                }
            }
            // The first turn on shows the warning; its button turns it on.
            Action::Enable(true) if !self.call_transcription.confirming => {
                self.call_transcription.confirming = true;
            }
            Action::Enable(true) => {
                self.call_transcription.confirming = false;
                self.settings.call_transcription.enabled = true;
                self.mark_settings_dirty();
            }
            Action::Transcribe(on) => {
                if self.settings.call_transcription.transcribe != on {
                    self.settings.call_transcription.transcribe = on;
                    self.mark_settings_dirty();
                }
            }
            Action::ShowRecorded(chat) => {
                let title = self.chat_title_of(&chat);
                self.call_transcription.listing = Some(Listing {
                    account: self.account().id.clone(),
                    chat: chat.clone(),
                    title,
                    calls: None,
                });
                self.backend
                    .send(Command::CallTranscription(feature::Command::List { chat }));
            }
            Action::CloseRecorded => {
                self.call_transcription.listing = None;
                if self
                    .player
                    .current()
                    .is_some_and(|key| key.starts_with("call-recording:"))
                {
                    self.player.stop();
                }
            }
            Action::Play(audio) => {
                self.video.stop();
                self.voice_wanted = None;
                if let Err(error) = self.player.toggle(&player_key(&audio), &audio) {
                    self.toast_error(error);
                }
            }
            Action::SaveCopy(audio) => {
                self.backend
                    .send(Command::CallTranscription(feature::Command::SaveCopy {
                        audio,
                    }));
            }
            Action::ChooseProvider(id) => {
                if self.settings.call_transcription.provider.as_ref() != Some(&id)
                    || self.settings.call_transcription.needs_migration()
                {
                    self.settings.call_transcription.choose(id);
                    self.mark_settings_dirty();
                }
            }
        }
    }
}
