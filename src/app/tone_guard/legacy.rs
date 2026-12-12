//! Parlo (fork): the window's side of moving an earlier build's endpoints
//! and keys to Settings > Providers (#127, [`crate::tone_guard::legacy`]).
//!
//! The move starts the first time the guard needs a provider (a text to
//! check, a scenario to compile) or Settings shows the guard, and texts sent
//! meanwhile wait for it, as they wait for the archive: none is blocked for
//! want of a provider the move is about to choose.

use super::super::App;
use crate::backend::Command;
use crate::tone_guard::i18n::{error_text, gettext};
use crate::tone_guard::legacy::{self, Moved, State};
use crate::tone_guard::{self as tg};

impl App {
    /// Whether an earlier build's endpoints are being moved, starting the
    /// move when they wait for one. A failed move counts as done: it is
    /// tried again at the next start, and the guard meanwhile works with a
    /// provider chosen in Settings.
    pub(super) fn tone_guard_migrating(&mut self) -> bool {
        let settings = &self.settings.tone_guard;
        if !legacy::pending(settings) {
            return false;
        }
        match &settings.migrating {
            State::Running(account) if self.accounts.iter().any(|known| &known.id == account) => {
                return true;
            }
            State::Failed(_) => return false,
            State::Idle | State::Running(_) => {}
        }
        let plan = legacy::plan(
            settings,
            crate::llm_providers::list(&self.settings),
            &gettext(self.locale, "Tone guard"),
            &gettext(self.locale, "Tone guard (rewriting)"),
        );
        let Some(plan) = plan else {
            // Never set up: nothing in the keyring to move.
            let settings = &mut self.settings.tone_guard;
            settings.legacy_base_url = None;
            settings.legacy_rewrite_base_url = None;
            self.mark_settings_dirty();
            return false;
        };
        self.settings.tone_guard.migrating = State::Running(self.account().id.clone());
        self.backend
            .send(Command::ToneGuard(tg::Command::Migrate(plan)));
        true
    }

    /// Files what the move made: the new providers, the ones chosen; then
    /// the old keys go. The texts that waited for it move on.
    pub(super) fn tone_guard_migrated(&mut self, moved: Moved) {
        if let Some(error) = moved.error {
            if !self.events_hidden {
                self.toast_error(format!(
                    "{}: {}",
                    gettext(self.locale, legacy::MOVE_FAILED),
                    error_text(self.locale, &error)
                ));
            }
            self.settings.tone_guard.migrating = State::Failed(error);
        } else {
            for provider in moved.created {
                crate::llm_providers::upsert(&mut self.settings.llm_providers, provider);
            }
            let settings = &mut self.settings.tone_guard;
            if settings.provider.is_none() {
                settings.provider = moved.classifier;
            }
            if settings.rewrite_provider.is_none() {
                settings.rewrite_provider = moved.rewrite;
            }
            settings.legacy_base_url = None;
            settings.legacy_rewrite_base_url = None;
            settings.migrating = State::Idle;
            self.mark_settings_dirty();
            self.backend
                .send(Command::ToneGuard(tg::Command::DropLegacyKeys));
            let name = self
                .settings
                .tone_guard
                .provider
                .as_ref()
                .and_then(|id| crate::llm_providers::find(&self.settings, id))
                .map(|provider| provider.name.clone());
            if !self.events_hidden {
                match name {
                    Some(name) => self.toast(
                        gettext(
                            self.locale,
                            "The tone guard now uses the provider {name} from Settings > Providers",
                        )
                        .replace("{name}", &name),
                    ),
                    None if self.settings.tone_guard.enabled => {
                        self.toast_error(error_text(self.locale, tg::NO_PROVIDER));
                    }
                    None => {}
                }
            }
        }
        self.tone_guard_check_waiting();
        self.tone_guard_wake_other_accounts();
    }
}
