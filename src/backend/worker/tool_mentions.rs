//! The worker's side of external tools asked by mention
//! (`crate::tool_mentions`): it keeps the account's notes and allowed tools in
//! the archive, sends a tool's automatic answer as a reply, and sends messages
//! to a tool in the background, an Orca bot in its chat about the WhatsApp
//! chat (`crate::external_tools::OrcaThread`).
//!
//! A query and its answer never pass through here on their way to WhatsApp:
//! only an automatic answer, which the person allowed for that chat, goes out,
//! through the same send as a typed reply. Nothing here logs a target, a
//! query or an answer.

use super::*;
use crate::archive::tool_transcriptions::PluginGrant;
use crate::external_tools::{
    Answered, Conversation, Envelope, OrcaThread, Tool, ToolFile, ToolKind,
};
use crate::tool_mentions::{Note, NoteCommand, NoteKind, ToolEvent, ToolPurpose};

impl Worker {
    /// The account's notes and allowed tools, for the interface.
    pub(super) fn emit_tool_notes(&self) {
        let notes = self.archive.tool_notes().unwrap_or_else(|error| {
            log::warn!("could not read the tool notes: {error}");
            Vec::new()
        });
        let allowed = self.archive.tool_mention_tools().unwrap_or_else(|error| {
            log::warn!("could not read the tools chats may ask: {error}");
            Vec::new()
        });
        let legacy = self.archive.tool_mention_chats().unwrap_or_else(|error| {
            log::warn!("could not read the chats allowed to ask tools: {error}");
            Vec::new()
        });
        self.emit(Event::ToolMentions(ToolEvent::Loaded {
            notes,
            allowed,
            legacy,
        }));
    }

    /// Unlinking forgets the account's notes and allowed tools.
    pub(super) fn forget_tool_notes(&self) {
        if let Err(error) = self.archive.clear_tool_notes() {
            log::warn!("could not forget the tool notes: {error}");
        }
        self.emit(Event::ToolMentions(ToolEvent::Loaded {
            notes: Vec::new(),
            allowed: Vec::new(),
            legacy: Vec::new(),
        }));
    }

    /// Sends messages to a tool off the worker's thread, answered with
    /// [`Event::ToolAnswer`]. A tool receives the conversation they belong
    /// to: the chat's id as its key and our own as the account's. An Orca
    /// bot gets them from `whatsapp@<name>@<number>` in the chat it had for
    /// this WhatsApp chat: sends about one chat and bot take turns placing
    /// their messages (`crate::external_tools::OrcaChats`), so each finds
    /// the chat the one before it used, and the chat that took them is
    /// remembered as soon as Orca names it, before the bot answers (#5).
    pub(super) fn send_to_tool(
        &self,
        tool: Tool,
        chat: ChatId,
        mut envelope: Envelope,
        files: Vec<ToolFile>,
        purpose: ToolPurpose,
    ) {
        let bot = tool.target.trim().to_owned();
        let plugin = PluginGrant::read(&self.dirs.state, self.dirs.id.as_str());
        add_transcriptions(&self.archive, &chat, &plugin, &mut envelope.messages);
        envelope.conversation = Conversation {
            key: chat.clone(),
            account: self.me_pn.clone().or_else(|| self.me_lid.clone()),
        };
        let mut thread = OrcaThread::default();
        let mut ticket = None;
        if tool.kind == ToolKind::Orca {
            let name = match self.archive.chat(&chat) {
                Ok(Some(found)) if !found.name.is_empty() => found.name,
                _ => self.chat_name(&chat, None),
            };
            thread.sender = crate::external_tools::orca_sender(&name, &chat);
            let stored = self
                .archive
                .tool_orca_chat(&chat, &bot)
                .unwrap_or_else(|error| {
                    log::warn!("could not read a tool's Orca chat: {error}");
                    None
                });
            ticket = Some(
                self.orca_chats
                    .enter(crate::external_tools::orca_key(&chat, &bot), stored),
            );
        }
        let events = self.events.clone();
        let commands = self.commands.clone();
        let waker = self.waker.clone();
        tokio::task::spawn_blocking(move || {
            let mut claim = ticket.map(|ticket| ticket.claim());
            if let Some(claim) = &claim {
                thread.chat.clone_from(&claim.chat);
            }
            let mut placed = |thread: &OrcaThread| {
                if let Some(claim) = claim.as_mut() {
                    claim.place(thread.chat.clone());
                    // Stored, and the turn handed back to the archive.
                    let _ = commands.send(Command::ToolNotes(NoteCommand::OrcaChat {
                        chat: chat.clone(),
                        bot: bot.clone(),
                        orca_chat: thread.chat.clone(),
                    }));
                }
            };
            let mut answered = |answered: Answered, _: &OrcaThread| {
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
                &envelope,
                &files,
                &mut thread,
                &mut placed,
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
                self.orca_chats
                    .settle(&crate::external_tools::orca_key(&chat, &bot));
            }
            NoteCommand::Put(note) => self.store_tool_note(&note),
            NoteCommand::Delete { chat, id } => {
                if let Err(error) = self.archive.delete_tool_note(&chat, &id) {
                    log::warn!("could not delete a tool note: {error}");
                }
            }
            NoteCommand::SetTool { chat, tool, since } => {
                if let Err(error) = self.archive.set_tool_mention_tool(&chat, &tool, since) {
                    log::warn!("could not store whether a chat may ask a tool: {error}");
                }
            }
            NoteCommand::ClearChat { chat } => {
                if let Err(error) = self.archive.clear_tool_mention_chat(&chat) {
                    log::warn!("could not stop a chat from asking tools: {error}");
                }
            }
            NoteCommand::ForgetTool { tool } => {
                if let Err(error) = self.archive.forget_tool_mention_tool(&tool) {
                    log::warn!("could not forget a removed tool's chats: {error}");
                }
            }
            NoteCommand::Migrate { tools } => {
                match self.archive.migrate_tool_mention_chats(&tools) {
                    Ok(()) => self.emit_tool_notes(),
                    Err(error) => {
                        log::warn!("could not move the allowed chats to allowed tools: {error}");
                    }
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

/// Gives each audio or voice message the transcription Parlo already filed
/// for it (remote transcription, the plugin or the feature), so the tool need
/// not transcribe it again. One still under way is not waited for: the
/// message goes without it, as one never transcribed does.
fn add_transcriptions(
    archive: &crate::archive::Archive,
    chat: &str,
    plugin: &PluginGrant,
    messages: &mut [crate::external_tools::ToolMessage],
) {
    let ids = messages
        .iter()
        .filter(|message| message.transcription.is_none())
        .map(|message| message.id.clone())
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return;
    }
    let found = archive
        .audio_transcriptions(chat, &ids, plugin)
        .unwrap_or_else(|error| {
            log::warn!("could not read the transcriptions for a tool: {error}");
            Default::default()
        });
    for message in messages {
        if message.transcription.is_none() {
            message.transcription = found
                .get(&message.id)
                .and_then(|text| crate::external_tools::AudioTranscription::done(text));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::external_tools::{AudioTranscription, ToolMessage};

    const CHAT: &str = "1@s.whatsapp.net";

    fn voice(id: &str) -> crate::model::Message {
        let mut voice = crate::archive::tests::message(CHAT, id, 10, false);
        voice.content = crate::model::Content::Audio {
            media: crate::model::Media {
                mime: "audio/ogg; codecs=opus".into(),
                size: 1,
                width: None,
                height: None,
                album: None,
                path: None,
                state: crate::model::MediaState::Idle,
            },
            seconds: Some(3),
            voice_note: true,
            waveform: Vec::new(),
        };
        voice
    }

    fn listed(ids: &[&str]) -> Vec<ToolMessage> {
        ids.iter()
            .map(|id| ToolMessage {
                id: (*id).to_owned(),
                text: format!("[10:00] Ada: {id}"),
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn a_forward_carries_the_transcriptions_already_made() {
        let archive = crate::archive::Archive::in_memory().unwrap();
        archive.ensure_chat(CHAT, "Ada").unwrap();
        for id in ["done", "pending"] {
            archive.insert_message(&voice(id), None).unwrap();
        }
        archive
            .insert_message(
                &crate::archive::tests::message(CHAT, "text", 11, false),
                None,
            )
            .unwrap();
        archive.file_transcription_for_tests(CHAT, "done", " olá, tudo bem? ");
        let mut messages = listed(&["done", "pending", "text"]);
        add_transcriptions(&archive, CHAT, &PluginGrant::default(), &mut messages);
        assert_eq!(
            messages[0].transcription,
            AudioTranscription::done("olá, tudo bem?")
        );
        // Nothing filed yet (under way, or never asked for): sent as before,
        // without the field.
        assert_eq!(messages[1].transcription, None);
        assert_eq!(messages[2].transcription, None);
    }

    #[test]
    fn without_remote_transcription_a_forward_is_unchanged() {
        let archive = crate::archive::Archive::in_memory().unwrap();
        // In `release` remote transcription makes its table; a build without
        // that feature has none.
        archive.drop_transcriptions_for_tests();
        archive.ensure_chat(CHAT, "Ada").unwrap();
        archive.insert_message(&voice("v"), None).unwrap();
        let mut messages = listed(&["v"]);
        add_transcriptions(&archive, CHAT, &PluginGrant::default(), &mut messages);
        assert_eq!(messages, listed(&["v"]));
    }
}
