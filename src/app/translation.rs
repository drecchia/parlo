//! Parlo (fork): the window's side of translation ([`crate::translation`]):
//! the views' actions, the worker's answers, and text typed in a chat that
//! translates automatically, which waits for its translation before it goes
//! out. A chat holds one such text at most: a send meanwhile is refused and
//! its text stays in the composer. Nothing goes out without a click but a
//! translation that came back with the preview off
//! ([`sends_without_approval`]); a failure sends nothing, and the strip
//! above the composer says why. Approved text passes the checks a send from
//! the composer passes (lock, block list, quote) before it leaves the
//! strip, so a refusal keeps it there; it goes out with its own quote, edit
//! and mentions, and leaves the composer as it is.

use super::{App, ComposerMention};
use crate::backend::Command;
use crate::model::{AccountId, ChatId, ReplyTarget};
use crate::translation::i18n::{error_text, gettext};
use crate::translation::window::{Kind, Outgoing, Status, sends_without_approval};
use crate::translation::{self as tr, Answer, ChatLanguages, Job, Mode, Subject, Usage};

impl App {
    /// A chat's automatic translation, when translation is on and the chat
    /// uses it, with our language filled in.
    pub(crate) fn auto_translation(&self, chat: &str) -> Option<ChatLanguages> {
        if !self.settings.translation.enabled {
            return None;
        }
        let mut languages = self
            .account()
            .settings
            .translation_chats
            .get(chat)
            .filter(|languages| languages.on && !languages.contact.trim().is_empty())?
            .clone();
        if languages.mine.trim().is_empty() {
            languages.mine = self.settings.translation.mine(self.locale);
        }
        Some(languages)
    }

    /// Holds text typed in a chat that translates automatically until its
    /// translation is back, or hands it on untouched (`Some`) to be sent as
    /// it is: elsewhere, and when it has nothing to translate.
    pub(super) fn translate_outgoing(
        &mut self,
        chat: ChatId,
        text: String,
        quoting: Option<ReplyTarget>,
    ) -> Option<(ChatId, String, Option<ReplyTarget>)> {
        if self.translation.held(&chat).is_some() {
            self.refuse_while_held(&chat, text);
            return None;
        }
        let Some(languages) = self.auto_translation(&chat) else {
            return Some((chat, text, quoting));
        };
        if !tr::needs_model(&text) {
            return Some((chat, text, quoting));
        }
        let outgoing = Outgoing {
            chat: chat.clone(),
            serial: 0,
            original: text.trim().to_owned(),
            mentions: std::mem::take(&mut self.composer_mentions),
            kind: Kind::Text {
                quoting,
                editing: self.editing.take(),
            },
            target: languages.contact,
            status: Status::Pending,
        };
        self.translation.hold(outgoing);
        self.reply_to = None;
        self.ask_outgoing(&chat);
        None
    }

    /// The caption of staged attachments, held like text (see
    /// [`Self::translate_outgoing`]) with the message they reply to; the
    /// attachments wait in the composer.
    pub(super) fn translate_caption(
        &mut self,
        account: AccountId,
        chat: ChatId,
        caption: String,
        mentions: Vec<ComposerMention>,
    ) -> Option<(AccountId, ChatId, String, Vec<ComposerMention>)> {
        if account != self.account().id {
            return Some((account, chat, caption, mentions));
        }
        if self.translation.held(&chat).is_some() {
            // Not even the attachments alone: they would go before it.
            self.refuse_while_held(&chat, caption);
            return None;
        }
        let languages = self.auto_translation(&chat);
        let Some(languages) = languages.filter(|_| tr::needs_model(&caption)) else {
            return Some((account, chat, caption, mentions));
        };
        if self.pending.is_empty() {
            return Some((account, chat, caption, mentions));
        }
        let outgoing = Outgoing {
            chat: chat.clone(),
            serial: 0,
            original: caption.trim().to_owned(),
            mentions,
            kind: Kind::Caption {
                account,
                quoting: self.reply_to.take(),
            },
            target: languages.contact,
            status: Status::Pending,
        };
        self.translation.hold(outgoing);
        self.ask_outgoing(&chat);
        None
    }

    /// A send while the chat holds text: refused, its text back in the
    /// composer.
    fn refuse_while_held(&mut self, chat: &str, text: String) {
        if self.open_chat.as_deref() == Some(chat) && self.composer.trim().is_empty() {
            self.composer = text;
            self.focus_composer = true;
        } else {
            self.restore_text(chat, text);
        }
        self.toast_error(gettext(
            self.locale,
            "Send or edit the translation waiting above first. Your text is back in the composer.",
        ));
    }

    /// Sends approved text with its own edit target, mentions and quote,
    /// leaving what the composer holds now as it is. Returns the text as it
    /// goes out, mentions encoded, which the sent message holds.
    fn send_released(
        &mut self,
        chat: &str,
        text: &str,
        outgoing: (Option<String>, Vec<ComposerMention>, Option<ReplyTarget>),
        send: impl FnOnce(&mut Self),
    ) -> String {
        let (editing, mentions, quoting) = outgoing;
        let editing = std::mem::replace(&mut self.editing, editing);
        let typed = std::mem::replace(&mut self.composer_mentions, mentions.clone());
        let reply_to = std::mem::replace(&mut self.reply_to, quoting);
        let (emoji_start, mention_start) = (self.emoji_start, self.mention_start);
        let (encoded, _) = self.encode_composer_mentions(chat, text.trim().to_owned());
        self.composer_mentions = mentions;
        send(self);
        self.editing = editing;
        self.composer_mentions = typed;
        self.reply_to = reply_to;
        self.emoji_start = emoji_start;
        self.mention_start = mention_start;
        // Sending cleared the chat's stored draft: what is typed now stays,
        // in the open composer or parked for a chat not open.
        let draft = if self.open_chat.as_deref() == Some(chat) {
            Some(&self.composer)
        } else {
            self.drafts.get(chat)
        };
        if let Some(draft) = draft.filter(|draft| !draft.trim().is_empty()) {
            self.store_draft(chat, draft);
        }
        encoded
    }

    /// Sends the chat's text waiting to go out to the worker for
    /// translation.
    fn ask_outgoing(&mut self, chat: &str) {
        let Some(outgoing) = self.translation.held(chat) else {
            return;
        };
        let job = Job {
            chat: outgoing.chat.clone(),
            subject: Subject::Draft(outgoing.serial),
            text: outgoing.original.clone(),
            target: outgoing.target.clone(),
            mode: Mode::Draft,
            config: self.translation_config(),
        };
        self.backend
            .send(Command::Translation(tr::Command::Translate(job)));
    }

    /// Why the chat's text waiting to go out cannot go now, if it cannot:
    /// the checks a send from the composer passes. It then stays held.
    fn refuse_outgoing(&self, outgoing: &Outgoing) -> Option<std::borrow::Cow<'static, str>> {
        let chat = outgoing.chat.as_str();
        let quoting = match &outgoing.kind {
            Kind::Text { quoting, .. } | Kind::Caption { quoting, .. } => quoting.as_ref(),
        };
        if self.blocklist.contains(chat) {
            Some(crate::i18n::gettext(
                self.locale,
                "Unblock this contact to send messages.",
            ))
        } else if quoting.is_some_and(|target| !self.reply_source_visible(target, chat)) {
            Some(gettext(
                self.locale,
                "The message it replies to is gone. Edit it to send it without the reply.",
            ))
        } else {
            None
        }
    }

    /// Sends the chat's text waiting to go out, its translation or as
    /// typed. While locked, refused (see [`Self::refuse_outgoing`]), or a
    /// caption whose chat is not open, it stays held; once the chat no
    /// longer translates, nothing is sent and the text goes back to the
    /// composer.
    fn send_outgoing(&mut self, chat: &str, translated: bool) {
        let Some(outgoing) = self.translation.held(chat) else {
            return;
        };
        let text = match (&outgoing.status, translated) {
            (Status::Done(Answer::Text(text)), true) => text.clone(),
            (_, false) => outgoing.original.clone(),
            // Nothing translated to send.
            _ => return,
        };
        if self.app_lock.is_locked() {
            return;
        }
        if let Some(refusal) = self.refuse_outgoing(outgoing) {
            self.toast_error(refusal);
            return;
        }
        let caption = matches!(outgoing.kind, Kind::Caption { .. });
        // A caption goes with the chat's staged attachments, which only its
        // open composer holds.
        if caption && self.open_chat.as_deref() != Some(chat) {
            return;
        }
        let Some(outgoing) = self.translation.take(chat) else {
            return;
        };
        if caption && self.pending.is_empty() {
            self.edit_outgoing(outgoing);
            self.toast_error(gettext(
                self.locale,
                "The attachments are gone, so nothing was sent. Your caption is back in the composer.",
            ));
            return;
        }
        let Some(languages) = self.auto_translation(chat) else {
            self.edit_outgoing(outgoing);
            self.toast_error(gettext(
                self.locale,
                "Automatic translation is off, so nothing was sent. Your text is back in the composer.",
            ));
            return;
        };
        let original = outgoing.original.clone();
        let chat = outgoing.chat.clone();
        let (sent, edited) = match outgoing.kind {
            Kind::Text { quoting, editing } => {
                let edited = editing.clone();
                let state = (editing, outgoing.mentions, None);
                let text_sent = text.clone();
                let sent = self.send_released(&chat, &text, state, |app| {
                    app.send_held_text(chat.clone(), text_sent, quoting);
                });
                (sent, edited)
            }
            Kind::Caption { account, quoting } => {
                let selected = outgoing.mentions.clone();
                let state = (None, outgoing.mentions, quoting);
                let caption = text.clone();
                let sent = self.send_released(&chat, &text, state, |app| {
                    app.send_pending(account, chat.clone(), caption, selected);
                });
                (sent, None)
            }
        };
        if text != original {
            // Our own message reads as what we wrote, with no request. Sent
            // after the message, so the worker finds it stored.
            self.backend.send(Command::Translation(tr::Command::Seed {
                chat,
                edited,
                text: sent,
                target: languages.mine,
                model: self.translation_config().model,
                answer: Answer::Text(original),
            }));
        }
    }

    /// Puts text that was waiting to go out back in its chat's composer,
    /// with its quote, edit and mentions when that composer is open.
    fn edit_outgoing(&mut self, outgoing: Outgoing) {
        if self.open_chat.as_deref() != Some(outgoing.chat.as_str()) {
            self.restore_text(&outgoing.chat, outgoing.original);
            return;
        }
        self.composer = if self.composer.trim().is_empty() {
            outgoing.original
        } else {
            format!("{} {}", outgoing.original, self.composer)
        };
        self.composer_mentions.extend(outgoing.mentions);
        let (quoting, editing) = match outgoing.kind {
            Kind::Text { quoting, editing } => (quoting, editing),
            Kind::Caption { quoting, .. } => (quoting, None),
        };
        if quoting.is_some() {
            self.reply_to = quoting;
        }
        if editing.is_some() {
            self.editing = editing;
        }
        self.focus_composer = true;
    }

    pub(super) fn translation_action(&mut self, action: tr::Action) {
        match action {
            tr::Action::Translate {
                chat,
                message,
                text,
                target,
                mode,
            } => {
                let asked = mode == Mode::Asked;
                if asked {
                    self.settings.translation.remember(&target);
                    self.mark_settings_dirty();
                }
                if self
                    .translation
                    .start(chat.clone(), message.clone(), &text, &target, asked)
                {
                    let job = Job {
                        chat,
                        subject: Subject::Message(message),
                        text,
                        target,
                        mode,
                        config: self.translation_config(),
                    };
                    self.backend
                        .send(Command::Translation(tr::Command::Translate(job)));
                }
            }
            tr::Action::Hide { chat, message } => self.translation.hide(chat, message),
            tr::Action::Load(chat) => {
                if self.translation.ask_load(&chat) {
                    self.backend
                        .send(Command::Translation(tr::Command::Load(chat)));
                }
            }
            tr::Action::SetChat { chat, languages } => {
                let account = self.account_mut();
                account.settings.translation_chats.insert(chat, languages);
                account.mark_settings_dirty();
            }
            tr::Action::SendTranslated(chat) => self.send_outgoing(&chat, true),
            tr::Action::SendOriginal(chat) => self.send_outgoing(&chat, false),
            tr::Action::EditOriginal(chat) => {
                if let Some(outgoing) = self.translation.take(&chat) {
                    self.edit_outgoing(outgoing);
                }
            }
            tr::Action::Cancel(chat) => {
                self.translation.take(&chat);
            }
            tr::Action::Retry(chat) => {
                if self.translation.retry(&chat).is_some() {
                    self.ask_outgoing(&chat);
                }
            }
            tr::Action::SetProvider(id) => {
                self.settings.translation.provider = Some(id);
                self.mark_settings_dirty();
            }
            tr::Action::Test => {
                let config = self.translation_config();
                if config.provider.is_none() {
                    let error = match &self.settings.translation.provider {
                        Some(_) => crate::llm_providers::ResolveError::Unknown.message(),
                        None => tr::NO_PROVIDER,
                    };
                    self.toast_error(error_text(self.locale, error));
                    return;
                }
                self.toast(gettext(self.locale, "Testing the connection…"));
                self.backend
                    .send(Command::Translation(tr::Command::Test(config)));
            }
            tr::Action::ResetUsage => {
                self.settings.translation.usage = Usage::default();
                self.mark_settings_dirty();
            }
        }
    }

    pub(super) fn translation_event(&mut self, event: tr::Event, live: bool) {
        match event {
            tr::Event::Done {
                chat,
                subject,
                target,
                source,
                result,
            } => {
                match subject {
                    Subject::Message(message) => {
                        self.translation
                            .finish(chat, message, &target, &source, result);
                    }
                    Subject::Draft(serial) => {
                        let preview = self.settings.translation.preview_before_send;
                        let send = self.translation.settle(&chat, serial, result).is_some_and(
                            |outgoing| sends_without_approval(&outgoing.status, preview),
                        );
                        // A hidden account's text waits for the reader.
                        if send && live {
                            self.send_outgoing(&chat, true);
                        }
                    }
                }
            }
            tr::Event::Used(usage) => self.count_translation(usage),
            tr::Event::Dropped { chat, message } => self.translation.dropped(chat, message),
            tr::Event::Stored { chat, entries } => self.translation.load(chat, entries),
            tr::Event::Tested(result, usage) => {
                self.count_translation(usage);
                if live {
                    match result {
                        Ok(()) => self.toast(gettext(
                            self.locale,
                            "Translation works: the endpoint and both models answered",
                        )),
                        Err(error) => self.toast_error(format!(
                            "{}: {}",
                            gettext(self.locale, "Translation test failed"),
                            error_text(self.locale, &error)
                        )),
                    }
                }
            }
        }
    }

    /// The chosen provider (a copy, for the worker) and the models.
    fn translation_config(&self) -> tr::Config {
        self.settings
            .translation
            .config(crate::llm_providers::list(&self.settings))
    }

    /// Moves a setup of before the providers over, once, at startup: the
    /// endpoint of its own is dropped from the settings file (it is never
    /// written back), the one provider of Settings > Providers at the same
    /// address, if exactly one, is chosen ([`tr::legacy_match`]), the key
    /// this feature kept in the OS keyring is deleted on a thread of its own,
    /// and a reader who had translation on, still without a provider, is told
    /// to choose one. Never in a demo, which must not touch the
    /// keyring.
    pub fn migrate_translation(&mut self) {
        let Some(endpoint) = self.settings.translation.legacy_endpoint.take() else {
            return;
        };
        self.mark_settings_dirty();
        if self.settings.translation.provider.is_none() {
            self.settings.translation.provider =
                tr::legacy_match(crate::llm_providers::list(&self.settings), &endpoint);
        }
        // Tests never touch the OS keyring.
        #[cfg(not(test))]
        let spawned = std::thread::Builder::new()
            .name("translation-legacy-key".into())
            .spawn(|| match tr::provider::remove_legacy_key() {
                Ok(()) => log::info!("translation: the old API key entry is gone"),
                Err(error) => {
                    log::warn!("translation: could not remove the old API key entry: {error:#}");
                }
            });
        #[cfg(not(test))]
        if let Err(error) = spawned {
            log::warn!("translation: could not remove the old API key entry: {error}");
        }
        if self.settings.translation.enabled && self.settings.translation.provider.is_none() {
            self.toast(gettext(self.locale, tr::MIGRATED));
        }
    }

    /// Adds a request's cost to the counters Settings shows.
    fn count_translation(&mut self, usage: Usage) {
        if usage.calls == 0 {
            return;
        }
        let total = &mut self.settings.translation.usage;
        total.calls += usage.calls;
        total.tokens += usage.tokens;
        self.mark_settings_dirty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{Backend, LinkStatus};
    use crate::model::{Action, Chat};
    use crate::paths::AppDirs;
    use crate::settings::Settings;
    use tokio::sync::mpsc::UnboundedReceiver;

    const CHAT: &str = "15550003333@s.whatsapp.net";

    /// An app whose open chat translates to English, and its commands.
    fn translating() -> (App, UnboundedReceiver<Command>) {
        let root = std::env::temp_dir().join(format!("parlo-translation-{}", std::process::id()));
        let mut app = App::headless(AppDirs::under(&root), Settings::default()).0;
        let (backend, commands) = Backend::recording();
        app.backend = backend;
        app.link = LinkStatus::Connected;
        app.chats.push(Chat::new(CHAT.into(), "Fixture".into()));
        app.open_chat = Some(CHAT.into());
        app.settings.translation.enabled = true;
        app.account_mut().settings.translation_chats.insert(
            CHAT.into(),
            ChatLanguages {
                on: true,
                contact: "English".into(),
                mine: "Portuguese".into(),
            },
        );
        (app, commands)
    }

    /// Types `text` and presses Send, as the composer does.
    fn send(app: &mut App, ctx: &egui::Context, text: &str) {
        app.composer = text.into();
        let text = std::mem::take(&mut app.composer);
        app.apply(
            Action::SendText {
                chat: CHAT.into(),
                text,
                quoting: None,
            },
            ctx,
        );
    }

    /// The commands sent since the last call: the drafts' serials asked for
    /// translation, and the texts sent.
    fn drain(commands: &mut UnboundedReceiver<Command>) -> (Vec<u64>, Vec<String>) {
        let (mut asked, mut sent) = (Vec::new(), Vec::new());
        while let Ok(command) = commands.try_recv() {
            match command {
                Command::Translation(tr::Command::Translate(Job {
                    subject: Subject::Draft(serial),
                    mode,
                    ..
                })) => {
                    assert_eq!(mode, Mode::Draft);
                    asked.push(serial);
                }
                Command::SendText { text, .. } => sent.push(text),
                _ => {}
            }
        }
        (asked, sent)
    }

    fn answer(app: &mut App, ctx: &egui::Context, serial: u64, result: Result<Answer, String>) {
        app.translation_event(
            tr::Event::Done {
                chat: CHAT.into(),
                subject: Subject::Draft(serial),
                target: "English".into(),
                source: tr::digest("olá"),
                result,
            },
            true,
        );
        app.apply_actions(ctx);
    }

    #[test]
    fn a_setup_of_before_the_providers_is_asked_for_a_provider_once() {
        let (mut app, mut commands) = translating();
        app.settings.translation.legacy_endpoint = Some("https://openrouter.ai/api/v1".into());
        app.migrate_translation();
        assert_eq!(app.settings.translation.legacy_endpoint, None);
        let said = |app: &App| {
            app.toasts
                .iter()
                .filter(|toast| toast.message == tr::MIGRATED)
                .count()
        };
        assert_eq!(said(&app), 1);
        // Once only, and never for a setup without the old endpoint.
        app.migrate_translation();
        assert_eq!(said(&app), 1);
        // A provider at the old address, set up meanwhile, is taken.
        use crate::llm_providers::{Kind, Provider, ProviderId};
        let provider = Provider {
            id: ProviderId::new(),
            name: "Work".into(),
            kind: Kind::OpenRouter,
            endpoint: "https://openrouter.ai/api/v1/".into(),
        };
        let (mut matched, _) = translating();
        matched.settings.llm_providers.push(provider.clone());
        matched.settings.translation.legacy_endpoint = Some(String::new());
        matched.migrate_translation();
        assert_eq!(matched.settings.translation.provider, Some(provider.id));
        assert_eq!(said(&matched), 0);
        // Nothing is sent without a provider: the test says why.
        let ctx = egui::Context::default();
        app.apply(Action::Translation(tr::Action::Test), &ctx);
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message == tr::NO_PROVIDER)
        );
        assert!(
            !std::iter::from_fn(|| commands.try_recv().ok())
                .any(|command| matches!(command, Command::Translation(tr::Command::Test(_))))
        );
    }

    #[test]
    fn a_chosen_provider_goes_to_the_worker_with_the_models() {
        use crate::llm_providers::{Kind, Provider, ProviderId};
        let ctx = egui::Context::default();
        let (mut app, mut commands) = translating();
        let provider = Provider {
            id: ProviderId::new(),
            name: "Work".into(),
            kind: Kind::OpenRouter,
            endpoint: "https://openrouter.ai/api/v1".into(),
        };
        app.settings.llm_providers.push(provider.clone());
        app.apply(
            Action::Translation(tr::Action::SetProvider(provider.id.clone())),
            &ctx,
        );
        assert_eq!(app.settings.translation.provider, Some(provider.id.clone()));
        app.apply(Action::Translation(tr::Action::Test), &ctx);
        let tested =
            std::iter::from_fn(|| commands.try_recv().ok()).find_map(|command| match command {
                Command::Translation(tr::Command::Test(config)) => Some(config),
                _ => None,
            });
        let config = tested.expect("tested");
        assert_eq!(config.provider, Some(provider));
        assert_eq!(config.model, tr::DEFAULT_MODEL);
        // Removed from Settings > Providers: nothing is tested, and the
        // reader is told it was removed.
        app.settings.llm_providers.clear();
        app.apply(Action::Translation(tr::Action::Test), &ctx);
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message == crate::llm_providers::UNKNOWN)
        );
    }

    #[test]
    fn a_send_while_one_waits_is_refused_and_kept() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = translating();
        send(&mut app, &ctx, "olá");
        assert_eq!(drain(&mut commands), (vec![1], vec![]));
        assert!(app.composer.is_empty());
        send(&mut app, &ctx, "tudo bem?");
        // Nothing is asked or sent, the first is kept and the second is
        // back in the composer.
        assert_eq!(drain(&mut commands), (vec![], vec![]));
        assert_eq!(app.composer, "tudo bem?");
        assert_eq!(
            app.translation.held(CHAT).map(|o| o.original.as_str()),
            Some("olá")
        );
        // Nothing with nothing to translate goes ahead of it either.
        app.composer.clear();
        send(&mut app, &ctx, "👍");
        assert_eq!(drain(&mut commands), (vec![], vec![]));
        assert_eq!(app.composer, "👍");
    }

    #[test]
    fn only_a_translation_with_the_preview_off_goes_out_without_a_click() {
        let ctx = egui::Context::default();
        for preview in [true, false] {
            for result in [
                Err("HTTP 500".to_owned()),
                Err(tr::RATE_LIMITED.to_owned()),
                Ok(Answer::Same),
                Ok(Answer::Text("hello".into())),
            ] {
                let (mut app, mut commands) = translating();
                app.settings.translation.preview_before_send = preview;
                send(&mut app, &ctx, "olá");
                let (asked, _) = drain(&mut commands);
                let automatic = !preview && matches!(result, Ok(Answer::Text(_)));
                answer(&mut app, &ctx, asked[0], result.clone());
                let (_, sent) = drain(&mut commands);
                if automatic {
                    assert_eq!(sent, ["hello"]);
                    assert!(app.translation.held(CHAT).is_none());
                } else {
                    assert!(sent.is_empty(), "{preview} {result:?}");
                    assert!(app.translation.held(CHAT).is_some());
                }
            }
        }
    }

    #[test]
    fn an_approved_send_leaves_the_composer_as_it_is() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = translating();
        send(&mut app, &ctx, "olá");
        let (asked, _) = drain(&mut commands);
        answer(&mut app, &ctx, asked[0], Ok(Answer::Text("hello".into())));
        // Typed meanwhile, and an edit started.
        app.composer = "next one".into();
        app.editing = Some("other".into());
        app.apply(
            Action::Translation(tr::Action::SendTranslated(CHAT.into())),
            &ctx,
        );
        app.apply_actions(&ctx);
        let (_, sent) = drain(&mut commands);
        assert_eq!(sent, ["hello"]);
        assert_eq!(app.composer, "next one");
        assert_eq!(app.editing.as_deref(), Some("other"));
    }

    #[test]
    fn an_approved_edit_leaves_what_was_typed_meanwhile() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = translating();
        app.editing = Some("m1".into());
        send(&mut app, &ctx, "olá");
        assert!(app.editing.is_none());
        let (asked, _) = drain(&mut commands);
        app.composer = "next one".into();
        answer(&mut app, &ctx, asked[0], Ok(Answer::Text("hello".into())));
        app.apply(
            Action::Translation(tr::Action::SendTranslated(CHAT.into())),
            &ctx,
        );
        app.apply_actions(&ctx);
        assert!(app.translation.held(CHAT).is_none());
        assert_eq!(app.composer, "next one");
        assert!(app.editing.is_none());
    }

    #[test]
    fn an_approved_send_keeps_the_draft_of_a_chat_not_open() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = translating();
        send(&mut app, &ctx, "olá");
        let (asked, _) = drain(&mut commands);
        answer(&mut app, &ctx, asked[0], Ok(Answer::Text("hello".into())));
        app.open_chat = Some("other@s.whatsapp.net".into());
        app.drafts.insert(CHAT.into(), "next one".into());
        app.apply(
            Action::Translation(tr::Action::SendTranslated(CHAT.into())),
            &ctx,
        );
        app.apply_actions(&ctx);
        let mut stored = None;
        while let Ok(command) = commands.try_recv() {
            if let Command::SaveDraft { chat, text } = command
                && chat == CHAT
            {
                stored = Some(text);
            }
        }
        // Cleared by the send, then written back.
        assert_eq!(stored.as_deref(), Some("next one"));
        assert_eq!(app.drafts.get(CHAT).map(String::as_str), Some("next one"));
    }

    #[test]
    fn nothing_is_sent_once_the_chat_stops_translating() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = translating();
        send(&mut app, &ctx, "olá");
        let (asked, _) = drain(&mut commands);
        answer(&mut app, &ctx, asked[0], Ok(Answer::Text("hello".into())));
        app.account_mut()
            .settings
            .translation_chats
            .get_mut(CHAT)
            .expect("set")
            .on = false;
        app.apply(
            Action::Translation(tr::Action::SendTranslated(CHAT.into())),
            &ctx,
        );
        app.apply_actions(&ctx);
        assert_eq!(drain(&mut commands).1, Vec::<String>::new());
        assert_eq!(app.composer, "olá");
        assert!(app.translation.held(CHAT).is_none());
    }

    #[test]
    fn a_refused_send_keeps_the_text_waiting() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = translating();
        send(&mut app, &ctx, "olá");
        let (asked, _) = drain(&mut commands);
        answer(&mut app, &ctx, asked[0], Ok(Answer::Text("hello".into())));
        app.blocklist.ids = Some([CHAT.into()].into());
        app.apply(
            Action::Translation(tr::Action::SendTranslated(CHAT.into())),
            &ctx,
        );
        app.apply_actions(&ctx);
        assert_eq!(drain(&mut commands).1, Vec::<String>::new());
        // Still there, translation and original, for once it can go.
        let held = app.translation.held(CHAT).expect("kept");
        assert_eq!(held.original, "olá");
        assert_eq!(held.status, Status::Done(Answer::Text("hello".into())));
        assert!(app.composer.is_empty());
        app.blocklist.ids = Some(Default::default());
        app.apply(
            Action::Translation(tr::Action::SendTranslated(CHAT.into())),
            &ctx,
        );
        assert_eq!(drain(&mut commands).1, ["hello"]);
    }

    #[test]
    fn what_we_sent_translated_is_kept_against_the_sent_text() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = translating();
        send(&mut app, &ctx, "olá");
        let (asked, _) = drain(&mut commands);
        answer(&mut app, &ctx, asked[0], Ok(Answer::Text("hello".into())));
        app.apply(
            Action::Translation(tr::Action::SendTranslated(CHAT.into())),
            &ctx,
        );
        let mut order = Vec::new();
        while let Ok(command) = commands.try_recv() {
            match command {
                Command::SendText { text, .. } => order.push(format!("send {text}")),
                Command::Translation(tr::Command::Seed {
                    text,
                    target,
                    answer,
                    ..
                }) => {
                    assert_eq!(target, "Portuguese");
                    assert_eq!(answer, Answer::Text("olá".into()));
                    order.push(format!("seed {text}"));
                }
                _ => {}
            }
        }
        // After the message, so the worker finds it stored.
        assert_eq!(order, ["send hello", "seed hello"]);
    }

    #[test]
    fn a_caption_waits_with_its_attachments() {
        let ctx = egui::Context::default();
        let (mut app, mut commands) = translating();
        app.stage(crate::app::Pending::File("fixture.png".into()));
        app.apply(
            Action::SendPending {
                account: app.account().id.clone(),
                chat: CHAT.into(),
                caption: "olá".into(),
                mentions: Vec::new(),
            },
            &ctx,
        );
        let mut asked = 0;
        while let Ok(command) = commands.try_recv() {
            match command {
                Command::Translation(tr::Command::Translate(_)) => asked += 1,
                Command::Translation(_) => {}
                other => panic!("sent before approval: {other:?}"),
            }
        }
        assert_eq!(asked, 1);
        assert_eq!(app.pending.len(), 1);
        assert!(matches!(
            app.translation.held(CHAT).map(|o| &o.kind),
            Some(Kind::Caption { .. })
        ));
        // Its translation, back while another chat is open, waits for its
        // chat, even with the preview off.
        app.settings.translation.preview_before_send = false;
        app.open_chat = Some("other@s.whatsapp.net".into());
        answer(&mut app, &ctx, 1, Ok(Answer::Text("hello".into())));
        while let Ok(command) = commands.try_recv() {
            assert!(
                matches!(command, Command::Translation(_)),
                "sent: {command:?}"
            );
        }
        assert!(app.translation.held(CHAT).is_some());
        assert!(!app.drafts.contains_key(CHAT));
    }
}
