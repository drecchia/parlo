//! The worker's side of external tools asked by mention
//! (`crate::tool_mentions`): it keeps the account's notes and allowed chats in
//! the archive, and sends a tool's automatic answer as a reply.
//!
//! A query and its answer never pass through here on their way to WhatsApp:
//! only an automatic answer, which the person allowed for that chat, goes out,
//! through the same send as a typed reply. Nothing here logs a target, a
//! query or an answer.

use super::*;
use crate::tool_mentions::{Note, NoteCommand, NoteKind, ToolEvent};

impl Worker {
    /// The account's notes and allowed chats, for the interface.
    pub(super) fn emit_tool_notes(&self) {
        let notes = self.archive.tool_notes().unwrap_or_else(|error| {
            log::warn!("could not read the tool notes: {error}");
            Vec::new()
        });
        let chats = self.archive.tool_mention_chats().unwrap_or_else(|error| {
            log::warn!("could not read the chats allowed to ask tools: {error}");
            Vec::new()
        });
        self.emit(Event::ToolMentions(ToolEvent::Loaded { notes, chats }));
    }

    /// Unlinking forgets the account's notes and allowed chats.
    pub(super) fn forget_tool_notes(&self) {
        if let Err(error) = self.archive.clear_tool_notes() {
            log::warn!("could not forget the tool notes: {error}");
        }
        self.emit(Event::ToolMentions(ToolEvent::Loaded {
            notes: Vec::new(),
            chats: Vec::new(),
        }));
    }

    pub(super) fn tool_notes_command(&mut self, command: NoteCommand) {
        match command {
            NoteCommand::Put(note) => self.store_tool_note(&note),
            NoteCommand::Delete { chat, id } => {
                if let Err(error) = self.archive.delete_tool_note(&chat, &id) {
                    log::warn!("could not delete a tool note: {error}");
                }
            }
            NoteCommand::SetChat { chat, since } => {
                if let Err(error) = self.archive.set_tool_mention_chat(&chat, since) {
                    log::warn!("could not store whether a chat may ask tools: {error}");
                }
            }
            NoteCommand::Reply {
                chat,
                text,
                message,
                sender,
                tool,
            } => self.send_tool_reply(chat, text, message, sender, tool),
        }
    }

    fn store_tool_note(&self, note: &Note) {
        if let Err(error) = self.archive.put_tool_note(note) {
            log::warn!("could not store a tool note: {error}");
        }
    }

    /// A note the worker made: stored, then shown.
    fn tool_note(&self, note: Note) {
        self.store_tool_note(&note);
        self.emit(Event::ToolMentions(ToolEvent::Note(note)));
    }

    /// Sends a tool's answer as a reply quoting the message that mentioned
    /// it, as a typed reply goes, and marks the sent message as the tool's.
    /// When it cannot go, the person gets a local note instead: the answer is
    /// never left in the message box, where it could be sent by mistake.
    fn send_tool_reply(
        &mut self,
        chat: ChatId,
        text: String,
        quoted: String,
        sender: String,
        tool: String,
    ) {
        let failed = |reason: &str| {
            Note::new(
                &chat,
                &tool,
                NoteKind::AutoFailed {
                    sender: sender.clone(),
                    reason: reason.to_owned(),
                },
            )
        };
        if !self.destination_writable(&chat) {
            self.tool_note(failed("This conversation is read-only"));
            return;
        }
        let quoting = crate::model::ReplyTarget {
            id: quoted,
            chat: None,
        };
        let (context, shown) = match self.quote_target(&chat, Some(&quoting)) {
            Ok(Some((context, shown))) => (Some(context), Some(shown)),
            Ok(None) => (None, None),
            Err(_) => {
                self.tool_note(failed("The message it answers is no longer available"));
                return;
            }
        };
        let (Some(client), Some(jid)) = (self.connected_client(), Self::jid_of(&chat)) else {
            self.tool_note(failed("Parlo was offline"));
            return;
        };
        let (mut message, content, thumbnail) = self.compose_text(text, context, &[], None);
        let expiration = self.apply_ephemeral(&chat, &mut message);
        let id = client.generate_message_id().into_string();
        // The mark goes first, so the bubble never shows without it.
        self.tool_note(Note::new(
            &chat,
            &tool,
            NoteKind::AutoSent {
                message: id.clone(),
            },
        ));
        let row = Message {
            id: id.clone(),
            chat: chat.clone(),
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp: crate::util::now(),
            content,
            status: Delivery::Pending,
            delivered_at: None,
            read_at: None,
            quoted: shown,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail,
        };
        self.store_message(row, Some(message.encode_to_vec()), None);
        tokio::spawn(send_outgoing(
            client,
            self.commands.clone(),
            chat,
            jid,
            id,
            message,
            expiration,
            None,
        ));
    }
}
