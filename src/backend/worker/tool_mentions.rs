//! The worker's side of external tools asked by mention
//! (`crate::tool_mentions`): it keeps the account's notes and allowed chats in
//! the archive, sends a tool's automatic answer as a reply, and sends messages
//! to a tool in the background, an Orca bot in its chat about the WhatsApp
//! chat (`crate::external_tools::OrcaThread`).
//!
//! A query and its answer never pass through here on their way to WhatsApp:
//! only an automatic answer, which the person allowed for that chat, goes out,
//! through the same send as a typed reply. Nothing here logs a target, a
//! query or an answer.

use super::*;
use crate::external_tools::{Answered, OrcaThread, Tool, ToolFile, ToolKind};
use crate::tool_mentions::{Note, NoteCommand, NoteKind, ToolEvent, ToolPurpose};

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

    /// Sends messages to a tool off the worker's thread, answered with
    /// [`Event::ToolAnswer`]. An Orca bot gets them from
    /// `whatsapp@<name>@<number>` in the chat it had for this WhatsApp chat,
    /// and the chat that took them is remembered for the next send.
    pub(super) fn send_to_tool(
        &self,
        tool: Tool,
        chat: ChatId,
        text: String,
        prompt: Option<String>,
        files: Vec<ToolFile>,
        purpose: ToolPurpose,
    ) {
        let bot = tool.target.trim().to_owned();
        let mut thread = OrcaThread::default();
        if tool.kind == ToolKind::Orca {
            let name = match self.archive.chat(&chat) {
                Ok(Some(found)) if !found.name.is_empty() => found.name,
                _ => self.chat_name(&chat, None),
            };
            thread.sender = crate::external_tools::orca_sender(&name, &chat);
            thread.chat = self
                .archive
                .tool_orca_chat(&chat, &bot)
                .unwrap_or_else(|error| {
                    log::warn!("could not read a tool's Orca chat: {error}");
                    None
                });
        }
        let known = thread.chat.clone();
        let events = self.events.clone();
        let commands = self.commands.clone();
        let waker = self.waker.clone();
        tokio::task::spawn_blocking(move || {
            let orca = tool.kind == ToolKind::Orca;
            let mut answered = |answered: Answered, thread: &OrcaThread| {
                // The first answer names the bot chat that took the messages:
                // it is kept then, not when the bot's later turns are over.
                if orca && matches!(answered, Answered::First(_)) && thread.chat != known {
                    let _ = commands.send(Command::ToolNotes(NoteCommand::OrcaChat {
                        chat: chat.clone(),
                        bot: bot.clone(),
                        orca_chat: thread.chat.clone(),
                    }));
                }
                let result = crate::tool_mentions::answer_for(&purpose, answered);
                let _ = events.send(Event::ToolAnswer {
                    tool: tool.name.trim().to_owned(),
                    chat: chat.clone(),
                    result,
                    purpose: purpose.clone(),
                });
                waker.wake();
            };
            crate::external_tools::send(
                &tool,
                &text,
                prompt.as_deref(),
                &files,
                &mut thread,
                &mut answered,
            );
        });
    }

    pub(super) fn tool_notes_command(&mut self, command: NoteCommand) {
        match command {
            NoteCommand::OrcaChat {
                chat,
                bot,
                orca_chat,
            } => {
                if let Err(error) =
                    self.archive
                        .set_tool_orca_chat(&chat, &bot, orca_chat.as_deref())
                {
                    log::warn!("could not store a tool's Orca chat: {error}");
                }
            }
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
