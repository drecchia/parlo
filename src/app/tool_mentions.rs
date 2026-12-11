//! The window's side of external tools asked by mention
//! (`crate::tool_mentions`): the message box's `@name` becomes a private
//! query whose answer is a local note, and a chat that allows mentions of a
//! tool sends that tool's answer back to the contact who asked.
//!
//! A query never reaches WhatsApp: no send, no receipt, no typing state, and
//! no change to the chat list's order or unread counts. Only an automatic
//! answer, which the person allowed chat by chat and tool by tool, is sent.
//! Nothing here logs a target, a query or an answer.

use super::App;
use crate::backend::Command;
use crate::external_tools::i18n::tr;
use crate::model::{Action, ChatId, Content, Message};
use crate::tool_mentions::{
    Mention, Note, NoteCommand, NoteKind, QueryState, ToolAction, ToolEvent, ToolPurpose, answers,
    askable, may_ask, parse, tool_key,
};

/// The window's state of tools asked by mention.
#[derive(Default)]
pub struct MentionUi {
    /// An answer to put in a message box that already holds text, by chat
    /// and note, waiting for Replace, Append or Cancel.
    pub approving: Option<(ChatId, String)>,
    /// Why the message box did not send, in its chat.
    pub notice: Option<(ChatId, String)>,
}

/// The message box's warning for two tools in one text.
pub const SEVERAL_TOOLS: &str = "Mention only one tool per question";
/// The message box's warning for a mention with nothing to ask.
pub const NO_QUESTION: &str = "Write the question for the tool after its name";

impl App {
    /// What the message box's text asks of the tools: nothing while the
    /// Settings switch is off.
    pub(crate) fn composer_tool_mention(&self, text: &str) -> Mention {
        if !self.settings.tool_mentions {
            return Mention::None;
        }
        parse(text, &self.settings.external_tools, askable)
    }

    /// The tool the message box's text will ask on Send, if it asks one.
    pub(crate) fn composer_tool(&self) -> Option<String> {
        match self.composer_tool_mention(&self.composer) {
            Mention::Query { tool, .. } | Mention::Empty { tool } => self
                .settings
                .external_tools
                .get(tool)
                .map(|tool| tool.name.trim().to_owned()),
            Mention::None | Mention::Several => None,
        }
    }

    /// Whether the text being typed may turn into a query, which keeps the
    /// typing state from being sent.
    pub(super) fn composer_may_ask_tool(&self) -> bool {
        self.settings.tool_mentions && may_ask(&self.composer, &self.settings.external_tools)
    }

    /// The message box's Send, before it sends: a text that mentions a tool
    /// asks it instead, and one that cannot ask (two tools, or the mention
    /// alone) stays with a warning. `true` when the text must not be sent.
    pub(crate) fn composer_tool_send(&mut self, chat: &str) -> bool {
        if !self.pending.is_empty() || self.editing.is_some() {
            return false;
        }
        match self.composer_tool_mention(&self.composer) {
            Mention::None => false,
            Mention::Query { .. } => {
                let text = std::mem::take(&mut self.composer);
                self.tool_mention_ui.notice = None;
                self.actions.push(Action::ToolMention(ToolAction::Ask {
                    chat: chat.to_owned(),
                    text,
                }));
                true
            }
            Mention::Several => {
                self.tool_mention_ui.notice = Some((chat.to_owned(), SEVERAL_TOOLS.to_owned()));
                true
            }
            Mention::Empty { .. } => {
                self.tool_mention_ui.notice = Some((chat.to_owned(), NO_QUESTION.to_owned()));
                true
            }
        }
    }

    pub(super) fn tool_mention(&mut self, action: ToolAction, ctx: &egui::Context) {
        match action {
            ToolAction::Ask { chat, text } => self.ask_tool(chat, text),
            ToolAction::Copy { chat, note } => {
                if let Some(NoteKind::Answer { text, .. }) = self
                    .account()
                    .tool_notes
                    .note(&chat, &note)
                    .map(|note| &note.kind)
                {
                    let text = text.clone();
                    self.actions.push(Action::CopyText(text));
                    self.toast("Copied");
                }
            }
            ToolAction::Approve { chat, note } => {
                let Some(text) = self.answer_text(&chat, &note) else {
                    return;
                };
                if self.open_chat.as_deref() != Some(chat.as_str()) {
                    return;
                }
                if self.composer.trim().is_empty() && self.editing.is_none() {
                    self.put_in_composer(ctx, &chat, text);
                } else {
                    self.tool_mention_ui.approving = Some((chat, note));
                }
            }
            ToolAction::ApproveAs { chat, note, append } => {
                self.tool_mention_ui.approving = None;
                let Some(text) = self.answer_text(&chat, &note) else {
                    return;
                };
                if self.open_chat.as_deref() != Some(chat.as_str()) || self.editing.is_some() {
                    return;
                }
                let text = if append && !self.composer.trim().is_empty() {
                    format!("{}\n{text}", self.composer.trim_end())
                } else {
                    text
                };
                self.put_in_composer(ctx, &chat, text);
            }
            ToolAction::CancelApprove => self.tool_mention_ui.approving = None,
            ToolAction::InsertTool { name, start, end } => {
                let mention_at = start
                    .checked_add(1)
                    .is_some_and(|after| self.composer.get(start..after) == Some("@"));
                if start <= end
                    && self.composer.is_char_boundary(start)
                    && self.composer.is_char_boundary(end)
                    && mention_at
                {
                    let inserted = format!("@{name} ");
                    self.composer.replace_range(start..end, &inserted);
                    let cursor = self.composer[..start + inserted.len()].chars().count();
                    self.set_composer_cursor(ctx, cursor);
                    self.focus_composer = true;
                }
                self.emoji_start = None;
                self.mention_start = None;
            }
            ToolAction::Delete { chat, note } => {
                if self
                    .tool_mention_ui
                    .approving
                    .as_ref()
                    .is_some_and(|(_, id)| *id == note)
                {
                    self.tool_mention_ui.approving = None;
                }
                if self.account_mut().tool_notes.remove(&chat, &note).is_some() {
                    self.backend
                        .send(Command::ToolNotes(NoteCommand::Delete { chat, id: note }));
                }
            }
            ToolAction::SetTool { chat, tool, on } => {
                let key = tool_key(&tool);
                if key.is_empty() {
                    return;
                }
                let since = on.then(crate::util::now);
                self.account_mut()
                    .tool_notes
                    .set_allowed(&chat, &key, since);
                let title = self.chat_title_of(&chat);
                self.backend.send(Command::ToolNotes(NoteCommand::SetTool {
                    chat,
                    tool: key,
                    since,
                }));
                let template = if on {
                    tr(self.locale, "{chat} can now ask {tool} by mention")
                } else {
                    tr(self.locale, "{chat} can no longer ask {tool}")
                };
                self.toast(
                    template
                        .replace("{chat}", &title)
                        .replace("{tool}", tool.trim()),
                );
            }
            ToolAction::ClearChat { chat } => {
                self.account_mut().tool_notes.clear_chat(&chat);
                let title = self.chat_title_of(&chat);
                self.backend
                    .send(Command::ToolNotes(NoteCommand::ClearChat { chat }));
                self.toast(
                    tr(self.locale, "{chat} can no longer ask External tools")
                        .replace("{chat}", &title),
                );
            }
            ToolAction::ForgetTool { tool } => self.forget_tool(&tool),
        }
    }

    /// A tool that left Settings is forgotten by every chat of every
    /// account, unless another tool in Settings still has its name.
    fn forget_tool(&mut self, tool: &str) {
        let key = tool_key(tool);
        if key.is_empty()
            || self
                .settings
                .external_tools
                .iter()
                .any(|known| tool_key(&known.name) == key)
        {
            return;
        }
        for account in &mut self.accounts {
            if account.tool_notes.forget_tool(&key) {
                account
                    .backend
                    .send(Command::ToolNotes(NoteCommand::ForgetTool {
                        tool: key.clone(),
                    }));
            }
        }
    }

    /// The names (by [`tool_key`]) of the tools in Settings.
    fn tool_keys(&self) -> std::collections::HashSet<String> {
        self.settings
            .external_tools
            .iter()
            .map(|tool| tool_key(&tool.name))
            .filter(|key| !key.is_empty())
            .collect()
    }

    /// The text of an answer note.
    fn answer_text(&self, chat: &str, note: &str) -> Option<String> {
        match &self.account().tool_notes.note(chat, note)?.kind {
            NoteKind::Answer { text, .. } => Some(text.clone()),
            _ => None,
        }
    }

    /// Replaces the open chat's message box with an approved answer, to be
    /// read and sent by hand. Nothing is sent.
    fn put_in_composer(&mut self, ctx: &egui::Context, chat: &str, text: String) {
        self.composer = text;
        self.composer_mentions.clear();
        self.emoji_start = None;
        self.mention_start = None;
        self.focus_composer = true;
        self.store_draft(chat, &self.composer);
        let end = self.composer.chars().count();
        self.set_composer_cursor(ctx, end);
    }

    /// Adds or replaces a note, here and in the archive.
    fn put_note(&mut self, note: Note) {
        let shown = !self.events_hidden && self.open_chat.as_deref() == Some(note.chat.as_str());
        self.account_mut().tool_notes.put(note.clone());
        self.backend
            .send(Command::ToolNotes(NoteCommand::Put(note)));
        if shown {
            self.scroll_to_bottom = true;
        }
    }

    /// Asks the tool the message box's text mentions, with the text minus
    /// the mention as its prompt and no messages.
    fn ask_tool(&mut self, chat: ChatId, text: String) {
        let Mention::Query { tool, prompt } = self.composer_tool_mention(&text) else {
            return;
        };
        let Some(tool) = self.settings.external_tools.get(tool).cloned() else {
            return;
        };
        // Any typing state already sent stops, and the draft goes.
        self.stop_composing(&chat);
        self.store_draft(&chat, "");
        self.emoji_start = None;
        self.mention_start = None;
        self.composer_mentions.clear();
        let note = Note::new(
            &chat,
            tool.name.trim(),
            NoteKind::Query {
                text,
                state: QueryState::Waiting,
            },
        );
        let id = note.id.clone();
        self.put_note(note);
        self.scroll_to_bottom = true;
        self.backend.send(Command::SendToTool {
            tool,
            chat,
            text: String::new(),
            prompt: Some(prompt),
            messages: Vec::new(),
            files: Vec::new(),
            purpose: ToolPurpose::Query { note: id },
        });
    }

    /// A query's answer, or why there is none, lands in its chat. A query
    /// deleted while the tool worked drops the answer with it.
    pub(super) fn query_answered(
        &mut self,
        tool: String,
        chat: ChatId,
        note: String,
        result: Result<Option<String>, String>,
    ) {
        let Some(mut query) = self.account().tool_notes.note(&chat, &note).cloned() else {
            return;
        };
        let NoteKind::Query { state, .. } = &mut query.kind else {
            return;
        };
        *state = match &result {
            Ok(Some(_)) => QueryState::Answered,
            Ok(None) => QueryState::NoAnswer,
            Err(reason) => QueryState::Failed {
                reason: reason.clone(),
            },
        };
        self.put_note(query);
        let Ok(Some(text)) = result else {
            return;
        };
        self.put_note(Note::new(
            &chat,
            &tool,
            NoteKind::Answer { text, query: note },
        ));
        let reading = !self.events_hidden && self.open_chat.as_deref() == Some(chat.as_str());
        // A locked window names no chat.
        if !reading && !self.app_lock.is_locked() {
            let title = self.chat_title_of(&chat);
            self.toast(format!("@{tool} answered in {title}"));
        }
    }

    /// A contact's mention: the answer goes back to them as a reply, after
    /// the tool's prefix. No answer sends nothing, and leaves a note.
    pub(super) fn auto_answered(
        &mut self,
        tool: String,
        chat: ChatId,
        message: String,
        sender: String,
        prefix: String,
        result: Result<Option<String>, String>,
    ) {
        let reason = match result {
            Ok(Some(text)) => {
                let prefix = prefix.trim();
                let text = if prefix.is_empty() {
                    text
                } else {
                    format!("{prefix} {text}")
                };
                self.backend.send(Command::ToolNotes(NoteCommand::Reply {
                    chat,
                    text,
                    message,
                    sender,
                    tool,
                }));
                return;
            }
            Ok(None) => "No answer".to_owned(),
            Err(reason) => reason,
        };
        self.put_note(Note::new(
            &chat,
            &tool,
            NoteKind::AutoFailed { sender, reason },
        ));
    }

    /// A new message from someone else: a mention of a tool that answers
    /// and that this chat allows asks it, within the tool's hourly limit.
    /// Our own messages (from any device), the tool's own answers, edits,
    /// history and anything older than the tool's permission never ask: the
    /// worker hands over only live messages from others.
    pub(super) fn tool_mention_incoming(&mut self, chat: &str, message: &Message) {
        if !self.account().tool_notes.any_allowed(chat) {
            return;
        }
        if message.from_me
            || message.edited
            || self
                .account()
                .tool_notes
                .sent_by(chat, &message.id)
                .is_some()
        {
            return;
        }
        let Content::Text { text, .. } = &message.content else {
            return;
        };
        // Only the tools this chat allows, from the moment each was allowed:
        // a mention of any other tool is ordinary text.
        let notes = &self.account().tool_notes;
        let allowed = |tool: &crate::external_tools::Tool| {
            answers(tool)
                && notes
                    .allowed_since(chat, &tool.name)
                    .is_some_and(|since| message.timestamp >= since)
        };
        let Mention::Query { tool, prompt } = parse(text, &self.settings.external_tools, allowed)
        else {
            return;
        };
        let Some(tool) = self.settings.external_tools.get(tool).cloned() else {
            return;
        };
        let name = tool.name.trim().to_owned();
        let sender = self.display_name_or(&message.sender, message.sender_name.as_deref());
        let now = crate::util::now();
        if !self
            .account_mut()
            .tool_notes
            .take_turn(chat, &name, tool.auto_limit, now)
        {
            self.put_note(Note::new(chat, &name, NoteKind::AutoLimited { sender }));
            return;
        }
        // Who asked, as Ctrl+C copies the message.
        let line = format!(
            "[{}] {}: {}",
            crate::util::copy_stamp(message.timestamp),
            sender,
            text
        );
        let prefix = tool.auto_prefix.clone();
        self.backend.send(Command::SendToTool {
            tool,
            chat: chat.to_owned(),
            text: line,
            prompt: Some(prompt),
            messages: Vec::new(),
            files: Vec::new(),
            purpose: ToolPurpose::Auto {
                message: message.id.clone(),
                sender,
                prefix,
            },
        });
    }

    pub(super) fn tool_mention_event(&mut self, event: ToolEvent) {
        match event {
            ToolEvent::Loaded {
                notes,
                allowed,
                legacy,
            } => {
                let interrupted = self.account_mut().tool_notes.load(notes, allowed);
                for note in interrupted {
                    self.backend
                        .send(Command::ToolNotes(NoteCommand::Put(note)));
                }
                let known = self.tool_keys();
                // A chat the earlier switch allowed allows every tool Settings
                // has, from the same moment, here at once and then in the
                // archive, which sends the result again.
                if !legacy.is_empty() {
                    let mut tools: Vec<String> = known.iter().cloned().collect();
                    tools.sort();
                    for (chat, since) in &legacy {
                        for tool in &tools {
                            if self
                                .account()
                                .tool_notes
                                .allowed_since(chat, tool)
                                .is_none()
                            {
                                self.account_mut()
                                    .tool_notes
                                    .set_allowed(chat, tool, Some(*since));
                            }
                        }
                    }
                    self.backend
                        .send(Command::ToolNotes(NoteCommand::Migrate { tools }));
                }
                // A tool that left Settings while this account was not
                // running, or by an edit of the settings file. Looked for
                // once a session: a later reading may find a name being typed.
                if !self.account_mut().tool_notes.take_prune() {
                    return;
                }
                for tool in self.account().tool_notes.unknown_tools(&known) {
                    self.account_mut().tool_notes.forget_tool(&tool);
                    self.backend
                        .send(Command::ToolNotes(NoteCommand::ForgetTool { tool }));
                }
            }
            ToolEvent::Note(note) => {
                let shown =
                    !self.events_hidden && self.open_chat.as_deref() == Some(note.chat.as_str());
                self.account_mut().tool_notes.put(note);
                if shown {
                    self.scroll_to_bottom = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{Backend, Event};
    use crate::external_tools::Tool;
    use crate::model::{Chat, Delivery};
    use crate::paths::AppDirs;
    use crate::settings::Settings;

    const ADA: &str = "15550001111@s.whatsapp.net";
    const GROUP: &str = "120363000000000001@g.us";

    fn app() -> (
        App,
        tokio::sync::mpsc::UnboundedReceiver<Command>,
        egui::Context,
    ) {
        let root = tempfile::tempdir().unwrap().keep();
        let mut app = App::headless(AppDirs::under(&root), Settings::default()).0;
        let (backend, commands) = Backend::recording();
        app.backend = backend;
        app.chats.push(Chat::new(ADA.into(), "Ada".into()));
        app.chats.push(Chat::new(GROUP.into(), "Group".into()));
        app.open_chat = Some(ADA.into());
        app.settings.external_tools = vec![
            Tool {
                name: "Bot".into(),
                target: "https://example.com/hook".into(),
                auto_prefix: "🤖 Bot:".into(),
                auto_limit: 1,
                ..Default::default()
            },
            Tool {
                name: "Quiet".into(),
                target: "https://example.com/quiet".into(),
                answer: false,
                ..Default::default()
            },
        ];
        (app, commands, egui::Context::default())
    }

    fn drain(commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>) -> Vec<Command> {
        std::iter::from_fn(|| commands.try_recv().ok()).collect()
    }

    fn incoming(chat: &str, id: &str, text: &str, at: i64) -> Message {
        Message {
            id: id.into(),
            chat: chat.into(),
            sender: "15550002222@s.whatsapp.net".into(),
            sender_name: Some("Bea".into()),
            from_me: false,
            timestamp: at,
            content: Content::text(text.to_owned()),
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    /// Sends the message box's text as the Send button does.
    fn send(app: &mut App, ctx: &egui::Context, text: &str) -> bool {
        app.composer = text.into();
        let held = app.composer_tool_send(ADA);
        app.apply_actions(ctx);
        held
    }

    fn query_of(app: &App) -> Note {
        app.account()
            .tool_notes
            .drawn(ADA)
            .into_iter()
            .find(|note| matches!(note.kind, NoteKind::Query { .. }))
            .unwrap()
    }

    #[test]
    fn with_the_switch_off_a_mention_is_ordinary_text() {
        let (mut app, mut commands, ctx) = app();
        assert!(!send(&mut app, &ctx, "@Bot hello"));
        assert_eq!(app.composer, "@Bot hello", "left for the normal send");
        assert!(drain(&mut commands).is_empty());
        assert!(app.account().tool_notes.drawn(ADA).is_empty());
    }

    #[test]
    fn a_mention_anywhere_asks_the_tool_and_sends_nothing_to_whatsapp() {
        for text in [
            "@Bot improve \"hi\"",
            "improve \"hi\" @Bot",
            "improve, @Bot? \"hi\"",
        ] {
            let (mut app, mut commands, ctx) = app();
            app.settings.tool_mentions = true;
            assert!(send(&mut app, &ctx, text));
            assert!(app.composer.is_empty());
            let sent = drain(&mut commands);
            let mut asked = 0;
            for command in &sent {
                match command {
                    Command::SendToTool {
                        text: carried,
                        prompt,
                        files,
                        purpose: ToolPurpose::Query { .. },
                        ..
                    } => {
                        asked += 1;
                        assert_eq!(carried, "");
                        assert!(files.is_empty());
                        assert!(
                            prompt
                                .as_deref()
                                .is_some_and(|p| p.starts_with("improve") && !p.contains("@Bot"))
                        );
                    }
                    Command::ToolNotes(_) | Command::SaveDraft { .. } => {}
                    Command::Composing {
                        composing: false, ..
                    } => {}
                    other => panic!("{text}: unexpected {other:?}"),
                }
            }
            assert_eq!(asked, 1, "{text}");
            let query = query_of(&app);
            assert!(matches!(
                &query.kind,
                NoteKind::Query { text: kept, state: QueryState::Waiting } if kept == text
            ));
        }
    }

    #[test]
    fn two_tools_or_a_bare_mention_send_nothing_and_warn() {
        let (mut app, mut commands, ctx) = app();
        app.settings.tool_mentions = true;
        assert!(send(&mut app, &ctx, "@Bot and @Quiet hello"));
        assert_eq!(app.composer, "@Bot and @Quiet hello");
        assert_eq!(
            app.tool_mention_ui.notice,
            Some((ADA.into(), SEVERAL_TOOLS.into()))
        );
        assert!(send(&mut app, &ctx, "@Bot"));
        assert_eq!(
            app.tool_mention_ui.notice,
            Some((ADA.into(), NO_QUESTION.into()))
        );
        assert!(drain(&mut commands).is_empty());
        // Another name is no tool: the text goes as usual.
        assert!(!send(&mut app, &ctx, "@Ana hello"));
    }

    #[test]
    fn the_answer_is_a_local_note_never_a_draft_and_states_follow_the_result() {
        let (mut app, mut commands, ctx) = app();
        app.settings.tool_mentions = true;
        send(&mut app, &ctx, "@Bot hello");
        let query = query_of(&app);
        drain(&mut commands);
        app.apply_backend_event(
            Event::ToolAnswer {
                tool: "Bot".into(),
                chat: ADA.into(),
                result: Ok(Some("hi there".into())),
                purpose: ToolPurpose::Query {
                    note: query.id.clone(),
                },
            },
            true,
        );
        assert!(app.composer.is_empty(), "never the message box");
        let notes = app.account().tool_notes.drawn(ADA);
        assert!(matches!(
            &notes[0].kind,
            NoteKind::Query {
                state: QueryState::Answered,
                ..
            }
        ));
        assert!(matches!(&notes[1].kind, NoteKind::Answer { text, .. } if text == "hi there"));
        assert!(
            drain(&mut commands)
                .iter()
                .all(|command| matches!(command, Command::ToolNotes(NoteCommand::Put(_))))
        );
        for (result, state) in [
            (Ok(None), QueryState::NoAnswer),
            (
                Err("Bot answered with HTTP 500".to_owned()),
                QueryState::Failed {
                    reason: "Bot answered with HTTP 500".into(),
                },
            ),
        ] {
            app.apply_backend_event(
                Event::ToolAnswer {
                    tool: "Bot".into(),
                    chat: ADA.into(),
                    result,
                    purpose: ToolPurpose::Query {
                        note: query.id.clone(),
                    },
                },
                true,
            );
            assert!(
                matches!(&query_of(&app).kind, NoteKind::Query { state: now, .. } if *now == state)
            );
        }
    }

    #[test]
    fn approve_fills_the_message_box_and_asks_before_replacing_text() {
        let (mut app, mut commands, ctx) = app();
        let answer = Note::new(
            ADA,
            "Bot",
            NoteKind::Answer {
                text: "better".into(),
                query: "q".into(),
            },
        );
        app.account_mut().tool_notes.put(answer.clone());
        let approve = |app: &mut App| {
            app.apply(
                Action::ToolMention(ToolAction::Approve {
                    chat: ADA.into(),
                    note: answer.id.clone(),
                }),
                &ctx,
            )
        };
        approve(&mut app);
        assert_eq!(app.composer, "better");
        approve(&mut app);
        assert_eq!(app.composer, "better", "typed text waits for a choice");
        assert!(app.tool_mention_ui.approving.is_some());
        app.apply(
            Action::ToolMention(ToolAction::ApproveAs {
                chat: ADA.into(),
                note: answer.id.clone(),
                append: true,
            }),
            &ctx,
        );
        assert_eq!(app.composer, "better\nbetter");
        assert!(app.tool_mention_ui.approving.is_none());
        app.apply(
            Action::ToolMention(ToolAction::ApproveAs {
                chat: ADA.into(),
                note: answer.id.clone(),
                append: false,
            }),
            &ctx,
        );
        assert_eq!(app.composer, "better");
        assert!(
            drain(&mut commands)
                .iter()
                .all(|command| matches!(command, Command::SaveDraft { .. })),
            "approving never sends"
        );
        app.apply(
            Action::ToolMention(ToolAction::Delete {
                chat: ADA.into(),
                note: answer.id.clone(),
            }),
            &ctx,
        );
        assert!(app.account().tool_notes.drawn(ADA).is_empty());
        assert!(matches!(
            drain(&mut commands).as_slice(),
            [Command::ToolNotes(NoteCommand::Delete { .. })]
        ));
    }

    #[test]
    fn typing_a_tool_mention_sends_no_typing_state() {
        let (mut app, mut commands, _ctx) = app();
        app.settings.tool_mentions = true;
        app.account_mut().settings.send_typing = true;
        app.composer = "@Bo".into();
        app.note_keystroke();
        assert!(drain(&mut commands).is_empty());
        app.composer = "@Ana hi".into();
        app.note_keystroke();
        assert!(matches!(
            drain(&mut commands).as_slice(),
            [Command::Composing {
                composing: true,
                ..
            }]
        ));
    }

    fn auto_sends(
        commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>,
    ) -> Vec<(String, Option<String>)> {
        drain(commands)
            .into_iter()
            .filter_map(|command| match command {
                Command::SendToTool {
                    text,
                    prompt,
                    purpose: ToolPurpose::Auto { .. },
                    ..
                } => Some((text, prompt)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_contact_asks_only_in_an_allowed_chat_and_only_with_new_messages() {
        let (mut app, mut commands, ctx) = app();
        let now = crate::util::now();
        let event = |chat: &str, message: Message| Event::Incoming {
            chat: chat.into(),
            message: Box::new(message),
            notify: true,
        };
        app.apply_backend_event(
            event(GROUP, incoming(GROUP, "a", "@Bot deadline?", now)),
            true,
        );
        assert!(
            auto_sends(&mut commands).is_empty(),
            "no chat allowed by default"
        );
        app.apply(
            Action::ToolMention(ToolAction::SetTool {
                chat: GROUP.into(),
                tool: " Bot ".into(),
                on: true,
            }),
            &ctx,
        );
        assert!(matches!(
            drain(&mut commands).as_slice(),
            [Command::ToolNotes(NoteCommand::SetTool {
                tool,
                since: Some(_),
                ..
            })] if tool == "bot"
        ));
        // Independent of the switch for our own mentions, which is off.
        assert!(!app.settings.tool_mentions);
        let mut mine = incoming(GROUP, "m", "@Bot deadline?", now + 1);
        mine.from_me = true;
        let mut edited = incoming(GROUP, "e", "@Bot deadline?", now + 1);
        edited.edited = true;
        for message in [
            mine,
            edited,
            incoming(GROUP, "old", "@Bot deadline?", now - 100),
            incoming(GROUP, "q", "@Quiet deadline?", now + 1),
            incoming(GROUP, "n", "deadline? @Ana", now + 1),
        ] {
            app.apply_backend_event(event(GROUP, message), true);
        }
        assert!(auto_sends(&mut commands).is_empty());
        app.apply_backend_event(
            event(GROUP, incoming(GROUP, "b", "@Bot deadline?", now + 1)),
            true,
        );
        let sends = auto_sends(&mut commands);
        assert_eq!(sends.len(), 1);
        assert!(
            sends[0].0.ends_with("Bea: @Bot deadline?"),
            "{}",
            sends[0].0
        );
        assert_eq!(sends[0].1.as_deref(), Some("deadline?"));
        // Past the hourly limit of one: nothing asked, a local warning.
        app.apply_backend_event(
            event(GROUP, incoming(GROUP, "c", "@Bot again?", now + 2)),
            true,
        );
        assert!(auto_sends(&mut commands).is_empty());
        assert!(matches!(
            app.account()
                .tool_notes
                .drawn(GROUP)
                .last()
                .map(|note| &note.kind),
            Some(NoteKind::AutoLimited { .. })
        ));
    }

    #[test]
    fn an_automatic_answer_is_sent_as_a_reply_and_a_failure_only_as_a_note() {
        let (mut app, mut commands, _ctx) = app();
        let purpose = || ToolPurpose::Auto {
            message: "b".into(),
            sender: "Bea".into(),
            prefix: "🤖 Bot:".into(),
        };
        app.apply_backend_event(
            Event::ToolAnswer {
                tool: "Bot".into(),
                chat: GROUP.into(),
                result: Ok(Some("Friday".into())),
                purpose: purpose(),
            },
            true,
        );
        match drain(&mut commands).as_slice() {
            [Command::ToolNotes(NoteCommand::Reply { text, message, .. })] => {
                assert_eq!(text, "🤖 Bot: Friday");
                assert_eq!(message, "b");
            }
            other => panic!("{other:?}"),
        }
        app.apply_backend_event(
            Event::ToolAnswer {
                tool: "Bot".into(),
                chat: GROUP.into(),
                result: Err("Bot could not be reached".into()),
                purpose: purpose(),
            },
            true,
        );
        assert!(
            !drain(&mut commands)
                .iter()
                .any(|command| matches!(command, Command::ToolNotes(NoteCommand::Reply { .. }))),
        );
        assert!(matches!(
            app.account()
                .tool_notes
                .drawn(GROUP)
                .last()
                .map(|note| &note.kind),
            Some(NoteKind::AutoFailed { .. })
        ));
    }

    /// Allows `tool` in the group, as its menu does, and forgets the
    /// commands that sends.
    fn allow(
        app: &mut App,
        commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>,
        ctx: &egui::Context,
        tool: &str,
    ) {
        app.apply(
            Action::ToolMention(ToolAction::SetTool {
                chat: GROUP.into(),
                tool: tool.into(),
                on: true,
            }),
            ctx,
        );
        drain(commands);
    }

    fn mention(app: &mut App, id: &str, text: &str, at: i64) {
        app.apply_backend_event(
            Event::Incoming {
                chat: GROUP.into(),
                message: Box::new(incoming(GROUP, id, text, at)),
                notify: true,
            },
            true,
        );
    }

    #[test]
    fn a_contact_reaches_only_the_tools_checked_for_the_chat() {
        let (mut app, mut commands, ctx) = app();
        app.settings.external_tools.push(Tool {
            name: "Other".into(),
            target: "https://example.com/other".into(),
            ..Default::default()
        });
        allow(&mut app, &mut commands, &ctx, "Other");
        let now = crate::util::now();
        mention(&mut app, "a", "@Bot deadline?", now + 1);
        assert!(
            auto_sends(&mut commands).is_empty(),
            "Bot is not checked here"
        );
        mention(&mut app, "b", "@Other deadline?", now + 1);
        assert_eq!(auto_sends(&mut commands).len(), 1);
        // A tool checked later answers only what comes after.
        allow(&mut app, &mut commands, &ctx, "Bot");
        mention(&mut app, "c", "@Bot deadline?", now - 100);
        assert!(auto_sends(&mut commands).is_empty());
        mention(&mut app, "d", "@Bot deadline?", now + 2);
        assert_eq!(auto_sends(&mut commands).len(), 1);
        // Unchecked again: ignored again.
        app.apply(
            Action::ToolMention(ToolAction::SetTool {
                chat: GROUP.into(),
                tool: "Other".into(),
                on: false,
            }),
            &ctx,
        );
        assert!(matches!(
            drain(&mut commands).as_slice(),
            [Command::ToolNotes(NoteCommand::SetTool { since: None, .. })]
        ));
        mention(&mut app, "e", "@Other again?", now + 3);
        assert!(auto_sends(&mut commands).is_empty());
        // A new tool is checked nowhere.
        app.settings.external_tools.push(Tool {
            name: "New".into(),
            target: "https://example.com/new".into(),
            ..Default::default()
        });
        assert_eq!(app.account().tool_notes.allowed_since(GROUP, "New"), None);
        mention(&mut app, "f", "@New hi?", now + 3);
        assert!(auto_sends(&mut commands).is_empty());
        // Clearing the chat stops every tool.
        app.apply(
            Action::ToolMention(ToolAction::ClearChat { chat: GROUP.into() }),
            &ctx,
        );
        assert!(!app.account().tool_notes.any_allowed(GROUP));
        assert!(matches!(
            drain(&mut commands).as_slice(),
            [Command::ToolNotes(NoteCommand::ClearChat { .. })]
        ));
    }

    #[test]
    fn a_removed_tool_is_forgotten_unless_another_has_its_name() {
        let (mut app, mut commands, ctx) = app();
        allow(&mut app, &mut commands, &ctx, "Bot");
        // Still in Settings: nothing to forget.
        app.apply(
            Action::ToolMention(ToolAction::ForgetTool { tool: "Bot".into() }),
            &ctx,
        );
        assert!(drain(&mut commands).is_empty());
        assert!(app.account().tool_notes.any_allowed(GROUP));
        app.settings.external_tools.remove(0);
        app.apply(
            Action::ToolMention(ToolAction::ForgetTool { tool: "Bot".into() }),
            &ctx,
        );
        assert!(matches!(
            drain(&mut commands).as_slice(),
            [Command::ToolNotes(NoteCommand::ForgetTool { tool })] if tool == "bot"
        ));
        assert!(!app.account().tool_notes.any_allowed(GROUP));
    }

    #[test]
    fn a_chat_allowed_by_the_old_switch_allows_every_tool_and_is_migrated() {
        let (mut app, mut commands, _ctx) = app();
        app.apply_backend_event(
            Event::ToolMentions(ToolEvent::Loaded {
                notes: Vec::new(),
                allowed: vec![(ADA.into(), "gone".into(), 3)],
                legacy: vec![(GROUP.into(), 5)],
            }),
            true,
        );
        let tools = &app.account().tool_notes;
        assert_eq!(tools.allowed_since(GROUP, "Bot"), Some(5));
        assert_eq!(tools.allowed_since(GROUP, "Quiet"), Some(5));
        // A tool Settings no longer has is forgotten.
        assert!(!tools.any_allowed(ADA));
        let sent = drain(&mut commands);
        assert!(sent.iter().any(|command| matches!(
            command,
            Command::ToolNotes(NoteCommand::Migrate { tools })
                if *tools == ["bot".to_owned(), "quiet".to_owned()]
        )));
        assert!(sent.iter().any(|command| matches!(
            command,
            Command::ToolNotes(NoteCommand::ForgetTool { tool }) if tool == "gone"
        )));
        // A later reading looks for removed tools no more: Settings may be
        // mid-edit.
        app.apply_backend_event(
            Event::ToolMentions(ToolEvent::Loaded {
                notes: Vec::new(),
                allowed: vec![(ADA.into(), "half typ".into(), 3)],
                legacy: Vec::new(),
            }),
            true,
        );
        assert!(drain(&mut commands).is_empty());
        assert!(app.account().tool_notes.any_allowed(ADA));
    }

    /// #72: a bot that answers in two turns gives two answers, each kept.
    #[test]
    fn a_bot_that_answers_in_two_turns_leaves_two_answer_notes() {
        use crate::external_tools::Answered;
        let (mut app, mut commands, ctx) = app();
        app.settings.tool_mentions = true;
        send(&mut app, &ctx, "@Bot what is the balance?");
        let query = query_of(&app);
        drain(&mut commands);
        let purpose = ToolPurpose::Query {
            note: query.id.clone(),
        };
        for answered in [
            Answered::First(Ok(Some("Looking it up.".into()))),
            Answered::More {
                text: "It is 199.48.".into(),
                whole: "Looking it up.\n\nIt is 199.48.".into(),
            },
        ] {
            app.apply_backend_event(
                Event::ToolAnswer {
                    tool: "Bot".into(),
                    chat: ADA.into(),
                    result: crate::tool_mentions::answer_for(&purpose, answered),
                    purpose: purpose.clone(),
                },
                true,
            );
        }
        let answers: Vec<_> = app
            .account()
            .tool_notes
            .drawn(ADA)
            .iter()
            .filter_map(|note| match &note.kind {
                NoteKind::Answer { text, query: asked } if *asked == query.id => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(answers, ["Looking it up.", "It is 199.48."]);
        assert!(matches!(
            &query_of(&app).kind,
            NoteKind::Query {
                state: QueryState::Answered,
                ..
            }
        ));
        assert!(app.composer.is_empty(), "never the message box");
    }

    /// #72: the Forward dialog's draft grows with a later turn while it is
    /// untouched, and is never overwritten once edited.
    #[test]
    fn a_later_turn_grows_an_untouched_draft_and_spares_an_edited_one() {
        use crate::external_tools::Answered;
        let (mut app, _commands, _ctx) = app();
        let answer = |app: &mut App, answered| {
            app.apply_backend_event(
                Event::ToolAnswer {
                    tool: "Bot".into(),
                    chat: ADA.into(),
                    result: crate::tool_mentions::answer_for(&ToolPurpose::Draft, answered),
                    purpose: ToolPurpose::Draft,
                },
                true,
            );
        };
        answer(&mut app, Answered::First(Ok(Some("Looking it up.".into()))));
        assert_eq!(app.composer, "Looking it up.");
        answer(
            &mut app,
            Answered::More {
                text: "It is 199.48.".into(),
                whole: "Looking it up.\n\nIt is 199.48.".into(),
            },
        );
        assert_eq!(app.composer, "Looking it up.\n\nIt is 199.48.");
        app.composer = "My own words".into();
        answer(
            &mut app,
            Answered::More {
                text: "Anything else?".into(),
                whole: "Looking it up.\n\nIt is 199.48.\n\nAnything else?".into(),
            },
        );
        assert_eq!(app.composer, "My own words");
        assert!(app.actions.contains(&Action::CopyText(
            "Looking it up.\n\nIt is 199.48.\n\nAnything else?".into()
        )));
    }

    /// #72: a contact's mention gets each turn as a reply of its own.
    #[test]
    fn a_contact_gets_each_later_turn_as_one_more_reply() {
        use crate::external_tools::Answered;
        let purpose = ToolPurpose::Auto {
            message: "m1".into(),
            sender: "Ada".into(),
            prefix: String::new(),
        };
        assert_eq!(
            crate::tool_mentions::answer_for(
                &purpose,
                Answered::More {
                    text: "It is 199.48.".into(),
                    whole: "Looking it up.\n\nIt is 199.48.".into(),
                }
            ),
            Ok(Some("It is 199.48.".into()))
        );
        assert_eq!(
            crate::tool_mentions::answer_for(&purpose, Answered::First(Ok(None))),
            Ok(None)
        );
    }
}
