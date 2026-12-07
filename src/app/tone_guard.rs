//! Parlo (fork): the window's side of the tone guard ([`crate::tone_guard`]).
//!
//! A text sent in a guarded chat stops in [`App::tone_guard_holds`], once
//! everything a send needs is known (its mentions, quote, edit and link
//! preview), and waits for the classifier with "Checking tone…" above the
//! composer. Approved, it goes out exactly as it would have; rejected, it
//! stays there in red with the questions it failed, and only Delete, a
//! rewrite put in the composer, or Send anyway (when Settings offers it,
//! #136), takes it away. A text the classifier could not judge is
//! blocked the same way, or sent unchecked when Settings fails open. The
//! held texts are kept in the encrypted archive, so a restart neither sends
//! nor loses them: one still checking is checked again.
//!
//! A chat can have a scenario of its own (#107, [`scenario`]), which
//! replaces the global one there: its texts are checked against its own
//! questions, and the global ones never stand in for them.

use super::App;
use crate::backend::Command;
use crate::model::{Action, ChatId, ComposedPreview, Content, ReplyTarget};
use crate::tone_guard::i18n::{error_text, gettext};
use crate::tone_guard::window::Rewrite;
use crate::tone_guard::{self as tg, Held, Status, Verdict};

impl App {
    /// Whether the tone guard checks what is sent to `chat`: it covers the
    /// chat, and there is a scenario to check against, the chat's own or
    /// the global one. Before the archive said whether the chat has a
    /// scenario of its own, a covered chat counts as guarded, so that
    /// nothing slips out unchecked meanwhile.
    pub(crate) fn tone_guarded(&self, chat: &str) -> bool {
        let settings = &self.settings.tone_guard;
        let chats = &self.account().settings.tone_guard_chats;
        if !self.tone_guard.loaded() || self.tone_guard.scenario(chat).is_some() {
            settings.covers(chats, chat)
        } else {
            settings.guards(chats, chat)
        }
    }

    /// Holds a text bound for a guarded chat and asks the classifier about
    /// it. False, and nothing touched, when the chat is not guarded.
    pub(super) fn tone_guard_holds(
        &mut self,
        chat: &ChatId,
        text: &str,
        quoting: &Option<ReplyTarget>,
        mentions: &[String],
        preview: &Option<ComposedPreview>,
    ) -> bool {
        if !self.tone_guarded(chat) {
            return false;
        }
        if self.tone_guard.ask_load() {
            self.backend.send(Command::ToneGuard(tg::Command::Load));
        }
        if self.settings.tone_guard.fail_open && self.tone_guard_unready(chat) {
            // Questions not compiled yet cannot judge; failing open sends.
            if !self.events_hidden {
                self.toast_error(format!(
                    "{}: {}",
                    gettext(
                        self.locale,
                        "The tone guard could not check a message, so it was sent unchecked"
                    ),
                    error_text(self.locale, tg::NOT_COMPILED)
                ));
            }
            return false;
        }
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as i64);
        let serial = self.tone_guard.next_serial();
        let held = Held {
            id: tg::new_id(now_ms, serial),
            chat: chat.clone(),
            text: text.to_owned(),
            quoting: quoting.clone(),
            mentions: mentions.to_vec(),
            editing: self.editing.take(),
            preview: preview.clone(),
            status: Status::Checking,
            at: now_ms / 1000,
            scenario: None,
        };
        // The text is safe with the guard now: the draft is spent.
        self.store_draft(chat, "");
        let id = held.id.clone();
        self.tone_guard.hold(held);
        self.tone_guard_check(&id, false);
        true
    }

    /// Whether the questions `chat`'s texts are checked against are not
    /// compiled yet, once the archive said which they are. A compilation is
    /// started when none was tried yet; a failed one is tried again on a
    /// save, never on each send, since every attempt is a paid request.
    fn tone_guard_unready(&mut self, chat: &str) -> bool {
        if !self.tone_guard.loaded() {
            return false;
        }
        let settings = &self.settings.tone_guard;
        match tg::scenario::judge(settings, self.tone_guard.scenario(chat)) {
            tg::scenario::Judge::Global(_)
            | tg::scenario::Judge::Chat {
                compiled: Some(_), ..
            } => false,
            tg::scenario::Judge::Chat { compiled: None, .. } => {
                if !matches!(
                    self.tone_guard.compiling(chat),
                    Some(tg::scenario::ChatCompiling::Failed(_))
                ) {
                    self.tone_guard_compile_chat(chat);
                }
                true
            }
            tg::scenario::Judge::Nothing => {
                if self.settings.tone_guard.compiling == tg::Compiling::Idle {
                    self.tone_guard_compile();
                }
                true
            }
        }
    }

    /// Asks the classifier about a held text, against its chat's own
    /// scenario or the global one; or puts it aside while the archive has
    /// not said which, or while the questions compile. `interrupted` marks
    /// a text a restart caught being checked.
    fn tone_guard_check(&mut self, id: &str, interrupted: bool) {
        let Some(held) = self
            .tone_guard
            .get(id)
            .filter(|held| held.status == Status::Checking)
            .cloned()
        else {
            return;
        };
        let wait = |app: &mut Self, held: &Held| {
            app.tone_guard.wait(&held.id, interrupted);
            app.backend.send(Command::ToneGuard(tg::Command::Hold(Held {
                preview: None,
                ..held.clone()
            })));
        };
        // Not before the archive answered, nor while an earlier build's
        // endpoints move to Settings > Providers.
        if !self.tone_guard.loaded() || self.tone_guard_migrating() {
            wait(self, &held);
            return;
        }
        let settings = &self.settings.tone_guard;
        let judged = if settings.enabled {
            tg::scenario::judge(settings, self.tone_guard.scenario(&held.chat))
        } else {
            tg::scenario::Judge::Nothing
        };
        let (scenario, compiled) = match judged {
            tg::scenario::Judge::Global(compiled) => (None, compiled.clone()),
            tg::scenario::Judge::Chat {
                scenario,
                compiled: Some(compiled),
            } => (Some(scenario.to_owned()), compiled.clone()),
            tg::scenario::Judge::Chat { compiled: None, .. } => {
                // The chat's own scenario is not compiled: wait for it, or,
                // when it failed, judge the text unclassifiable. A failed
                // compilation is tried again on a save, never on each send.
                if self.tone_guard.compiling(&held.chat).is_none() {
                    self.tone_guard_compile_chat(&held.chat);
                }
                match self.tone_guard.compiling(&held.chat) {
                    Some(tg::scenario::ChatCompiling::Failed(error)) => {
                        let error = format!("{}: {}", tg::CHAT_NOT_COMPILED, error);
                        self.tone_guard_unjudged(held.id, error);
                    }
                    _ => wait(self, &held),
                }
                return;
            }
            tg::scenario::Judge::Nothing
                if settings.enabled && !settings.scenario.trim().is_empty() =>
            {
                // The global questions are not compiled (after an upgrade,
                // or a failed compilation): held, never sent unchecked,
                // while they compile.
                let running = |app: &Self| {
                    matches!(&app.settings.tone_guard.compiling, tg::Compiling::Running(account)
                        if app.accounts.iter().any(|known| &known.id == account))
                };
                if !running(self) && self.settings.tone_guard.compiling == tg::Compiling::Idle {
                    self.tone_guard_compile();
                }
                if running(self) {
                    wait(self, &held);
                    return;
                }
                let error = match &self.settings.tone_guard.compiling {
                    tg::Compiling::Failed(error) => error.clone(),
                    _ => tg::EMPTY_SCENARIO.to_owned(),
                };
                let error = format!("{}: {}", tg::NOT_COMPILED, error);
                self.tone_guard_unjudged(held.id, error);
                return;
            }
            tg::scenario::Judge::Nothing if interrupted => {
                self.tone_guard_block(held.id, Some(tg::INTERRUPTED.into()));
                return;
            }
            // Nothing to check against any more: it goes as it would have
            // without the guard.
            tg::scenario::Judge::Nothing => {
                self.tone_guard_approve(id);
                return;
            }
        };
        let held = Held {
            preview: None,
            scenario,
            ..held
        };
        if let Some(kept) = self.tone_guard.get_mut(id) {
            kept.scenario = held.scenario.clone();
        }
        self.backend.send(Command::ToneGuard(tg::Command::Classify {
            held,
            target: self
                .settings
                .tone_guard
                .judge(crate::llm_providers::list(&self.settings)),
            compiled: Box::new(compiled),
            threshold: self.settings.tone_guard.threshold(),
        }));
    }

    /// Looks again at the texts put aside: once the archive answered, or
    /// questions compiled, failed or went. Called on load, for every
    /// account when the global questions compile, and while the open chat
    /// shows waiting texts.
    fn tone_guard_check_waiting(&mut self) {
        for (id, interrupted) in self.tone_guard.take_waiting() {
            self.tone_guard_check(&id, interrupted);
        }
    }

    /// A text the classifier could not judge: blocked, or sent unchecked
    /// when Settings fails open.
    fn tone_guard_unjudged(&mut self, id: String, error: String) {
        if self.settings.tone_guard.fail_open {
            self.tone_guard_approve(&id);
            if !self.events_hidden {
                self.toast_error(format!(
                    "{}: {}",
                    gettext(
                        self.locale,
                        "The tone guard could not check a message, so it was sent unchecked"
                    ),
                    error_text(self.locale, &error)
                ));
            }
        } else {
            let reason = format!(
                "{}: {}",
                gettext(self.locale, "Not checked"),
                error_text(self.locale, &error)
            );
            self.tone_guard_block(id, Some(reason));
        }
    }

    /// Sends an approved text as the composer would have, and forgets it.
    fn tone_guard_send(&mut self, held: Held) {
        if self.blocklist.contains(&held.chat) {
            let reason =
                crate::i18n::gettext(self.locale, "Unblock this contact to send messages.")
                    .into_owned();
            self.tone_guard.hold(Held {
                status: Status::Blocked(Some(reason.clone())),
                ..held.clone()
            });
            self.backend.send(Command::ToneGuard(tg::Command::Block {
                id: held.id,
                reason: Some(reason),
            }));
            return;
        }
        let id = held.id.clone();
        let chat = held.chat.clone();
        match held.editing {
            Some(edited) => {
                let everyone = self
                    .chat(&chat)
                    .is_some_and(crate::model::Chat::can_mention_everyone)
                    && crate::mentions::has_everyone_token(&held.text);
                if let Some(message) = self
                    .conversations
                    .get_mut(&chat)
                    .and_then(|conversation| conversation.message_mut(&edited))
                {
                    message.content = Content::text(held.text.clone());
                    message.edited = true;
                    message.mentions = super::mention_refs(&held.mentions);
                    if everyone {
                        crate::mentions::push_everyone(&mut message.mentions);
                    }
                }
                self.backend.send(Command::EditText {
                    chat: chat.clone(),
                    id: edited,
                    text: held.text,
                    mentions: held.mentions,
                });
            }
            None => {
                self.backend.send(Command::SendText {
                    chat: chat.clone(),
                    text: held.text,
                    quoting: held.quoting,
                    mentions: held.mentions,
                    preview: held.preview,
                });
                if !self.events_hidden && self.open_chat.as_deref() == Some(chat.as_str()) {
                    self.follow_outgoing();
                }
            }
        }
        // After the send, so the worker has stored the message first.
        self.backend
            .send(Command::ToneGuard(tg::Command::Forget(id)));
    }

    /// Marks a held text blocked, here and in the archive.
    fn tone_guard_block(&mut self, id: String, reason: Option<String>) {
        let Some(chat) = self.tone_guard.get(&id).map(|held| held.chat.clone()) else {
            return;
        };
        self.tone_guard.block(&id, reason.clone());
        self.backend
            .send(Command::ToneGuard(tg::Command::Block { id, reason }));
        // Approved texts sent after it no longer wait for it.
        self.tone_guard_release(&chat);
        if !self.events_hidden && self.open_chat.as_deref() != Some(chat.as_str()) {
            self.toast_error(gettext(
                self.locale,
                "The tone guard blocked a message in another chat",
            ));
        }
    }

    /// Lets an approved text go, once no older text of its chat is still
    /// being checked: texts go out in the order they were sent, whatever
    /// order the classifier answers in.
    fn tone_guard_approve(&mut self, id: &str) {
        let Some(chat) = self.tone_guard.get(id).map(|held| held.chat.clone()) else {
            return;
        };
        self.tone_guard.approve(id);
        self.tone_guard_release(&chat);
    }

    /// Sends the approved texts of `chat` that may go now.
    fn tone_guard_release(&mut self, chat: &str) {
        for held in self.tone_guard.take_ready(chat) {
            self.tone_guard_send(held);
        }
    }

    /// Parlo (fork) hook: a chat was deleted (`gone`) or cleared. Its held
    /// texts go, and a deleted chat leaves the guarded list too.
    pub(super) fn tone_guard_chat_gone(&mut self, chat: &str, gone: bool) {
        if self.tone_guard.of_chat(chat).next().is_some() || !self.tone_guard.requested() {
            self.backend
                .send(Command::ToneGuard(tg::Command::ForgetChat(chat.to_owned())));
        }
        self.tone_guard.forget_chat(chat);
        if gone && self.tone_guard.scenario(chat).is_some() {
            self.tone_guard.set_scenario(chat, None);
            self.backend
                .send(Command::ToneGuard(tg::Command::StoreScenario {
                    chat: chat.to_owned(),
                    scenario: None,
                }));
        }
        if gone && self.account().settings.tone_guard_chats.contains(chat) {
            let account = self.account_mut();
            account.settings.tone_guard_chats.remove(chat);
            account.mark_settings_dirty();
        }
    }

    /// Parlo (fork) hook: the account was unlinked. Nothing it held is sent
    /// or kept.
    pub(super) fn tone_guard_logged_out(&mut self) {
        self.tone_guard = Default::default();
        self.backend
            .send(Command::ToneGuard(tg::Command::ForgetAll));
        if !self.account().settings.tone_guard_chats.is_empty() {
            let account = self.account_mut();
            account.settings.tone_guard_chats.clear();
            account.mark_settings_dirty();
        }
    }

    /// Send anyway (#136): a blocked text goes out as written, straight to
    /// [`Self::tone_guard_send`], never back through the classifier, so it
    /// cannot be blocked again. Only while Settings offers it, and only for
    /// a text that is blocked (one still checking waits for its verdict).
    fn tone_guard_send_anyway(&mut self, id: &str) {
        if !self.settings.tone_guard.allow_send_anyway
            || !self
                .tone_guard
                .get(id)
                .is_some_and(|held| matches!(held.status, Status::Blocked(_)))
        {
            return;
        }
        let Some(held) = self.tone_guard.take(id) else {
            return;
        };
        self.tone_guard_send(held);
    }

    /// Takes a held text away for good.
    fn tone_guard_forget(&mut self, id: &str) -> Option<Held> {
        let held = self.tone_guard.take(id)?;
        self.backend
            .send(Command::ToneGuard(tg::Command::Forget(id.to_owned())));
        Some(held)
    }

    /// The questions are global, the texts waiting for them each account's:
    /// the other accounts' move on as soon as a compilation ends, through a
    /// `Load` applied as theirs, not when one is next on screen.
    fn tone_guard_wake_other_accounts(&mut self) {
        let this = self.account().id.clone();
        let others: Vec<_> = self
            .accounts
            .iter()
            .filter(|account| account.id != this && account.tone_guard.has_waiting())
            .map(|account| account.id.clone())
            .collect();
        self.deferred_account_actions.extend(
            others
                .into_iter()
                .map(|id| (id, Action::ToneGuard(tg::Action::Load))),
        );
    }

    /// Compiles the scenario when it, or the classifier, changed since the
    /// questions in use were made.
    fn tone_guard_compile(&mut self) {
        let settings = &self.settings.tone_guard;
        if settings.up_to_date() {
            return;
        }
        if let tg::Compiling::Running(account) = &settings.compiling
            && self.accounts.iter().any(|known| &known.id == account)
        {
            return;
        }
        if settings.scenario.trim().is_empty() {
            self.settings.tone_guard.compiling = tg::Compiling::Failed(tg::EMPTY_SCENARIO.into());
            return;
        }
        if self.tone_guard_migrating() {
            return;
        }
        let settings = &self.settings.tone_guard;
        let target = settings.preparer(crate::llm_providers::list(&self.settings));
        if let Err(error) = &target.provider {
            self.settings.tone_guard.compiling = tg::Compiling::Failed((*error).to_owned());
            return;
        }
        let command = tg::Command::Compile {
            scope: tg::Scope::Global,
            scenario: settings.scenario.clone(),
            classifier: settings.classifier_model(),
            source: settings.source(),
            target,
        };
        self.settings.tone_guard.compiling = tg::Compiling::Running(self.account().id.clone());
        self.backend.send(Command::ToneGuard(command));
    }

    /// Puts a blocked text's rewrite in the composer, with its quote or
    /// edit, and drops the blocked text: what is sent from there is checked
    /// again like anything else.
    fn tone_guard_use(&mut self, id: &str) {
        let Some(Rewrite::Ready(text)) = self.tone_guard.rewrite(id).cloned() else {
            return;
        };
        let Some(chat) = self.tone_guard.get(id).map(|held| held.chat.clone()) else {
            return;
        };
        if self.open_chat.as_deref() != Some(chat.as_str()) {
            return;
        }
        if !self.composer.trim().is_empty() || self.editing.is_some() || self.recording.is_some() {
            self.toast_error(gettext(
                self.locale,
                "Empty the message box first to use the suggestion",
            ));
            return;
        }
        let Some(held) = self.tone_guard_forget(id) else {
            return;
        };
        let edited = held.editing.filter(|edited| {
            self.conversations
                .get(&chat)
                .is_some_and(|conversation| conversation.message(edited).is_some())
        });
        self.reply_to = if edited.is_some() { None } else { held.quoting };
        self.editing = edited;
        self.composer = text;
        self.composer_mentions.clear();
        self.emoji_start = None;
        self.mention_start = None;
        self.focus_composer = true;
        self.store_draft(&chat, &self.composer);
    }

    pub(super) fn tone_guard_action(&mut self, action: tg::Action) {
        match action {
            tg::Action::Load => {
                // Texts left waiting, maybe while another account compiled.
                self.tone_guard_check_waiting();
                if self.tone_guard.ask_load() {
                    self.backend.send(Command::ToneGuard(tg::Command::Load));
                    // Questions an earlier build or another classifier left
                    // behind are compiled again, once, rather than leaving
                    // the guard on questions it no longer uses.
                    let settings = &self.settings.tone_guard;
                    if settings.enabled
                        && !settings.up_to_date()
                        && !settings.scenario.trim().is_empty()
                        && settings.compiling == tg::Compiling::Idle
                    {
                        self.tone_guard_compile();
                    }
                }
            }
            tg::Action::SetChat { chat, on } => {
                let account = self.account_mut();
                if on {
                    account.settings.tone_guard_chats.insert(chat);
                } else {
                    account.settings.tone_guard_chats.remove(&chat);
                }
                account.mark_settings_dirty();
            }
            tg::Action::SaveScenario(scenario) => {
                if scenario.chars().count() > tg::MAX_SCENARIO_CHARS {
                    self.toast_error(gettext(
                        self.locale,
                        "The scenario is too long (over 4000 characters)",
                    ));
                    return;
                }
                self.settings.tone_guard.scenario = scenario.trim().to_owned();
                self.mark_settings_dirty();
                if matches!(self.settings.tone_guard.compiling, tg::Compiling::Failed(_)) {
                    self.settings.tone_guard.compiling = tg::Compiling::Idle;
                }
                self.tone_guard_compile();
            }
            tg::Action::Compile => {
                if matches!(self.settings.tone_guard.compiling, tg::Compiling::Failed(_)) {
                    self.settings.tone_guard.compiling = tg::Compiling::Idle;
                }
                self.tone_guard_compile();
                // A new classifier makes the chats' own questions stale too.
                self.tone_guard_compile_stale_chats();
            }
            tg::Action::EditScenario(chat) => self.tone_guard_edit_scenario(chat, false),
            tg::Action::ConfirmRemoveScenario(chat) => self.tone_guard_edit_scenario(chat, true),
            tg::Action::SaveChatScenario { chat, text } => {
                self.tone_guard_save_chat_scenario(chat, text)
            }
            tg::Action::RemoveChatScenario(chat) => self.tone_guard_remove_chat_scenario(&chat),
            tg::Action::Rewrite(id) => {
                let settings = &self.settings.tone_guard;
                if settings.mode != tg::Mode::BlockAndRewrite {
                    return;
                }
                let Some(held) = self.tone_guard.get(&id) else {
                    return;
                };
                let Status::Blocked(reason) = &held.status else {
                    return;
                };
                // The failed questions go with what they ask, which the
                // rewriting model can act on.
                let reason =
                    reason
                        .as_deref()
                        .map(|reason| match self.tone_guard_compiled_for(held) {
                            Some(compiled) => tg::explain(reason, &compiled.questions).join("; "),
                            None => tg::summary(reason),
                        });
                let command = tg::Command::Rewrite {
                    id: id.clone(),
                    text: held.text.clone(),
                    mentions: held.mentions.clone(),
                    reason,
                    // The scenario that blocked it: the chat's own, or the
                    // global rules.
                    rules: held
                        .scenario
                        .clone()
                        .unwrap_or_else(|| settings.rewrite_rules().to_owned()),
                    target: settings.rewriter(crate::llm_providers::list(&self.settings)),
                };
                self.tone_guard.set_rewrite(&id, Some(Rewrite::Asking));
                self.backend.send(Command::ToneGuard(command));
            }
            tg::Action::UseRewrite(id) => self.tone_guard_use(&id),
            tg::Action::DiscardRewrite(id) => self.tone_guard.set_rewrite(&id, None),
            tg::Action::Delete(id) => {
                self.tone_guard_forget(&id);
            }
            tg::Action::SendAnyway(id) => self.tone_guard_send_anyway(&id),
            tg::Action::Migrate => {
                self.tone_guard_migrating();
            }
        }
    }

    pub(super) fn tone_guard_event(&mut self, event: tg::Event) {
        match event {
            tg::Event::Loaded { held, scenarios } => {
                self.tone_guard.load_scenarios(scenarios);
                // Interrupted by a restart: checked again with the questions
                // in use now, kept waiting for them while they compile, or
                // blocked when there is nothing to compile.
                for held in self.tone_guard.load(held) {
                    self.tone_guard.wait(&held.id, true);
                }
                self.tone_guard_compile_stale_chats();
                self.tone_guard_check_waiting();
            }
            tg::Event::Verdict { id, result } => {
                if self
                    .tone_guard
                    .get(&id)
                    .is_none_or(|held| held.status != Status::Checking)
                {
                    return;
                }
                match result {
                    Ok(Verdict::Approved) => self.tone_guard_approve(&id),
                    Ok(Verdict::Rejected(reason)) => self.tone_guard_block(id, reason),
                    Err(error) => self.tone_guard_unjudged(id, error),
                }
            }
            tg::Event::Rewritten { id, result } => {
                let rewrite = match result {
                    Ok(text) => Rewrite::Ready(text),
                    Err(error) => Rewrite::Failed(error_text(self.locale, &error)),
                };
                self.tone_guard.set_rewrite(&id, Some(rewrite));
            }
            tg::Event::Compiled {
                scope: tg::Scope::Chat(chat),
                source,
                scenario,
                classifier,
                result,
            } => self.tone_guard_chat_compiled(chat, source, scenario, classifier, result),
            tg::Event::Compiled {
                scope: tg::Scope::Global,
                source,
                scenario,
                classifier,
                result,
            } => match result {
                Ok(questions) => {
                    // A threshold never chosen is the default's, for the
                    // classifier it judged with until now: kept as such, so
                    // that a later classifier (a new default included) asks
                    // for a review.
                    let settings = &mut self.settings.tone_guard;
                    if settings.threshold_model.is_empty() {
                        settings.threshold_model = settings
                            .compiled
                            .as_ref()
                            .map(|compiled| compiled.model.clone())
                            .filter(|model| !model.is_empty())
                            .unwrap_or_else(|| classifier.clone());
                    }
                    self.settings.tone_guard.compiled = Some(tg::Compiled {
                        questions,
                        scenario,
                        model: classifier,
                        source,
                        at: crate::util::now(),
                        legacy_prompt: String::new(),
                    });
                    self.settings.tone_guard.compiling = tg::Compiling::Idle;
                    self.mark_settings_dirty();
                    if !self.events_hidden {
                        self.toast(gettext(self.locale, "Tone guard questions compiled"));
                    }
                    self.tone_guard_check_waiting();
                    self.tone_guard_wake_other_accounts();
                    // The classifier changed while this one compiled.
                    self.tone_guard_compile();
                }
                Err(error) => {
                    self.settings.tone_guard.compiling = tg::Compiling::Failed(error.clone());
                    if !self.events_hidden {
                        self.toast_error(format!(
                            "{}: {}",
                            gettext(self.locale, "Could not compile the tone guard questions"),
                            error_text(self.locale, &error)
                        ));
                    }
                    self.tone_guard_check_waiting();
                    self.tone_guard_wake_other_accounts();
                }
            },
            tg::Event::Migrated(moved) => self.tone_guard_migrated(moved),
        }
    }
}

/// Parlo (fork): a chat's own scenario (#107).
mod scenario;

/// Parlo (fork): an earlier build's endpoints moved to Settings > Providers
/// (#127).
mod legacy;

/// Parlo (fork): the demo's tone guard (`--demo-page tone-guard`), on the
/// open chat: a blocked text with its suggested rewrite, a blocked text, and
/// a text still being checked.
#[cfg(any(test, feature = "demo"))]
impl App {
    pub fn tone_guard_demo(&mut self) {
        let Some(chat) = self.open_chat.clone() else {
            return;
        };
        // The demo's providers (Settings > Providers), keys in memory only:
        // the classifier on the first, rewriting on the classifier's.
        crate::llm_providers::keys::use_memory_store();
        if self.settings.llm_providers.is_empty() {
            self.settings.llm_providers = crate::llm_providers::demo_providers();
        }
        let first = self.settings.llm_providers[0].clone();
        crate::llm_providers::keys::set_status_for_demo(
            &first.id,
            Some(crate::llm_providers::keys::Status::Saved {
                origin: first.origin(),
            }),
        );
        let settings = &mut self.settings.tone_guard;
        settings.provider = Some(first.id);
        settings.enabled = true;
        settings.mode = tg::Mode::BlockAndRewrite;
        settings.allow_send_anyway = true;
        // The sample questions are in Portuguese, as is this scenario.
        settings.scenario = "Formal, sempre amistoso, sem palavrões.".into();
        settings.compiled = Some(tg::Compiled {
            questions: tg::decisions::parse_compiled(tg::decisions::SAMPLE)
                .expect("the sample follows the schema"),
            scenario: settings.scenario.clone(),
            model: tg::DEFAULT_CLASSIFIER.into(),
            source: settings.source(),
            at: crate::util::now(),
            legacy_prompt: String::new(),
        });
        // Nothing to load: the demo has no archive answering.
        self.tone_guard.ask_load();
        self.tone_guard.load_scenarios(Vec::new());
        // The open chat has a scenario of its own.
        let mut own = tg::ChatScenario {
            text: "Descontraído e caloroso: somos velhos amigos. Respostas curtas tudo bem, sem xingamentos.".into(),
            compiled: None,
        };
        own.compiled = Some(tg::Compiled {
            questions: tg::decisions::parse_compiled(tg::decisions::SAMPLE)
                .expect("the sample follows the schema"),
            scenario: own.text.clone(),
            model: tg::DEFAULT_CLASSIFIER.into(),
            source: own.source(&self.settings.tone_guard),
            at: crate::util::now(),
            legacy_prompt: String::new(),
        });
        let own_text = own.text.clone();
        self.tone_guard.set_scenario(&chat, Some(own));
        let now = crate::util::now();
        let held = |id: &str, text: &str, status: Status, at: i64| Held {
            id: id.into(),
            chat: chat.clone(),
            text: text.into(),
            quoting: None,
            mentions: Vec::new(),
            editing: None,
            preview: None,
            status,
            at,
            scenario: None,
        };
        self.tone_guard.hold(held(
            "tg-demo-1",
            "Isso está errado DE NOVO. Alguém leu isso?",
            Status::Blocked(Some(tone_guard_demo_report().encode())),
            now - 120,
        ));
        self.tone_guard.set_rewrite(
            "tg-demo-1",
            Some(Rewrite::Ready(
                "Acho que ainda há um erro aqui. Poderia dar uma olhada quando puder?".into(),
            )),
        );
        self.tone_guard.hold(Held {
            scenario: Some(own_text),
            ..held(
                "tg-demo-2",
                "Me responde logo!!",
                Status::Blocked(Some("complies = true: 31% < 70%".into())),
                now - 60,
            )
        });
        self.tone_guard.hold(held(
            "tg-demo-3",
            "Bom dia! Podemos conversar às 10?",
            Status::Checking,
            now,
        ));
    }

    /// The demo's scenario editor (`--demo-page tone-guard,tone-guard-scenario`),
    /// on the open chat.
    pub fn tone_guard_demo_editor(&mut self) {
        if let Some(chat) = self.open_chat.clone() {
            self.tone_guard_edit_scenario(chat, false);
        }
    }
}

/// The demo's first blocked text, checked against the sample questions:
/// two failed, two passed (#137).
#[cfg(any(test, feature = "demo"))]
fn tone_guard_demo_report() -> tg::report::Report {
    let check = |question: &str, passed, expected: &[&str], detected: (&str, f64), confidence| {
        tg::decisions::Check {
            question: question.into(),
            passed,
            expected: expected.iter().map(|answer| (*answer).to_owned()).collect(),
            detected: Some((detected.0.into(), detected.1)),
            confidence,
            threshold: tg::DEFAULT_THRESHOLD,
        }
    };
    tg::report::Report {
        checks: vec![
            check("complies", false, &["true"], ("false", 0.88), 0.12),
            check("has_profanity", true, &["false"], ("false", 0.97), 0.97),
            check("rudeness", true, &["0"], ("0", 0.74), 0.74),
            check(
                "tone",
                false,
                &["formal", "neutral"],
                ("aggressive", 0.74),
                0.26,
            ),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{Backend, LinkStatus};
    use crate::model::Chat;
    use crate::paths::AppDirs;
    use crate::settings::Settings;
    use tokio::sync::mpsc::UnboundedReceiver;

    const CHAT: &str = "15550003333@s.whatsapp.net";

    /// An app whose open chat is guarded, and its commands.
    fn guarded() -> (App, UnboundedReceiver<Command>) {
        let root = std::env::temp_dir().join(format!("parlo-tone-guard-{}", std::process::id()));
        let mut app = App::headless(AppDirs::under(&root), Settings::default()).0;
        let (backend, commands) = Backend::recording();
        app.backend = backend;
        app.link = LinkStatus::Connected;
        app.chats.push(Chat::new(CHAT.into(), "Fixture".into()));
        app.open_chat = Some(CHAT.into());
        app.settings.llm_providers = crate::llm_providers::demo_providers();
        app.settings.tone_guard.provider = Some(app.settings.llm_providers[0].id.clone());
        app.settings.tone_guard.enabled = true;
        app.settings.tone_guard.scenario = "formal".into();
        app.settings.tone_guard.compiled = Some(tg::Compiled {
            questions: questions(),
            scenario: "formal".into(),
            model: tg::DEFAULT_CLASSIFIER.into(),
            source: app.settings.tone_guard.source(),
            at: 1,
            legacy_prompt: String::new(),
        });
        // The archive answered, with no chat scenario.
        app.tone_guard.load_scenarios(Vec::new());
        (app, commands)
    }

    fn questions() -> tg::decisions::Set {
        tg::decisions::parse_compiled(tg::decisions::SAMPLE).unwrap()
    }

    fn send(app: &mut App, ctx: &egui::Context, text: &str) {
        app.apply(
            Action::SendText {
                chat: CHAT.into(),
                text: text.into(),
                quoting: None,
            },
            ctx,
        );
    }

    /// The commands sent since the last call: the ids asked about, the
    /// texts sent, the ids blocked and forgotten.
    #[derive(Debug, Default)]
    struct Sent {
        asked: Vec<String>,
        sent: Vec<String>,
        edited: Vec<String>,
        blocked: Vec<String>,
        forgotten: Vec<String>,
        /// The scenario of the questions each text was asked about with, and
        /// the chat scenario it was held with.
        prompts: Vec<(String, Option<String>)>,
        /// The scenarios sent to be compiled, and what was stored.
        compiled: Vec<(tg::Scope, String)>,
        stored: Vec<(String, Option<tg::ChatScenario>)>,
        kept: Vec<String>,
        rules: Vec<String>,
    }

    fn drain(commands: &mut UnboundedReceiver<Command>) -> Sent {
        let mut seen = Sent::default();
        while let Ok(command) = commands.try_recv() {
            match command {
                Command::ToneGuard(tg::Command::Classify {
                    held,
                    compiled,
                    threshold,
                    ..
                }) => {
                    assert_eq!(compiled.questions, questions());
                    assert_eq!(threshold, tg::DEFAULT_THRESHOLD);
                    assert!(held.preview.is_none(), "a preview is never stored");
                    seen.prompts.push((compiled.scenario, held.scenario));
                    seen.asked.push(held.id);
                }
                Command::ToneGuard(tg::Command::Compile {
                    scope, scenario, ..
                }) => seen.compiled.push((scope, scenario)),
                Command::ToneGuard(tg::Command::StoreScenario { chat, scenario }) => {
                    seen.stored.push((chat, scenario))
                }
                Command::ToneGuard(tg::Command::Hold(held)) => seen.kept.push(held.id),
                Command::ToneGuard(tg::Command::Rewrite { rules, .. }) => seen.rules.push(rules),
                Command::ToneGuard(tg::Command::Block { id, .. }) => seen.blocked.push(id),
                Command::ToneGuard(tg::Command::Forget(id)) => seen.forgotten.push(id),
                Command::SendText { text, .. } => seen.sent.push(text),
                Command::EditText { text, .. } => seen.edited.push(text),
                _ => {}
            }
        }
        seen
    }

    fn verdict(app: &mut App, id: &str, result: Result<Verdict, String>) {
        app.tone_guard_event(tg::Event::Verdict {
            id: id.into(),
            result,
        });
    }

    #[test]
    fn off_or_unguarded_sends_at_once() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        app.settings.tone_guard.enabled = false;
        send(&mut app, &ctx, "olá");
        let seen = drain(&mut commands);
        assert_eq!(seen.sent, ["olá"]);
        assert!(seen.asked.is_empty());

        app.settings.tone_guard.enabled = true;
        app.settings.tone_guard.all_chats = false;
        send(&mut app, &ctx, "oi");
        assert_eq!(
            drain(&mut commands).sent,
            ["oi"],
            "not turned on for this chat"
        );

        app.apply(
            Action::ToneGuard(tg::Action::SetChat {
                chat: CHAT.into(),
                on: true,
            }),
            &ctx,
        );
        send(&mut app, &ctx, "oi");
        let seen = drain(&mut commands);
        assert!(seen.sent.is_empty());
        assert_eq!(seen.asked.len(), 1);
    }

    #[test]
    fn an_approved_text_goes_out_and_is_forgotten() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        send(&mut app, &ctx, "Bom dia");
        let seen = drain(&mut commands);
        assert!(seen.sent.is_empty(), "nothing goes out before the verdict");
        let id = seen.asked[0].clone();
        assert_eq!(
            app.tone_guard.get(&id).map(|held| &held.status),
            Some(&Status::Checking)
        );
        verdict(&mut app, &id, Ok(Verdict::Approved));
        let seen = drain(&mut commands);
        assert_eq!(seen.sent, ["Bom dia"]);
        assert_eq!(seen.forgotten, [id.as_str()]);
        assert!(app.tone_guard.get(&id).is_none());
        // A late second verdict does nothing.
        verdict(&mut app, &id, Ok(Verdict::Approved));
        assert!(drain(&mut commands).sent.is_empty());
    }

    #[test]
    fn the_held_texts_and_the_settings_lay_out() {
        let root = tempfile::tempdir().unwrap();
        let (mut app, _events) = App::headless(AppDirs::under(root.path()), Settings::default());
        crate::demo::populate(&mut app);
        app.tone_guard_demo();
        let chat = app.open_chat.clone().expect("an open chat");
        assert_eq!(app.tone_guard.of_chat(&chat).count(), 3);
        assert!(app.tone_guard.scenario(&chat).is_some());
        let ctx = egui::Context::default();
        for page in [
            "chat",
            "tone-guard-scenario",
            "confirm",
            "settings-search=tone",
            "no-provider",
        ] {
            if page == "no-provider" {
                // No provider at all: the way to Settings > Providers.
                app.settings.llm_providers.clear();
                app.settings.tone_guard.provider = None;
            } else if page == "confirm" {
                app.apply(
                    crate::model::Action::ToneGuard(tg::Action::ConfirmRemoveScenario(
                        chat.clone(),
                    )),
                    &ctx,
                );
            } else {
                crate::demo::apply_flags(&mut app, Some(page));
            }
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1180.0, 780.0),
                    )),
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    let ctx = ui.ctx().clone();
                    app.background_frame(&ctx);
                    app.frame_ui(ui);
                });
                output.textures_delta.clear();
            }
        }
    }

    #[test]
    fn checks_and_compilations_go_to_the_provider_chosen() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        let first = app.settings.llm_providers[0].clone();
        send(&mut app, &ctx, "oi");
        let target = std::iter::from_fn(|| commands.try_recv().ok())
            .find_map(|command| match command {
                Command::ToneGuard(tg::Command::Classify { target, .. }) => Some(target),
                _ => None,
            })
            .expect("asked");
        assert_eq!(target.provider, Ok(first));

        // No provider: nothing compiles, and Settings says why.
        app.settings.tone_guard.provider = None;
        app.settings.tone_guard.scenario = "informal".into();
        app.tone_guard_compile();
        assert!(drain(&mut commands).compiled.is_empty());
        assert_eq!(
            app.settings.tone_guard.compiling,
            tg::Compiling::Failed(tg::NO_PROVIDER.into())
        );
    }

    #[test]
    fn an_earlier_setup_moves_to_a_provider_before_texts_are_checked() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        app.settings.llm_providers.clear();
        app.settings.tone_guard.provider = None;
        app.settings.tone_guard.legacy_base_url = Some(String::new());
        app.settings.tone_guard.legacy_rewrite_base_url = Some(String::new());
        send(&mut app, &ctx, "oi");
        let mut plans = Vec::new();
        let mut asked = 0;
        while let Ok(command) = commands.try_recv() {
            match command {
                Command::ToneGuard(tg::Command::Migrate(plan)) => plans.push(plan),
                Command::ToneGuard(tg::Command::Classify { .. }) => asked += 1,
                _ => {}
            }
        }
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].classifier, tg::DEFAULT_BASE_URL);
        assert_eq!(asked, 0, "the text waits for the move");
        // Asked once while it runs.
        app.apply(Action::ToneGuard(tg::Action::Migrate), &ctx);
        send(&mut app, &ctx, "tudo bem?");
        assert!(
            !std::iter::from_fn(|| commands.try_recv().ok())
                .any(|command| matches!(command, Command::ToneGuard(tg::Command::Migrate(_))))
        );

        let provider = crate::llm_providers::Provider {
            name: plans[0].names[0].clone(),
            kind: crate::llm_providers::Kind::OpenRouter,
            endpoint: tg::DEFAULT_BASE_URL.into(),
            ..Default::default()
        };
        app.tone_guard_event(tg::Event::Migrated(tg::legacy::Moved {
            classifier: Some(provider.id.clone()),
            created: vec![provider.clone()],
            ..Default::default()
        }));
        let settings = &app.settings.tone_guard;
        assert_eq!(settings.provider.as_ref(), Some(&provider.id));
        assert_eq!(settings.rewrite_provider, None);
        assert!(!tg::legacy::pending(settings));
        assert_eq!(app.settings.llm_providers, std::slice::from_ref(&provider));
        let (mut dropped, mut targets) = (false, Vec::new());
        while let Ok(command) = commands.try_recv() {
            match command {
                Command::ToneGuard(tg::Command::DropLegacyKeys) => dropped = true,
                Command::ToneGuard(tg::Command::Classify { target, .. }) => {
                    targets.push(target.provider)
                }
                _ => {}
            }
        }
        assert!(dropped, "the old keys go once their new place is filed");
        assert_eq!(targets, [Ok(provider.clone()), Ok(provider)]);
    }

    #[test]
    fn a_failed_move_keeps_the_old_setup_and_texts_move_on() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        app.settings.tone_guard.legacy_base_url = Some(String::new());
        send(&mut app, &ctx, "oi");
        let id = app.tone_guard.of_chat(CHAT).next().unwrap().id.clone();
        drain(&mut commands);
        app.tone_guard_event(tg::Event::Migrated(tg::legacy::Moved {
            error: Some(crate::llm_providers::keys::LOCKED.into()),
            ..Default::default()
        }));
        assert!(
            tg::legacy::pending(&app.settings.tone_guard),
            "tried again at the next start"
        );
        assert!(matches!(
            app.settings.tone_guard.migrating,
            tg::legacy::State::Failed(_)
        ));
        // The provider chosen meanwhile checks the text; nothing is moved again.
        assert_eq!(drain(&mut commands).asked, [id]);
        send(&mut app, &ctx, "tudo bem?");
        assert_eq!(drain(&mut commands).asked.len(), 1);
    }

    #[test]
    fn a_guard_never_set_up_drops_the_earlier_endpoints_without_the_keyring() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        app.settings.tone_guard = tg::Settings {
            legacy_base_url: Some(String::new()),
            legacy_rewrite_base_url: Some(String::new()),
            ..tg::Settings::default()
        };
        app.apply(Action::ToneGuard(tg::Action::Migrate), &ctx);
        assert!(!tg::legacy::pending(&app.settings.tone_guard));
        assert!(
            !std::iter::from_fn(|| commands.try_recv().ok())
                .any(|command| matches!(command, Command::ToneGuard(tg::Command::Migrate(_))))
        );
    }

    #[test]
    fn texts_go_out_in_the_order_they_were_sent() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        send(&mut app, &ctx, "Oi");
        send(&mut app, &ctx, "pode me ligar?");
        send(&mut app, &ctx, "obrigado");
        let asked = drain(&mut commands).asked;
        verdict(&mut app, &asked[1], Ok(Verdict::Approved));
        assert!(
            drain(&mut commands).sent.is_empty(),
            "the first is still being checked"
        );
        verdict(&mut app, &asked[0], Ok(Verdict::Approved));
        assert_eq!(drain(&mut commands).sent, ["Oi", "pode me ligar?"]);
        verdict(&mut app, &asked[2], Ok(Verdict::Approved));
        assert_eq!(drain(&mut commands).sent, ["obrigado"]);

        // A blocked text holds back nothing sent after it.
        send(&mut app, &ctx, "x");
        send(&mut app, &ctx, "y");
        let asked = drain(&mut commands).asked;
        verdict(&mut app, &asked[1], Ok(Verdict::Approved));
        verdict(&mut app, &asked[0], Ok(Verdict::Rejected(None)));
        assert_eq!(drain(&mut commands).sent, ["y"]);
    }

    #[test]
    fn a_rejected_text_stays_blocked_until_deleted() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        send(&mut app, &ctx, "seu idiota");
        let id = drain(&mut commands).asked.remove(0);
        verdict(
            &mut app,
            &id,
            Ok(Verdict::Rejected(Some("Ofensivo".into()))),
        );
        let seen = drain(&mut commands);
        assert!(seen.sent.is_empty());
        assert_eq!(seen.blocked, [id.as_str()]);
        assert_eq!(
            app.tone_guard.get(&id).map(|held| &held.status),
            Some(&Status::Blocked(Some("Ofensivo".into())))
        );
        // Block-only mode offers no rewrite.
        app.apply(Action::ToneGuard(tg::Action::Rewrite(id.clone())), &ctx);
        assert!(app.tone_guard.rewrite(&id).is_none());
        app.apply(Action::ToneGuard(tg::Action::Delete(id.clone())), &ctx);
        assert_eq!(drain(&mut commands).forgotten, [id.as_str()]);
        assert!(app.tone_guard.get(&id).is_none());
    }

    #[test]
    fn send_anyway_sends_a_blocked_text_without_checking_it_again() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        assert!(!app.settings.tone_guard.allow_send_anyway, "off by default");
        send(&mut app, &ctx, "seu idiota");
        let id = drain(&mut commands).asked.remove(0);
        verdict(
            &mut app,
            &id,
            Ok(Verdict::Rejected(Some("Ofensivo".into()))),
        );
        drain(&mut commands);
        // Off, Send anyway does nothing: the text stays blocked.
        app.apply(Action::ToneGuard(tg::Action::SendAnyway(id.clone())), &ctx);
        let seen = drain(&mut commands);
        assert!(seen.sent.is_empty() && seen.forgotten.is_empty());
        assert!(matches!(
            app.tone_guard.get(&id).map(|held| &held.status),
            Some(Status::Blocked(_))
        ));

        app.settings.tone_guard.allow_send_anyway = true;
        // A text still being checked waits for its verdict.
        send(&mut app, &ctx, "Bom dia");
        let checking = drain(&mut commands).asked.remove(0);
        app.apply(
            Action::ToneGuard(tg::Action::SendAnyway(checking.clone())),
            &ctx,
        );
        assert!(drain(&mut commands).sent.is_empty());
        assert_eq!(
            app.tone_guard.get(&checking).map(|held| &held.status),
            Some(&Status::Checking)
        );

        // On, the blocked text goes out as written, is never asked about
        // again, and its bubble goes.
        app.apply(Action::ToneGuard(tg::Action::SendAnyway(id.clone())), &ctx);
        let seen = drain(&mut commands);
        assert_eq!(seen.sent, ["seu idiota"]);
        assert!(seen.asked.is_empty(), "not checked again");
        assert!(seen.blocked.is_empty(), "not blocked again");
        assert_eq!(seen.forgotten, [id.as_str()]);
        assert!(app.tone_guard.get(&id).is_none());
        // A second click finds nothing to send.
        app.apply(Action::ToneGuard(tg::Action::SendAnyway(id.clone())), &ctx);
        assert!(drain(&mut commands).sent.is_empty());
    }

    #[test]
    fn send_anyway_applies_a_blocked_edit() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        app.settings.tone_guard.allow_send_anyway = true;
        app.tone_guard.hold(Held {
            id: "edit".into(),
            chat: CHAT.into(),
            text: "corrigido, idiota".into(),
            quoting: None,
            mentions: Vec::new(),
            editing: Some("ORIGINAL".into()),
            preview: None,
            status: Status::Blocked(None),
            scenario: None,
            at: 1,
        });
        app.apply(
            Action::ToneGuard(tg::Action::SendAnyway("edit".into())),
            &ctx,
        );
        let seen = drain(&mut commands);
        assert_eq!(seen.edited, ["corrigido, idiota"]);
        assert!(seen.sent.is_empty() && seen.asked.is_empty());
        assert_eq!(seen.forgotten, ["edit"]);
    }

    #[test]
    fn a_failure_blocks_unless_the_guard_fails_open() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        send(&mut app, &ctx, "a");
        let id = drain(&mut commands).asked.remove(0);
        verdict(&mut app, &id, Err(crate::llm_providers::NO_KEY.into()));
        let seen = drain(&mut commands);
        assert!(seen.sent.is_empty());
        assert_eq!(seen.blocked, [id.as_str()]);

        app.settings.tone_guard.fail_open = true;
        send(&mut app, &ctx, "b");
        let id = drain(&mut commands).asked.remove(0);
        verdict(&mut app, &id, Err(crate::llm_providers::NO_KEY.into()));
        assert_eq!(drain(&mut commands).sent, ["b"]);
    }

    #[test]
    fn a_rewrite_waits_for_approval_and_goes_to_the_composer() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        app.settings.tone_guard.mode = tg::Mode::BlockAndRewrite;
        send(&mut app, &ctx, "seu idiota");
        let id = drain(&mut commands).asked.remove(0);
        verdict(&mut app, &id, Ok(Verdict::Rejected(None)));
        app.apply(Action::ToneGuard(tg::Action::Rewrite(id.clone())), &ctx);
        let mut asked = false;
        while let Ok(command) = commands.try_recv() {
            if let Command::ToneGuard(tg::Command::Rewrite {
                id: asked_id,
                rules,
                ..
            }) = command
            {
                assert_eq!(asked_id, id);
                assert_eq!(rules, "formal");
                asked = true;
            }
        }
        assert!(asked);
        assert_eq!(app.tone_guard.rewrite(&id), Some(&Rewrite::Asking));
        app.tone_guard_event(tg::Event::Rewritten {
            id: id.clone(),
            result: Ok("Prezado, por favor.".into()),
        });
        // Nothing is sent by the rewrite itself.
        assert!(drain(&mut commands).sent.is_empty());
        app.composer = "typing".into();
        app.apply(Action::ToneGuard(tg::Action::UseRewrite(id.clone())), &ctx);
        assert!(
            app.tone_guard.get(&id).is_some(),
            "a busy composer keeps it"
        );
        app.composer.clear();
        app.apply(Action::ToneGuard(tg::Action::UseRewrite(id.clone())), &ctx);
        assert_eq!(app.composer, "Prezado, por favor.");
        assert!(app.tone_guard.get(&id).is_none());
        let seen = drain(&mut commands);
        assert!(seen.sent.is_empty());
        assert_eq!(seen.forgotten, [id]);
    }

    #[test]
    fn a_rewrite_is_told_what_the_failed_questions_ask() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        app.settings.tone_guard.mode = tg::Mode::BlockAndRewrite;
        send(&mut app, &ctx, "seu idiota");
        let id = drain(&mut commands).asked.remove(0);
        verdict(
            &mut app,
            &id,
            Ok(Verdict::Rejected(Some(
                "has_profanity = false: 7% < 70%".into(),
            ))),
        );
        assert_eq!(
            app.tone_guard.get(&id).map(|held| &held.status),
            Some(&Status::Blocked(Some(
                "has_profanity = false: 7% < 70%".into()
            ))),
            "the bubble names the question and its probability"
        );
        app.apply(Action::ToneGuard(tg::Action::Rewrite(id.clone())), &ctx);
        let reason = std::iter::from_fn(|| commands.try_recv().ok())
            .find_map(|command| match command {
                Command::ToneGuard(tg::Command::Rewrite { reason, .. }) => Some(reason),
                _ => None,
            })
            .expect("a rewrite asked");
        assert_eq!(
            reason.as_deref(),
            Some("A mensagem tem palavrões ou xingamentos? (has_profanity = false: 7% < 70%)")
        );
    }

    #[test]
    fn questions_left_by_an_earlier_build_are_compiled_again_once() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        // An earlier build's prompt reads as nothing compiled.
        app.settings.tone_guard.compiled = None;
        let compiles = |commands: &mut UnboundedReceiver<Command>| {
            std::iter::from_fn(|| commands.try_recv().ok())
                .filter(|command| {
                    matches!(command, Command::ToneGuard(tg::Command::Compile { .. }))
                })
                .count()
        };
        app.apply(Action::ToneGuard(tg::Action::Load), &ctx);
        assert_eq!(compiles(&mut commands), 1);
        app.apply(Action::ToneGuard(tg::Action::Load), &ctx);
        assert_eq!(compiles(&mut commands), 0, "once");
        // Up to date, or off: nothing to compile.
        let (mut app, mut commands) = guarded();
        app.apply(Action::ToneGuard(tg::Action::Load), &ctx);
        assert_eq!(compiles(&mut commands), 0);
    }

    #[test]
    fn the_threshold_in_settings_goes_with_each_check() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        app.settings.tone_guard.threshold = 0.9;
        send(&mut app, &ctx, "Bom dia");
        let threshold =
            std::iter::from_fn(|| commands.try_recv().ok()).find_map(|command| match command {
                Command::ToneGuard(tg::Command::Classify { threshold, .. }) => Some(threshold),
                _ => None,
            });
        assert_eq!(threshold, Some(0.9));
    }

    #[test]
    fn texts_left_waiting_move_on_when_their_chat_is_drawn_again() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        app.settings.tone_guard.compiled = None;
        // Another account compiles: this one's text waits.
        app.settings.tone_guard.compiling = tg::Compiling::Running(app.account().id.clone());
        send(&mut app, &ctx, "oi");
        let seen = drain(&mut commands);
        assert!(seen.sent.is_empty() && seen.asked.is_empty());
        assert!(app.tone_guard.has_waiting());
        // That compilation ended on the other account.
        app.settings.tone_guard.compiled = Some(tg::Compiled {
            questions: questions(),
            scenario: "formal".into(),
            model: tg::DEFAULT_CLASSIFIER.into(),
            source: app.settings.tone_guard.source(),
            at: 1,
            legacy_prompt: String::new(),
        });
        app.settings.tone_guard.compiling = tg::Compiling::Idle;
        app.apply(Action::ToneGuard(tg::Action::Load), &ctx);
        assert_eq!(drain(&mut commands).asked.len(), 1);
        assert!(!app.tone_guard.has_waiting());

        // Or it failed there: blocked here, never sent.
        let (mut app, mut commands) = guarded();
        app.settings.tone_guard.compiled = None;
        app.settings.tone_guard.compiling = tg::Compiling::Running(app.account().id.clone());
        send(&mut app, &ctx, "oi");
        drain(&mut commands);
        app.settings.tone_guard.compiling =
            tg::Compiling::Failed(crate::llm_providers::NO_KEY.into());
        app.apply(Action::ToneGuard(tg::Action::Load), &ctx);
        let seen = drain(&mut commands);
        assert_eq!(seen.blocked.len(), 1);
        assert!(seen.sent.is_empty());
    }

    #[test]
    fn checks_use_the_model_the_questions_were_compiled_for() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        // Typed, not compiled yet.
        app.settings.tone_guard.classifier_model = "typesafe/jev-1.14".into();
        send(&mut app, &ctx, "Bom dia");
        let model =
            std::iter::from_fn(|| commands.try_recv().ok()).find_map(|command| match command {
                Command::ToneGuard(tg::Command::Classify { target, .. }) => Some(target.model),
                _ => None,
            });
        assert_eq!(model.as_deref(), Some(tg::DEFAULT_CLASSIFIER));
    }

    #[test]
    fn a_first_compilation_ties_the_untouched_threshold_to_its_classifier() {
        let (mut app, _commands) = guarded();
        app.settings.tone_guard.compiled = None;
        app.tone_guard_event(tg::Event::Compiled {
            scope: tg::Scope::Global,
            source: app.settings.tone_guard.source(),
            scenario: "formal".into(),
            classifier: "typesafe/jev-1.13".into(),
            result: Ok(questions()),
        });
        assert_eq!(app.settings.tone_guard.threshold_model, "typesafe/jev-1.13");
        // A later default compiles for another model: review asked.
        app.tone_guard_event(tg::Event::Compiled {
            scope: tg::Scope::Global,
            source: app.settings.tone_guard.source(),
            scenario: "formal".into(),
            classifier: "typesafe/jev-1.14".into(),
            result: Ok(questions()),
        });
        assert!(app.settings.tone_guard.threshold_stale());
    }

    #[test]
    fn an_edit_is_held_and_applied_only_once_approved() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        app.editing = Some("m1".into());
        send(&mut app, &ctx, "versão nova");
        let seen = drain(&mut commands);
        assert!(seen.edited.is_empty());
        assert!(app.editing.is_none());
        let id = seen.asked[0].clone();
        assert_eq!(
            app.tone_guard
                .get(&id)
                .and_then(|held| held.editing.clone()),
            Some("m1".into())
        );
        verdict(&mut app, &id, Ok(Verdict::Approved));
        assert_eq!(drain(&mut commands).edited, ["versão nova"]);
    }

    #[test]
    fn texts_still_checking_after_a_restart_are_checked_again() {
        let (mut app, mut commands) = guarded();
        let held = |id: &str, status| Held {
            id: id.into(),
            chat: CHAT.into(),
            text: "t".into(),
            quoting: None,
            mentions: Vec::new(),
            editing: None,
            preview: None,
            status,
            at: 1,
            scenario: None,
        };
        app.tone_guard_event(tg::Event::Loaded {
            held: vec![
                held("a", Status::Checking),
                held("b", Status::Blocked(None)),
            ],
            scenarios: Vec::new(),
        });
        let seen = drain(&mut commands);
        assert_eq!(seen.asked, ["a"]);
        assert!(seen.sent.is_empty());

        // Questions not compiled yet: it waits for them.
        app.settings.tone_guard.compiled = None;
        app.tone_guard_event(tg::Event::Loaded {
            held: vec![held("c", Status::Checking)],
            scenarios: Vec::new(),
        });
        let seen = drain(&mut commands);
        assert!(seen.blocked.is_empty() && seen.sent.is_empty());
        app.tone_guard_event(tg::Event::Compiled {
            scope: tg::Scope::Global,
            source: app.settings.tone_guard.source(),
            scenario: "formal".into(),
            classifier: tg::DEFAULT_CLASSIFIER.into(),
            result: Ok(questions()),
        });
        assert_eq!(drain(&mut commands).asked, ["c"]);

        // Nothing to compile: blocked, never sent.
        app.settings.tone_guard.compiled = None;
        app.settings.tone_guard.scenario.clear();
        app.tone_guard_event(tg::Event::Loaded {
            held: vec![held("d", Status::Checking)],
            scenarios: Vec::new(),
        });
        let seen = drain(&mut commands);
        assert_eq!(seen.blocked, ["d"], "no questions: blocked, never sent");
    }

    #[test]
    fn a_scenario_not_compiled_yet_holds_texts_until_it_is() {
        let ctx = egui::Context::default();
        // After an upgrade: a scenario, no questions.
        let (mut app, mut commands) = guarded();
        app.settings.tone_guard.compiled = None;
        let compile_and_hold = |commands: &mut UnboundedReceiver<Command>| {
            let (mut compiles, mut holds) = (0, 0);
            while let Ok(command) = commands.try_recv() {
                match command {
                    Command::ToneGuard(tg::Command::Compile { .. }) => compiles += 1,
                    Command::ToneGuard(tg::Command::Hold(_)) => holds += 1,
                    Command::SendText { .. } => panic!("sent unchecked"),
                    _ => {}
                }
            }
            (compiles, holds)
        };
        send(&mut app, &ctx, "seu idiota");
        assert_eq!(compile_and_hold(&mut commands), (1, 1));
        let id = app.tone_guard.of_chat(CHAT).next().unwrap().id.clone();
        assert_eq!(
            app.tone_guard.get(&id).map(|held| &held.status),
            Some(&Status::Checking)
        );
        app.tone_guard_event(tg::Event::Compiled {
            scope: tg::Scope::Global,
            source: app.settings.tone_guard.source(),
            scenario: "formal".into(),
            classifier: tg::DEFAULT_CLASSIFIER.into(),
            result: Ok(questions()),
        });
        assert_eq!(drain(&mut commands).asked, [id.as_str()]);
        assert_eq!(
            app.settings
                .tone_guard
                .compiled()
                .map(|compiled| compiled.model.as_str()),
            Some(tg::DEFAULT_CLASSIFIER)
        );

        // A compilation that fails blocks what waited, failing closed.
        let (mut app, mut commands) = guarded();
        app.settings.tone_guard.compiled = None;
        send(&mut app, &ctx, "oi");
        compile_and_hold(&mut commands);
        let id = app.tone_guard.of_chat(CHAT).next().unwrap().id.clone();
        app.tone_guard_event(tg::Event::Compiled {
            scope: tg::Scope::Global,
            source: app.settings.tone_guard.source(),
            scenario: "formal".into(),
            classifier: tg::DEFAULT_CLASSIFIER.into(),
            result: Err(crate::llm_providers::NO_KEY.into()),
        });
        let seen = drain(&mut commands);
        assert!(seen.sent.is_empty());
        assert_eq!(seen.blocked, [id.as_str()]);

        // Failing open, it goes out unchecked at once.
        let (mut app, mut commands) = guarded();
        app.settings.tone_guard.compiled = None;
        app.settings.tone_guard.fail_open = true;
        send(&mut app, &ctx, "oi");
        assert_eq!(drain(&mut commands).sent, ["oi"]);
    }

    #[test]
    fn a_failed_compilation_is_not_tried_again_on_each_send() {
        let ctx = egui::Context::default();
        let compiles = |commands: &mut UnboundedReceiver<Command>| {
            std::iter::from_fn(|| commands.try_recv().ok())
                .filter(|command| {
                    matches!(command, Command::ToneGuard(tg::Command::Compile { .. }))
                })
                .count()
        };
        for fail_open in [false, true] {
            let (mut app, mut commands) = guarded();
            app.settings.tone_guard.compiled = None;
            app.settings.tone_guard.fail_open = fail_open;
            app.settings.tone_guard.compiling =
                tg::Compiling::Failed(crate::llm_providers::NO_KEY.into());
            send(&mut app, &ctx, "oi");
            send(&mut app, &ctx, "tudo bem?");
            assert_eq!(compiles(&mut commands), 0, "every attempt is paid");
            assert!(!app.tone_guard.has_waiting());
            // A save tries again.
            app.apply(
                Action::ToneGuard(tg::Action::SaveScenario("formal".into())),
                &ctx,
            );
            assert_eq!(compiles(&mut commands), 1);
        }
    }

    #[test]
    fn a_compilation_moves_on_the_texts_another_account_is_holding() {
        let ctx = egui::Context::default();
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = guarded();
        let (mut second, _events) = crate::account::Account::detached(
            &AppDirs::under(directory.path()),
            crate::model::AccountId::parse("2").unwrap(),
            crate::settings::AccountSettings::default(),
        )
        .unwrap();
        let (backend, mut second_commands) = Backend::recording();
        second.backend = backend;
        second.link = LinkStatus::Connected;
        second.chats.push(Chat::new(CHAT.into(), "Fixture".into()));
        // Its archive answered, with no chat scenario.
        second.tone_guard.load_scenarios(Vec::new());
        app.accounts.push(second);
        app.settings.tone_guard.compiled = None;
        // The second account sends while nothing is compiled: its text waits.
        app.active = 1;
        send(&mut app, &ctx, "bom dia");
        app.active = 0;
        drain(&mut commands);
        drain(&mut second_commands);
        assert!(app.accounts[1].tone_guard.has_waiting());
        // The compilation ends on the first account, the one on screen.
        app.tone_guard_event(tg::Event::Compiled {
            scope: tg::Scope::Global,
            source: app.settings.tone_guard.source(),
            scenario: "formal".into(),
            classifier: tg::DEFAULT_CLASSIFIER.into(),
            result: Ok(questions()),
        });
        app.apply_actions(&ctx);
        assert!(!app.accounts[1].tone_guard.has_waiting());
        assert_eq!(drain(&mut second_commands).asked.len(), 1);
        assert!(drain(&mut commands).asked.is_empty());
    }

    #[test]
    fn saving_compiles_only_a_changed_scenario_and_a_failure_keeps_the_questions() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        let compiles = |commands: &mut UnboundedReceiver<Command>| {
            let mut count = 0;
            while let Ok(command) = commands.try_recv() {
                if matches!(command, Command::ToneGuard(tg::Command::Compile { .. })) {
                    count += 1;
                }
            }
            count
        };
        app.apply(
            Action::ToneGuard(tg::Action::SaveScenario("formal".into())),
            &ctx,
        );
        assert_eq!(compiles(&mut commands), 0, "unchanged: not compiled again");
        app.apply(
            Action::ToneGuard(tg::Action::SaveScenario("formal e amistoso".into())),
            &ctx,
        );
        assert_eq!(compiles(&mut commands), 1);
        assert!(matches!(
            app.settings.tone_guard.compiling,
            tg::Compiling::Running(_)
        ));
        let source = app.settings.tone_guard.source();
        app.tone_guard_event(tg::Event::Compiled {
            scope: tg::Scope::Global,
            source: source.clone(),
            scenario: "formal e amistoso".into(),
            classifier: tg::DEFAULT_CLASSIFIER.into(),
            result: Err("boom".into()),
        });
        assert_eq!(
            app.settings
                .tone_guard
                .compiled()
                .map(|c| c.scenario.as_str()),
            Some("formal"),
            "a failure keeps the questions in use"
        );
        assert!(matches!(
            app.settings.tone_guard.compiling,
            tg::Compiling::Failed(_)
        ));
        app.apply(Action::ToneGuard(tg::Action::Compile), &ctx);
        assert_eq!(compiles(&mut commands), 1);
        app.tone_guard_event(tg::Event::Compiled {
            scope: tg::Scope::Global,
            source,
            scenario: "formal e amistoso".into(),
            classifier: tg::DEFAULT_CLASSIFIER.into(),
            result: Ok(questions()),
        });
        assert_eq!(
            app.settings
                .tone_guard
                .compiled()
                .map(|c| c.scenario.as_str()),
            Some("formal e amistoso")
        );
        assert!(app.settings.tone_guard.up_to_date());
        // A new classifier compiles again.
        app.settings.tone_guard.classifier_model = "other".into();
        app.apply(Action::ToneGuard(tg::Action::Compile), &ctx);
        assert_eq!(compiles(&mut commands), 1);
    }

    fn save_own(app: &mut App, ctx: &egui::Context, text: &str) {
        app.apply(
            Action::ToneGuard(tg::Action::SaveChatScenario {
                chat: CHAT.into(),
                text: text.into(),
            }),
            ctx,
        );
    }

    fn own_source(app: &App) -> String {
        app.tone_guard
            .scenario(CHAT)
            .expect("a scenario")
            .source(&app.settings.tone_guard)
    }

    #[test]
    fn a_chat_without_its_own_scenario_uses_the_global_questions() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        send(&mut app, &ctx, "Bom dia");
        assert_eq!(drain(&mut commands).prompts, [("formal".to_owned(), None)]);
    }

    #[test]
    fn a_chat_scenario_replaces_the_global_one_once_compiled() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        app.settings.tone_guard.mode = tg::Mode::BlockAndRewrite;
        save_own(&mut app, &ctx, "  informal  ");
        let seen = drain(&mut commands);
        assert_eq!(
            seen.compiled,
            [(tg::Scope::Chat(CHAT.into()), "informal".to_owned())]
        );
        assert_eq!(seen.stored.len(), 1, "kept before it compiles");

        // Sent while it compiles: it waits, kept, and the global questions
        // never stand in.
        send(&mut app, &ctx, "e aí");
        let seen = drain(&mut commands);
        assert!(seen.asked.is_empty() && seen.sent.is_empty());
        assert_eq!(seen.kept.len(), 1);
        assert!(app.tone_guarded(CHAT));

        let source = own_source(&app);
        app.tone_guard_event(tg::Event::Compiled {
            scope: tg::Scope::Chat(CHAT.into()),
            source,
            scenario: "informal".into(),
            classifier: tg::DEFAULT_CLASSIFIER.into(),
            result: Ok(questions()),
        });
        let seen = drain(&mut commands);
        assert_eq!(
            seen.prompts,
            [("informal".to_owned(), Some("informal".to_owned()))],
            "the waiting text is checked against the chat's questions alone"
        );
        assert_eq!(
            seen.stored[0]
                .1
                .as_ref()
                .and_then(|own| own.compiled.clone())
                .map(|c| c.scenario),
            Some("informal".into())
        );
        let id = seen.asked[0].clone();
        verdict(&mut app, &id, Ok(Verdict::Rejected(Some("frio".into()))));
        assert_eq!(
            app.tone_guard
                .get(&id)
                .and_then(|held| held.scenario.clone()),
            Some("informal".into()),
            "the blocked text says which scenario judged it"
        );
        // The rewrite follows the scenario that blocked it.
        app.apply(Action::ToneGuard(tg::Action::Rewrite(id)), &ctx);
        assert_eq!(drain(&mut commands).rules, ["informal"]);

        // Removing it asks first, and removes nothing until confirmed.
        app.apply(
            Action::ToneGuard(tg::Action::ConfirmRemoveScenario(CHAT.into())),
            &ctx,
        );
        assert!(matches!(
            app.dialog,
            Some(crate::model::Dialog::ToneGuardScenario(_))
        ));
        assert!(
            app.tone_guard
                .editor
                .as_ref()
                .is_some_and(|editor| editor.confirm_remove)
        );
        assert!(app.tone_guard.scenario(CHAT).is_some());
        assert!(drain(&mut commands).stored.is_empty());
        // Removing it goes back to the global questions.
        app.apply(
            Action::ToneGuard(tg::Action::RemoveChatScenario(CHAT.into())),
            &ctx,
        );
        assert_eq!(drain(&mut commands).stored, [(CHAT.to_owned(), None)]);
        send(&mut app, &ctx, "oi");
        assert_eq!(drain(&mut commands).prompts, [("formal".to_owned(), None)]);
    }

    #[test]
    fn editing_a_chat_scenario_invalidates_its_questions_and_reuses_known_ones() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        save_own(&mut app, &ctx, "informal");
        let source = own_source(&app);
        app.tone_guard_event(tg::Event::Compiled {
            scope: tg::Scope::Chat(CHAT.into()),
            source,
            scenario: "informal".into(),
            classifier: tg::DEFAULT_CLASSIFIER.into(),
            result: Ok(questions()),
        });
        drain(&mut commands);
        // Saving it unchanged compiles nothing.
        save_own(&mut app, &ctx, "informal");
        assert!(drain(&mut commands).compiled.is_empty());

        // An edit drops the questions and compiles again.
        save_own(&mut app, &ctx, "informal, curto");
        assert_eq!(drain(&mut commands).compiled.len(), 1);
        assert!(app.tone_guard.scenario(CHAT).unwrap().compiled.is_none());
        // An answer for the older text is not taken: it compiles again.
        let stale = app.settings.tone_guard.source();
        app.tone_guard_event(tg::Event::Compiled {
            scope: tg::Scope::Chat(CHAT.into()),
            source: stale,
            scenario: "informal".into(),
            classifier: tg::DEFAULT_CLASSIFIER.into(),
            result: Ok(questions()),
        });
        assert!(app.tone_guard.scenario(CHAT).unwrap().compiled.is_none());
        assert_eq!(drain(&mut commands).compiled.len(), 1);

        // The global scenario's text takes its questions, without a model.
        save_own(&mut app, &ctx, "formal");
        let seen = drain(&mut commands);
        assert!(seen.compiled.is_empty());
        assert_eq!(
            app.tone_guard
                .scenario(CHAT)
                .and_then(|own| own.compiled.as_ref())
                .map(|compiled| compiled.scenario.as_str()),
            Some("formal")
        );

        // A new classifier compiles the chat's scenario again, keeping the
        // questions in use meanwhile.
        app.settings.tone_guard.classifier_model = "other".into();
        app.apply(Action::ToneGuard(tg::Action::Compile), &ctx);
        let seen = drain(&mut commands);
        assert!(
            seen.compiled
                .contains(&(tg::Scope::Chat(CHAT.into()), "formal".to_owned()))
        );
        send(&mut app, &ctx, "x");
        assert_eq!(
            drain(&mut commands).prompts,
            [("formal".to_owned(), Some("formal".to_owned()))]
        );
    }

    #[test]
    fn a_chat_scenario_that_fails_to_compile_blocks_unless_failing_open() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        save_own(&mut app, &ctx, "informal");
        send(&mut app, &ctx, "a");
        let source = own_source(&app);
        app.tone_guard_event(tg::Event::Compiled {
            scope: tg::Scope::Chat(CHAT.into()),
            source,
            scenario: "informal".into(),
            classifier: tg::DEFAULT_CLASSIFIER.into(),
            result: Err("boom".into()),
        });
        let seen = drain(&mut commands);
        assert_eq!(
            seen.blocked.len(),
            1,
            "never checked with the global questions"
        );
        assert!(seen.asked.is_empty() && seen.sent.is_empty());

        app.settings.tone_guard.fail_open = true;
        send(&mut app, &ctx, "b");
        assert_eq!(drain(&mut commands).sent, ["b"]);
    }

    #[test]
    fn a_scenario_without_the_guard_on_for_the_chat_does_nothing() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        app.settings.tone_guard.all_chats = false;
        save_own(&mut app, &ctx, "formal");
        drain(&mut commands);
        send(&mut app, &ctx, "oi");
        let seen = drain(&mut commands);
        assert_eq!(seen.sent, ["oi"]);
        assert!(seen.asked.is_empty());
    }

    #[test]
    fn texts_sent_before_the_archive_answers_wait_for_the_chat_scenario() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = guarded();
        app.tone_guard = Default::default();
        send(&mut app, &ctx, "oi");
        let seen = drain(&mut commands);
        assert!(seen.asked.is_empty());
        assert_eq!(seen.kept.len(), 1);
        let mut own = tg::ChatScenario {
            text: "informal".into(),
            compiled: None,
        };
        own.compiled = Some(tg::Compiled {
            questions: questions(),
            scenario: "informal".into(),
            model: tg::DEFAULT_CLASSIFIER.into(),
            source: own.source(&app.settings.tone_guard),
            at: 1,
            legacy_prompt: String::new(),
        });
        app.tone_guard_event(tg::Event::Loaded {
            held: Vec::new(),
            scenarios: vec![(CHAT.into(), own)],
        });
        assert_eq!(
            drain(&mut commands).prompts,
            [("informal".to_owned(), Some("informal".to_owned()))]
        );
    }
}
