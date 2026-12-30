//! Parlo (fork): the message box, for the sends plugins hold
//! ([`crate::plugins::outbox`]). Here because the box is private to the app.

use std::sync::Arc;

use super::{App, Pending};
use crate::backend::Command;
use crate::model::{AccountId, ReplyTarget};
use crate::plugins::host::gate::Op;
use crate::plugins::outbox::{GiveBack, NoBox, ReleasedPart};

impl App {
    /// Says that the commands with files until [`Self::sent_together`] are one
    /// Send, and answers whether that has to be called.
    #[must_use]
    pub(super) fn send_together(&self, count: usize) -> bool {
        let together = count > 1 && self.plugins.host().is_some();
        if together {
            self.say_together(true);
        }
        together
    }

    pub(super) fn sent_together(&self, together: bool) {
        if together {
            self.say_together(false);
        }
    }

    fn say_together(&self, starts: bool) {
        self.backend
            .send(Command::Plugin(Box::new(Op::Together(starts))));
    }

    /// Puts a held text back into the message box, if nothing is in it and its
    /// chat is on screen, and tells the worker which it was. The draft is
    /// stored before the ticket goes.
    pub(crate) fn take_back(&mut self, account: &str, back: GiveBack) -> bool {
        let ticket = back.ticket.clone();
        let result = self.put_back(account, back);
        let taken = result.is_ok();
        let account = self.accounts.iter().find(|known| known.id.0 == account);
        if let Some(account) = account {
            account
                .backend
                .send(Command::Plugin(Box::new(Op::Returned { ticket, result })));
        }
        taken
    }

    /// A plugin wrote in the message box of the open chat. `focus`: the user
    /// asked for it.
    pub(crate) fn box_was_filled(&mut self, ctx: &egui::Context, chat: &str, focus: bool) {
        self.composer_mentions.clear();
        self.emoji_start = None;
        self.mention_start = None;
        self.store_draft(chat, &self.composer);
        if focus {
            self.focus_composer = true;
            self.set_composer_cursor(ctx, self.composer.chars().count());
        }
    }

    /// Whether the account on screen is out of sight, so that nothing of it is
    /// read.
    pub(crate) fn events_hidden(&self) -> bool {
        self.events_hidden
    }

    fn put_back(&mut self, account: &str, back: GiveBack) -> Result<(), NoBox> {
        let shown = AccountId(account.to_owned()) == self.account().id
            && !self.events_hidden
            && !self.app_lock.is_locked()
            && self.open_chat.as_deref() == Some(back.chat.as_str());
        if !shown {
            return Err(NoBox::NotOpen);
        }
        let empty = self.composer.trim().is_empty()
            && self.editing.is_none()
            && self.pending.is_empty()
            // What comes back has its own quote, or none.
            && self.reply_to.is_none()
            && self.recording.is_none();
        if !empty {
            return Err(NoBox::Busy);
        }
        if let Some(id) = back.editing {
            let there = self
                .conversations
                .get(&back.chat)
                .is_some_and(|conversation| conversation.message(&id).is_some());
            if !there {
                return Err(NoBox::NotOpen);
            }
            self.begin_edit(id, back.text);
            return Ok(());
        }
        let mut once = false;
        let mut staged = Vec::with_capacity(back.parts.len());
        for part in back.parts {
            staged.push(match part {
                ReleasedPart::Text => continue,
                // A file of a plugin's: its card has no Edit.
                ReleasedPart::Made(_) => return Err(NoBox::NotOpen),
                ReleasedPart::File {
                    path,
                    document,
                    view_once,
                } => {
                    once |= view_once;
                    if document {
                        Pending::Document(path)
                    } else {
                        Pending::File(path)
                    }
                }
                ReleasedPart::Picture {
                    width,
                    height,
                    view_once,
                    png,
                } => {
                    // It cannot be given back, so it stays where it is.
                    let picture =
                        image::load_from_memory_with_format(&png, image::ImageFormat::Png)
                            .map_err(|_| NoBox::Busy)?;
                    once |= view_once;
                    Pending::Picture {
                        width: width as usize,
                        height: height as usize,
                        rgba: Arc::new(picture.into_rgba8().into_raw()),
                        texture: None,
                    }
                }
            });
        }
        self.restore_attachments(&back.chat, staged, None, once);
        self.restore_text(&back.chat, back.text);
        if let Some(quote) = back.quote {
            self.reply_to = Some(ReplyTarget {
                id: quote.id,
                chat: quote.chat,
            });
        }
        self.focus_composer = true;
        Ok(())
    }
}
