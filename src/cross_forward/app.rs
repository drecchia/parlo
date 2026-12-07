//! Parlo (fork): the window's side of a forward to another account. The
//! Forward dialog's account pick, its recipients in the picked account, and
//! the jobs that carry the copies from one account to the other.

use std::path::PathBuf;

use super::{Job, Outcome, Refusal, Resend, Route, Step, Unsupported, i18n};
use crate::app::App;
use crate::backend::Command;
use crate::model::{AccountId, ChatId, Dialog};

impl App {
    /// The account whose chats the Forward dialog lists, when it is not the
    /// account on screen.
    pub(crate) fn cross_forward_target(&self) -> Option<usize> {
        if !matches!(self.dialog, Some(Dialog::Forward { .. })) {
            return None;
        }
        let (source, picked) = self.cross_forward.picked.as_ref()?;
        let active = self.cross_forward.shown_from.unwrap_or(self.active);
        if self.accounts.get(active)?.id != *source {
            return None;
        }
        let ids: Vec<AccountId> = self
            .accounts
            .iter()
            .map(|account| account.id.clone())
            .collect();
        match super::route(&ids, active, Some(picked)) {
            Route::Cross(index) if self.accounts[index].is_linked() => Some(index),
            _ => None,
        }
    }

    /// The accounts the dialog offers: every linked one, by index.
    pub(crate) fn cross_forward_accounts(&self) -> Vec<usize> {
        (0..self.accounts.len())
            .filter(|index| *index == self.active || self.accounts[*index].is_linked())
            .collect()
    }

    /// What in the dialog's messages cannot go to another account, as far as
    /// the chat on screen shows them. The source account checks again.
    pub(crate) fn cross_forward_blockers(&self) -> Vec<Unsupported> {
        let Some(Dialog::Forward { chat, messages }) = &self.dialog else {
            return Vec::new();
        };
        let Some(conversation) = self.conversations.get(chat) else {
            return Vec::new();
        };
        super::blockers(messages.iter().filter_map(|id| {
            let message = conversation
                .messages
                .iter()
                .find(|message| message.id == *id)?;
            super::resend_of(&message.content).err()
        }))
    }

    /// Picks the account the dialog forwards to. Recipients are per account,
    /// so a change of account clears them.
    pub(crate) fn set_forward_account(&mut self, id: AccountId) {
        if !matches!(self.dialog, Some(Dialog::Forward { .. })) {
            return;
        }
        // A pick whose account was logged out ends with a word of why.
        if self.cross_forward_stale() {
            return;
        }
        let source = self.account().id.clone();
        let picked = if id == source {
            None
        } else {
            let usable = self
                .accounts
                .iter()
                .any(|account| account.id == id && account.is_linked());
            if !usable || !self.cross_forward_blockers().is_empty() {
                return;
            }
            Some((source, id))
        };
        if picked == self.cross_forward.picked {
            return;
        }
        self.cross_forward.picked = picked;
        self.forward_recipients.clear();
        self.forward_reviewing = false;
    }

    /// Forgets the pick, as a dialog opened anew starts on the account on
    /// screen.
    pub(crate) fn reset_forward_account(&mut self) {
        self.cross_forward.picked = None;
    }

    /// Makes the picked account the one on screen while the dialog draws its
    /// chats, so names, pictures and permissions come from it. Hand the
    /// answer back to [`App::leave_forward_target`]; without a pick, nothing
    /// changes.
    ///
    /// Everything drawn between the two reads the picked account: a line
    /// that should read the account on screen belongs outside them.
    pub(crate) fn enter_forward_target(&mut self) -> Option<usize> {
        if self.cross_forward.shown_from.is_some() {
            // Already entered: the account on screen is kept once.
            return None;
        }
        let index = self.cross_forward_target()?;
        let shown = self.active;
        self.cross_forward.shown_from = Some(shown);
        self.active = index;
        Some(shown)
    }

    /// Puts back the account on screen after [`App::enter_forward_target`].
    pub(crate) fn leave_forward_target(&mut self, shown: Option<usize>) {
        if let Some(shown) = shown {
            self.active = shown;
            self.cross_forward.shown_from = None;
        }
    }

    /// Runs `read` with the picked account as the one on screen.
    pub(crate) fn in_forward_target<R>(&mut self, read: impl FnOnce(&mut App) -> R) -> R {
        let shown = self.enter_forward_target();
        let result = read(self);
        self.leave_forward_target(shown);
        result
    }

    /// Whether a pick names an account that is gone, or one picked from
    /// another account on screen: its recipients are that account's chats,
    /// never to be read as the account on screen's (a contact both numbers
    /// share has one id in both). Forgets the pick and its recipients.
    pub(crate) fn cross_forward_stale(&mut self) -> bool {
        if self.cross_forward.picked.is_none() || self.cross_forward_target().is_some() {
            return false;
        }
        let gone = self.cross_forward.picked.take().is_some_and(|(_, target)| {
            !self
                .accounts
                .iter()
                .any(|account| account.id == target && account.is_linked())
        });
        self.forward_recipients.clear();
        self.forward_reviewing = false;
        // Said only when the account went away, not when the pick was made
        // from another account on screen.
        if gone && matches!(self.dialog, Some(Dialog::Forward { .. })) {
            self.toast_error(unlinked(self.locale));
        }
        true
    }

    /// An account was removed: its pick and the forwards it was part of
    /// end, each said in a toast.
    pub(crate) fn cross_forward_account_removed(&mut self, removed: &AccountId) {
        if self
            .cross_forward
            .picked
            .as_ref()
            .is_some_and(|(source, target)| source == removed || target == removed)
        {
            self.cross_forward_stale();
        }
        let before = self.cross_forward.jobs.len();
        self.cross_forward
            .jobs
            .retain(|job| job.source != *removed && job.target != *removed);
        if self.cross_forward.jobs.len() != before {
            self.toast_error(unlinked(self.locale));
        }
    }

    /// Whether `chat` of the picked account may be forwarded to.
    fn cross_forward_writable(&mut self, chat: &str) -> bool {
        self.in_forward_target(|app| {
            !app.blocklist.contains(chat)
                && app.chat(chat).is_some_and(crate::ui::dialogs::forwardable)
        })
    }

    /// Ticks or unticks a recipient of the picked account. `false` when the
    /// dialog forwards inside the account on screen, which the upstream
    /// handles.
    pub(crate) fn cross_forward_toggle(&mut self, id: ChatId) -> bool {
        if self.cross_forward_stale() {
            return true;
        }
        if self.cross_forward_target().is_none() {
            return false;
        }
        if self.forward_reviewing || !self.cross_forward_writable(&id) {
            return true;
        }
        if self.forward_recipients.contains(&id) {
            self.forward_recipients.retain(|recipient| recipient != &id);
        } else if self.forward_limit == 1 {
            self.forward_recipients = vec![id];
        } else if self.forward_recipients.len() < self.forward_limit {
            self.forward_recipients.push(id);
        }
        true
    }

    /// Starts a forward to the picked account. `false` when the dialog
    /// forwards inside the account on screen, which the upstream handles.
    pub(crate) fn cross_forward_confirm(&mut self) -> bool {
        if self.cross_forward_stale() {
            return true;
        }
        let Some(target) = self.cross_forward_target() else {
            return false;
        };
        let Some(Dialog::Forward { chat, messages }) = self.dialog.clone() else {
            return false;
        };
        let confirmed = match self.forward_recipients.len() {
            0 => false,
            1 => true,
            _ => self.forward_reviewing,
        };
        if !confirmed || messages.is_empty() || self.forward_recipients.len() > self.forward_limit {
            return true;
        }
        // Recheck the whole selection: a chat may have turned read-only or
        // locked while the review was open.
        let recipients = self.forward_recipients.clone();
        let writable: Vec<ChatId> = recipients
            .iter()
            .filter(|id| self.cross_forward_writable(id))
            .cloned()
            .collect();
        if writable.len() != recipients.len() {
            self.forward_recipients = writable;
            self.forward_reviewing = false;
            self.toast_error(
                crate::i18n::gettext(self.locale, "A selected chat is no longer writable")
                    .into_owned(),
            );
            return true;
        }
        let to_chats: Vec<(ChatId, String)> = self.in_forward_target(|app| {
            recipients
                .iter()
                .map(|id| {
                    let title = app.chat(id).map(|chat| app.chat_title(chat));
                    (id.clone(), title.unwrap_or_else(|| id.clone()))
                })
                .collect()
        });
        let name = self.accounts[target].display_label(self.locale);
        self.toast(
            i18n::gettext(self.locale, "Sending from {account}…").replace("{account}", &name),
        );
        self.cross_forward.next_job += 1;
        let job = Job::new(
            self.cross_forward.next_job,
            self.account().id.clone(),
            self.accounts[target].id.clone(),
            chat.clone(),
            to_chats,
        );
        self.backend.send(Command::CrossForwardExport {
            job: job.id,
            chat,
            messages,
        });
        self.cross_forward.jobs.push(job);
        self.dialog = None;
        self.forward_search.clear();
        self.forward_recipients.clear();
        self.forward_reviewing = false;
        self.selection = None;
        self.cross_forward.picked = None;
        true
    }

    /// The source account said what the messages become.
    pub(crate) fn cross_forward_exported(
        &mut self,
        job: u64,
        items: Vec<(String, Result<Resend, Unsupported>)>,
    ) {
        let origin = self.account().id.clone();
        let Some(at) = self
            .cross_forward
            .jobs
            .iter()
            .position(|known| known.id == job && known.source == origin)
        else {
            return;
        };
        let step = self.cross_forward.jobs[at].exported(items);
        self.cross_forward_step(at, step);
    }

    /// An attachment download settled on the account on screen while its
    /// events are applied: a job of that account may be waiting for it.
    pub(crate) fn cross_forward_media(
        &mut self,
        chat: &str,
        message: &str,
        card: Option<usize>,
        result: &Result<PathBuf, String>,
    ) {
        if card.is_some() || self.cross_forward.jobs.is_empty() {
            return;
        }
        let origin = self.account().id.clone();
        let mut at = 0;
        while at < self.cross_forward.jobs.len() {
            let job = &mut self.cross_forward.jobs[at];
            if job.source != origin || job.from_chat != chat {
                at += 1;
                continue;
            }
            let step = job.downloaded(message, result.clone());
            let before = self.cross_forward.jobs.len();
            self.cross_forward_step(at, step);
            if self.cross_forward.jobs.len() == before {
                at += 1;
            }
        }
    }

    /// The destination account answered for one chat.
    pub(crate) fn cross_forward_sent(&mut self, job: u64, chat: ChatId, outcome: Outcome) {
        let origin = self.account().id.clone();
        let Some(at) = self
            .cross_forward
            .jobs
            .iter()
            .position(|known| known.id == job && known.target == origin)
        else {
            return;
        };
        let step = self.cross_forward.jobs[at].sent(&chat, outcome);
        self.cross_forward_step(at, step);
    }

    fn cross_forward_step(&mut self, at: usize, step: Step) {
        let locale = self.locale;
        let job = self.cross_forward.jobs[at].clone();
        let index = |id: &AccountId| self.accounts.iter().position(|account| account.id == *id);
        match step {
            Step::Wait => {}
            Step::Download(messages) => {
                let Some(source) = index(&job.source) else {
                    return self.cross_forward_fail(at, unlinked(locale));
                };
                for message in messages {
                    self.accounts[source].backend.send(Command::Download {
                        manual: true,
                        card: None,
                        chat: job.from_chat.clone(),
                        message,
                    });
                }
            }
            Step::Send { to_chats, items } => {
                let Some(target) = index(&job.target) else {
                    return self.cross_forward_fail(at, unlinked(locale));
                };
                self.accounts[target]
                    .backend
                    .send(Command::CrossForwardSend {
                        job: job.id,
                        to_chats,
                        items,
                    });
            }
            Step::Refused(refusal) => {
                let text = refusal_text(locale, &refusal);
                self.cross_forward_fail(at, text);
            }
            Step::Finished { sent, failed } => {
                let name = index(&job.target)
                    .map(|target| self.accounts[target].display_label(locale))
                    .unwrap_or_default();
                self.cross_forward.jobs.remove(at);
                match sent.as_slice() {
                    [] => {}
                    [chat] => self.toast(
                        i18n::gettext(locale, "Sent to {chat} from {account}")
                            .replace("{chat}", chat)
                            .replace("{account}", &name),
                    ),
                    _ => self.toast(
                        i18n::gettext(locale, "Sent to {count} chats from {account}")
                            .replace("{count}", &sent.len().to_string())
                            .replace("{account}", &name),
                    ),
                }
                for (chat, error) in failed {
                    self.toast_error(
                        i18n::gettext(locale, "Not sent to {chat}: {error}")
                            .replace("{chat}", &chat)
                            .replace("{error}", &error),
                    );
                }
            }
        }
    }

    fn cross_forward_fail(&mut self, at: usize, text: String) {
        self.cross_forward.jobs.remove(at);
        self.toast_error(text);
    }
}

fn unlinked(locale: crate::i18n::Locale) -> String {
    i18n::gettext(locale, "That account is no longer linked here").into_owned()
}

/// Why nothing was sent, in the reader's language.
pub(crate) fn refusal_text(locale: crate::i18n::Locale, refusal: &Refusal) -> String {
    match refusal {
        Refusal::Unsupported(kinds) => i18n::gettext(
            locale,
            "Nothing was forwarded: {kinds} can't be sent to another account",
        )
        .replace("{kinds}", &kinds_text(locale, kinds)),
        Refusal::Download(error) => i18n::gettext(
            locale,
            "Nothing was forwarded: the file could not be downloaded ({error})",
        )
        .replace("{error}", error),
        Refusal::Empty => i18n::gettext(
            locale,
            "Nothing was forwarded: these messages have nothing to send",
        )
        .into_owned(),
    }
}

/// The kinds named, joined for a sentence.
pub(crate) fn kinds_text(locale: crate::i18n::Locale, kinds: &[Unsupported]) -> String {
    kinds
        .iter()
        .map(|kind| kind.label(locale))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::Account;
    use crate::backend::Backend;
    use crate::model::Chat;
    use crate::paths::AppDirs;
    use crate::settings::Settings;
    use tokio::sync::mpsc::UnboundedReceiver;

    const HERE: &str = "15550001111@s.whatsapp.net";
    const THERE: &str = "15550002222@s.whatsapp.net";

    /// Two linked accounts, each with a chat of its own and a backend that
    /// records what it is asked, and the Forward dialog open on the first.
    fn two_accounts(
        directory: &std::path::Path,
    ) -> (App, UnboundedReceiver<Command>, UnboundedReceiver<Command>) {
        let dirs = AppDirs::under(directory);
        let mut app = App::headless(dirs.clone(), Settings::default()).0;
        let (second, _) =
            Account::detached(&dirs, AccountId::parse("2").unwrap(), Default::default()).unwrap();
        app.accounts.push(second);
        let (first, first_commands) = Backend::recording();
        let (second, second_commands) = Backend::recording();
        app.accounts[0].backend = first;
        app.accounts[1].backend = second;
        app.accounts[0]
            .chats
            .push(Chat::new(HERE.into(), "Ada".into()));
        app.accounts[1]
            .chats
            .push(Chat::new(THERE.into(), "Grace".into()));
        app.active = 0;
        app.dialog = Some(Dialog::Forward {
            chat: HERE.into(),
            messages: vec!["m1".into()],
        });
        (app, first_commands, second_commands)
    }

    fn drain(commands: &mut UnboundedReceiver<Command>) -> Vec<Command> {
        let mut seen = Vec::new();
        while let Ok(command) = commands.try_recv() {
            seen.push(command);
        }
        seen
    }

    #[test]
    fn the_account_on_screen_keeps_the_upstream_forward() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, ..) = two_accounts(directory.path());
        assert_eq!(app.cross_forward_target(), None);
        assert_eq!(app.cross_forward_accounts(), vec![0, 1]);
        let own = app.accounts[0].id.clone();
        app.set_forward_account(own);
        assert_eq!(app.cross_forward_target(), None);
        assert!(!app.cross_forward_toggle(HERE.into()));
        assert!(!app.cross_forward_confirm());
    }

    #[test]
    fn picking_another_account_clears_the_recipients_and_lists_its_chats() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, ..) = two_accounts(directory.path());
        app.forward_recipients = vec![HERE.into()];
        let other = app.accounts[1].id.clone();
        app.set_forward_account(other);
        assert_eq!(app.cross_forward_target(), Some(1));
        assert!(app.forward_recipients.is_empty());
        let listed: Vec<String> =
            app.in_forward_target(|app| app.chats.iter().map(|chat| chat.id.clone()).collect());
        assert_eq!(listed, vec![THERE.to_owned()]);
        assert_eq!(app.active, 0);
        // A chat of the account on screen is not a recipient there.
        assert!(app.cross_forward_toggle(HERE.into()));
        assert!(app.forward_recipients.is_empty());
        assert!(app.cross_forward_toggle(THERE.into()));
        assert_eq!(app.forward_recipients, vec![THERE.to_owned()]);
        // A dialog opened anew starts on the account on screen.
        app.reset_forward_account();
        assert_eq!(app.cross_forward_target(), None);
    }

    #[test]
    fn a_forward_downloads_from_the_source_and_sends_from_the_destination() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut first, mut second) = two_accounts(directory.path());
        let other = app.accounts[1].id.clone();
        app.set_forward_account(other);
        app.cross_forward_toggle(THERE.into());
        assert!(app.cross_forward_confirm());
        assert!(app.dialog.is_none());
        let job = match drain(&mut first).as_slice() {
            [
                Command::CrossForwardExport {
                    job,
                    chat,
                    messages,
                },
            ] => {
                assert_eq!(chat, HERE);
                assert_eq!(messages, &vec!["m1".to_owned()]);
                *job
            }
            other => panic!("the source reads the messages first: {other:?}"),
        };
        let photo = super::super::resend_of(&crate::model::Content::Image {
            caption: Some("look".into()),
            media: crate::model::Media {
                mime: "image/jpeg".into(),
                size: 10,
                width: None,
                height: None,
                album: None,
                path: None,
                state: Default::default(),
            },
            motion: None,
        });
        // The source account's events are applied with it on screen.
        app.cross_forward_exported(job, vec![("m1".into(), photo)]);
        assert!(matches!(
            drain(&mut first).as_slice(),
            [Command::Download { manual: true, card: None, chat, message }]
                if chat == HERE && message == "m1"
        ));
        assert!(drain(&mut second).is_empty());
        app.cross_forward_media(HERE, "m1", None, &Ok("/cache/m1.jpg".into()));
        match drain(&mut second).as_slice() {
            [
                Command::CrossForwardSend {
                    to_chats, items, ..
                },
            ] => {
                assert_eq!(to_chats, &vec![THERE.to_owned()]);
                assert!(matches!(&items[0], Resend::Media(media)
                    if media.caption.as_deref() == Some("look")
                        && media.path.is_some()));
            }
            other => panic!("the destination sends the copy: {other:?}"),
        }
        // The destination's answer arrives with it on screen.
        app.active = 1;
        app.cross_forward_sent(job, THERE.into(), Outcome::Sent);
        app.active = 0;
        assert!(app.cross_forward.jobs.is_empty());
    }

    /// The picked account logs out with a recipient ticked that the account
    /// on screen has too: nothing may go, natively or across, from either.
    #[test]
    fn a_pick_whose_account_went_away_sends_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut first, mut second) = two_accounts(directory.path());
        app.accounts[1]
            .chats
            .push(Chat::new(HERE.into(), "Ada too".into()));
        let other = app.accounts[1].id.clone();
        app.set_forward_account(other.clone());
        assert!(app.cross_forward_toggle(HERE.into()));
        assert_eq!(app.forward_recipients, vec![HERE.to_owned()]);
        app.accounts[1].link = crate::backend::LinkStatus::LoggedOut;
        // `true` keeps the upstream forward of the account on screen from
        // reading the ticked chat as its own.
        assert!(app.cross_forward_confirm());
        assert!(app.forward_recipients.is_empty());
        assert!(app.cross_forward.picked.is_none());
        assert!(matches!(app.dialog, Some(Dialog::Forward { .. })));
        assert!(!app.toasts.is_empty(), "the dialog says why");
        assert!(drain(&mut first).is_empty());
        assert!(drain(&mut second).is_empty());
        // The picker's reset says so too, once.
        app.toasts.clear();
        app.cross_forward.picked = Some((app.accounts[0].id.clone(), other));
        app.forward_recipients = vec![HERE.into()];
        let own = app.accounts[0].id.clone();
        app.set_forward_account(own);
        assert!(app.forward_recipients.is_empty());
        assert_eq!(app.toasts.len(), 1);
        // A pick made with another account on screen is forgotten in
        // silence: its account is still linked.
        app.toasts.clear();
        app.accounts[1].link = crate::backend::LinkStatus::Connected;
        app.cross_forward.picked = Some((app.accounts[1].id.clone(), app.accounts[0].id.clone()));
        assert!(app.cross_forward_stale());
        assert!(app.cross_forward.picked.is_none());
        assert!(app.toasts.is_empty());
    }

    /// Removing an account ends the forwards it was part of, with a toast,
    /// and leaves the others.
    #[test]
    fn removing_an_account_ends_its_forwards() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut first, _second) = two_accounts(directory.path());
        let other = app.accounts[1].id.clone();
        app.set_forward_account(other.clone());
        app.cross_forward_toggle(THERE.into());
        assert!(app.cross_forward_confirm());
        assert!(matches!(
            drain(&mut first).as_slice(),
            [Command::CrossForwardExport { .. }]
        ));
        assert_eq!(app.cross_forward.jobs.len(), 1);
        app.toasts.clear();
        app.cross_forward_account_removed(&AccountId::parse("9").unwrap());
        assert_eq!(app.cross_forward.jobs.len(), 1);
        assert!(app.toasts.is_empty());
        app.cross_forward_account_removed(&other);
        assert!(app.cross_forward.jobs.is_empty());
        assert_eq!(app.toasts.len(), 1);
    }

    #[test]
    fn an_unsupported_message_sends_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut first, mut second) = two_accounts(directory.path());
        let other = app.accounts[1].id.clone();
        app.set_forward_account(other);
        app.cross_forward_toggle(THERE.into());
        app.cross_forward_confirm();
        let Some(Command::CrossForwardExport { job, .. }) = drain(&mut first).pop() else {
            panic!("the source reads the messages first");
        };
        app.cross_forward_exported(job, vec![("m1".into(), Err(Unsupported::Poll))]);
        assert!(app.cross_forward.jobs.is_empty());
        assert!(drain(&mut first).is_empty());
        assert!(drain(&mut second).is_empty());
        assert!(
            refusal_text(
                crate::i18n::Locale::English,
                &Refusal::Unsupported(vec![Unsupported::Poll])
            )
            .contains("polls")
        );
    }
}
