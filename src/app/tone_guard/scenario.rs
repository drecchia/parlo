//! Parlo (fork): the window's side of a chat's own scenario
//! ([`crate::tone_guard::scenario`], #107): the editor, saving and removing
//! it, and compiling it into the chat's classifier questions. A scenario
//! saved with the text of one already compiled (the global one or another
//! chat's) takes those questions; any other text drops the chat's questions
//! and compiles again, and the chat's texts wait for them.

use super::super::App;
use crate::backend::Command;
use crate::model::{ChatId, Dialog};
use crate::tone_guard::i18n::{error_text, gettext};
use crate::tone_guard::scenario::{self, ChatCompiling};
use crate::tone_guard::{self as tg, ChatScenario};

impl App {
    /// Opens the editor of `chat`'s own scenario, with its text, or, with
    /// `confirm_remove`, the question whether to remove it.
    pub(super) fn tone_guard_edit_scenario(&mut self, chat: ChatId, confirm_remove: bool) {
        if !self.settings.tone_guard.enabled {
            return;
        }
        if self.tone_guard.ask_load() {
            self.backend.send(Command::ToneGuard(tg::Command::Load));
        }
        let text = self
            .tone_guard
            .scenario(&chat)
            .map(|own| own.text.clone())
            .unwrap_or_default();
        self.tone_guard.editor = Some(tg::window::Editor {
            chat: chat.clone(),
            text,
            confirm_remove,
            focus: !confirm_remove,
        });
        self.dialog = Some(Dialog::ToneGuardScenario(chat));
    }

    /// Saves `chat`'s own scenario and compiles it, unless its questions are
    /// known already. An empty one is removed.
    pub(super) fn tone_guard_save_chat_scenario(&mut self, chat: ChatId, text: String) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            self.tone_guard_remove_chat_scenario(&chat);
            return;
        }
        if text.chars().count() > tg::MAX_SCENARIO_CHARS {
            self.toast_error(gettext(
                self.locale,
                "The scenario is too long (over 4000 characters)",
            ));
            return;
        }
        let failed = matches!(
            self.tone_guard.compiling(&chat),
            Some(ChatCompiling::Failed(_))
        );
        let unchanged = self
            .tone_guard
            .scenario(&chat)
            .filter(|own| own.text == text)
            .map(|own| own.up_to_date(&self.settings.tone_guard));
        if let Some(up_to_date) = unchanged {
            // Unchanged: compiled again only when stale, or after a failure.
            if failed {
                self.tone_guard.set_compiling(&chat, None);
            }
            if !up_to_date {
                self.tone_guard_compile_chat(&chat);
            }
            return;
        }
        let mut own = ChatScenario {
            text,
            compiled: None,
        };
        own.compiled = scenario::cached(
            &self.settings.tone_guard,
            self.tone_guard.scenarios(),
            &own.source(&self.settings.tone_guard),
        );
        let ready = own.compiled.is_some();
        self.tone_guard.set_scenario(&chat, Some(own.clone()));
        self.backend
            .send(Command::ToneGuard(tg::Command::StoreScenario {
                chat: chat.clone(),
                scenario: Some(own),
            }));
        if ready {
            self.toast(gettext(self.locale, "This chat's scenario was saved"));
            self.tone_guard_check_waiting();
        } else {
            self.tone_guard_compile_chat(&chat);
        }
    }

    /// Removes `chat`'s own scenario: the global one applies there again.
    pub(super) fn tone_guard_remove_chat_scenario(&mut self, chat: &str) {
        if self.tone_guard.scenario(chat).is_none() {
            return;
        }
        self.tone_guard.set_scenario(chat, None);
        self.backend
            .send(Command::ToneGuard(tg::Command::StoreScenario {
                chat: chat.to_owned(),
                scenario: None,
            }));
        self.toast(gettext(
            self.locale,
            "This chat uses the global scenario again",
        ));
        // Texts waiting for its questions are checked with the global ones
        // now.
        self.tone_guard_check_waiting();
    }

    /// Compiles `chat`'s own scenario, unless it is compiling already (its
    /// answer compiles again when the text changed meanwhile).
    pub(super) fn tone_guard_compile_chat(&mut self, chat: &str) {
        let settings = &self.settings.tone_guard;
        if !settings.enabled
            || matches!(
                self.tone_guard.compiling(chat),
                Some(ChatCompiling::Running)
            )
        {
            return;
        }
        if self.tone_guard.scenario(chat).is_none() {
            return;
        }
        if self.tone_guard_migrating() {
            return;
        }
        let settings = &self.settings.tone_guard;
        let Some(own) = self.tone_guard.scenario(chat) else {
            return;
        };
        let target = settings.preparer(crate::llm_providers::list(&self.settings));
        if let Err(error) = &target.provider {
            let error = (*error).to_owned();
            self.tone_guard
                .set_compiling(chat, Some(ChatCompiling::Failed(error)));
            return;
        }
        let command = tg::Command::Compile {
            scope: tg::Scope::Chat(chat.to_owned()),
            scenario: own.text.clone(),
            classifier: settings.classifier_model(),
            source: own.source(settings),
            target,
        };
        self.tone_guard
            .set_compiling(chat, Some(ChatCompiling::Running));
        self.backend.send(Command::ToneGuard(command));
    }

    /// Compiles the chat scenarios of every account whose questions were made
    /// for another classifier, or never made; the questions in use stay
    /// until the new ones are made.
    pub(super) fn tone_guard_compile_stale_chats(&mut self) {
        if !self.settings.tone_guard.enabled {
            return;
        }
        let active = self.active;
        for index in 0..self.accounts.len() {
            self.active = index;
            let stale: Vec<ChatId> = self
                .tone_guard
                .scenarios()
                .iter()
                .filter(|(chat, own)| {
                    !own.up_to_date(&self.settings.tone_guard)
                        && self.tone_guard.compiling(chat).is_none()
                })
                .map(|(chat, _)| chat.clone())
                .collect();
            for chat in stale {
                self.tone_guard_compile_chat(&chat);
            }
        }
        self.active = active;
    }

    /// A chat scenario's compilation answered.
    pub(super) fn tone_guard_chat_compiled(
        &mut self,
        chat: ChatId,
        source: String,
        scenario: String,
        classifier: String,
        result: Result<tg::decisions::Set, String>,
    ) {
        self.tone_guard.set_compiling(&chat, None);
        let settings = &self.settings.tone_guard;
        let Some(own) = self.tone_guard.scenario(&chat) else {
            // Removed meanwhile.
            self.tone_guard_check_waiting();
            return;
        };
        if own.source(settings) != source {
            // Edited (or another classifier chosen) meanwhile: the answer is
            // for an older text.
            self.tone_guard_compile_chat(&chat);
            return;
        }
        match result {
            Ok(questions) => {
                let compiled = tg::Compiled {
                    questions,
                    scenario,
                    model: classifier,
                    source,
                    at: crate::util::now(),
                    legacy_prompt: String::new(),
                };
                let mut own = own.clone();
                own.compiled = Some(compiled);
                if let Some(kept) = self.tone_guard.scenario_mut(&chat) {
                    *kept = own.clone();
                }
                self.backend
                    .send(Command::ToneGuard(tg::Command::StoreScenario {
                        chat,
                        scenario: Some(own),
                    }));
                if !self.events_hidden {
                    self.toast(gettext(self.locale, "This chat's scenario was compiled"));
                }
            }
            Err(error) => {
                if !self.events_hidden {
                    self.toast_error(format!(
                        "{}: {}",
                        gettext(self.locale, "Could not compile this chat's scenario"),
                        error_text(self.locale, &error)
                    ));
                }
                self.tone_guard
                    .set_compiling(&chat, Some(ChatCompiling::Failed(error)));
            }
        }
        self.tone_guard_check_waiting();
    }
}

impl App {
    /// The questions a held text was checked against: its chat's own when
    /// the chat's scenario judged it, else the global ones.
    pub(crate) fn tone_guard_compiled_for(&self, held: &tg::Held) -> Option<&tg::Compiled> {
        match &held.scenario {
            Some(_) => self
                .tone_guard
                .scenario(&held.chat)
                .and_then(|own| own.compiled.as_ref()),
            None => self.settings.tone_guard.compiled(),
        }
    }
}
