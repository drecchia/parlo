//! External tools asked by mention: `@name` in the message box asks the tool
//! named so in private, and a chat that allows mentions of a tool lets the
//! other side's `@name` of that tool get an answer sent back as a reply. Each
//! chat allows the tools checked in its menu, one by one.
//!
//! A query and its answer are local notes: they live only in this account's
//! encrypted archive, are drawn in the chat as bubbles of their own, and never
//! pass through WhatsApp. Nothing here logs a target, a query or an answer.

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::external_tools::Tool;
use crate::model::ChatId;

/// How long a tool's automatic answers count against its hourly limit.
pub const LIMIT_WINDOW: i64 = 3600;

/// One mention of a tool found in a text: the tool's index in Settings and
/// the byte range of `@name`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub tool: usize,
    pub start: usize,
    pub end: usize,
}

/// What a text asks of the tools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mention {
    /// No tool is mentioned: the text is ordinary.
    None,
    /// One tool, with the text left once its mention is taken out.
    Query { tool: usize, prompt: String },
    /// Two or more different tools: nothing is asked.
    Several,
    /// Only the mention, with no question around it.
    Empty { tool: usize },
}

/// A character that may stand next to a mention: anything but a letter, a
/// digit, `_`, `-` or another `@`, so `ada@tool.com` and `@tool_x` are not
/// mentions of `tool`.
fn boundary(character: char) -> bool {
    !(character.is_alphanumeric() || matches!(character, '_' | '-' | '@'))
}

/// The byte length of `name` at the start of `text`, compared without case.
fn prefix_len(text: &str, name: &str) -> Option<usize> {
    let mut rest = text.char_indices();
    let mut end = 0;
    for wanted in name.chars() {
        let (at, found) = rest.next()?;
        if !found.to_lowercase().eq(wanted.to_lowercase()) {
            return None;
        }
        end = at + found.len_utf8();
    }
    Some(end)
}

/// Every mention of an eligible tool in `text`, in order. A mention is `@`
/// at the start of the text or after a space or punctuation, followed by a
/// tool's whole name (any case) and then a space, punctuation or the end.
/// Where two names fit, the longer one wins.
pub fn find(text: &str, tools: &[Tool], eligible: impl Fn(&Tool) -> bool) -> Vec<Found> {
    let mut found = Vec::new();
    let mut previous = None;
    for (at, character) in text.char_indices() {
        let after_boundary = previous.is_none_or(boundary);
        previous = Some(character);
        if character != '@' || !after_boundary {
            continue;
        }
        let rest = &text[at + 1..];
        let best = tools
            .iter()
            .enumerate()
            .filter(|(_, tool)| eligible(tool))
            .filter_map(|(index, tool)| {
                let name = tool.name.trim();
                let length = prefix_len(rest, name)?;
                rest[length..]
                    .chars()
                    .next()
                    .is_none_or(boundary)
                    .then_some((index, length))
            })
            .max_by_key(|(_, length)| *length);
        if let Some((tool, length)) = best {
            found.push(Found {
                tool,
                start: at,
                end: at + 1 + length,
            });
        }
    }
    found
}

/// What `text` asks of the eligible tools.
pub fn parse(text: &str, tools: &[Tool], eligible: impl Fn(&Tool) -> bool) -> Mention {
    let found = find(text, tools, eligible);
    let Some(first) = found.first() else {
        return Mention::None;
    };
    if found.iter().any(|mention| mention.tool != first.tool) {
        return Mention::Several;
    }
    let prompt = without(text, &found);
    if prompt.chars().any(char::is_alphanumeric) {
        Mention::Query {
            tool: first.tool,
            prompt,
        }
    } else {
        Mention::Empty { tool: first.tool }
    }
}

/// A tool the message box may ask: it has a name and a target.
pub fn askable(tool: &Tool) -> bool {
    tool.usable()
}

/// A tool a contact may ask: usable, and with **Answer** on, since an
/// automatic reply needs an answer to send.
pub fn answers(tool: &Tool) -> bool {
    tool.usable() && tool.answer
}

/// The name a tool's permissions are kept under: its name without the
/// spaces around it, in lower case, as a mention matches it. A tool renamed
/// in Settings is a new tool, allowed nowhere.
pub fn tool_key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Whether a text being typed may turn into a query: a standalone `@`
/// followed by the start of an askable tool's name, or a whole mention. The
/// message box sends no typing state while it does.
pub fn may_ask(text: &str, tools: &[Tool]) -> bool {
    let mut previous = None;
    for (at, character) in text.char_indices() {
        let after_boundary = previous.is_none_or(boundary);
        previous = Some(character);
        if character != '@' || !after_boundary {
            continue;
        }
        let rest = &text[at + 1..];
        let word_end = rest
            .char_indices()
            .find(|(_, c)| c.is_whitespace())
            .map_or(rest.len(), |(end, _)| end);
        let typed = &rest[..word_end];
        let typing_name = tools.iter().filter(|tool| askable(tool)).any(|tool| {
            let name = tool.name.trim();
            // The word typed so far starts the name, or the name is there.
            prefix_len(name, typed).is_some() || prefix_len(rest, name).is_some()
        });
        if typing_name {
            return true;
        }
    }
    false
}

/// The text with the mentions taken out and the spaces around them
/// tidied: `disso, @tool? "x"` becomes `disso? "x"`.
fn without(text: &str, found: &[Found]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for mention in found {
        out.push_str(&text[from..mention.start]);
        let mut rest = &text[mention.end..];
        let before = out.trim_end_matches([' ', '\t']);
        let line_start = before.is_empty() || before.ends_with('\n');
        if line_start {
            // A mention that opened the line takes its comma or colon along.
            rest = rest.trim_start_matches([' ', '\t']);
            rest = rest.strip_prefix([',', ':', ';']).unwrap_or(rest);
            rest = rest.trim_start_matches([' ', '\t']);
        } else if rest.starts_with([' ', '\t']) && out.ends_with([' ', '\t']) {
            rest = rest.trim_start_matches([' ', '\t']);
        } else if rest.starts_with(['?', '!', '.', ',', ';', ':']) {
            // `disso, @tool?`: the comma addressed the tool.
            let trimmed = out.trim_end_matches([' ', '\t']).len();
            out.truncate(trimmed);
            if out.ends_with(',') && !rest.starts_with(',') {
                out.pop();
            }
        } else if rest.trim_start_matches([' ', '\t']).is_empty()
            || rest.trim_start_matches([' ', '\t']).starts_with('\n')
        {
            // A mention that closed the line takes its comma along.
            let trimmed = out.trim_end_matches([' ', '\t', ',']).len();
            out.truncate(trimmed);
            rest = rest.trim_start_matches([' ', '\t']);
        }
        // The rest is a suffix of the text: the next piece starts there.
        from = text.len() - rest.len();
    }
    out.push_str(&text[from..]);
    out.trim().to_owned()
}

/// How a query stands.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum QueryState {
    /// Sent to the tool, which has not finished.
    Waiting,
    /// The tool answered; the answer is a note of its own.
    Answered,
    /// The tool took it without an answer: **Answer** off, or an empty one.
    NoAnswer,
    /// The tool failed, with the sentence the Forward dialog's toast shows.
    Failed { reason: String },
    /// ZapFast closed before the tool finished.
    Interrupted,
}

/// What a local note is.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NoteKind {
    /// Our own question to a tool, typed in the message box.
    Query { text: String, state: QueryState },
    /// The tool's answer to the query with this id.
    Answer { text: String, query: String },
    /// A contact's mention that got no answer sent: the tool failed, did not
    /// answer, or the message could not go out.
    AutoFailed { sender: String, reason: String },
    /// A contact's mention over the tool's hourly limit, not asked.
    AutoLimited { sender: String },
    /// This sent message is a tool's automatic answer. Not drawn as a bubble:
    /// the message carries a mark instead.
    AutoSent { message: String },
}

/// Names the kind alone: notes hold queries and answers, which are never
/// logged.
impl std::fmt::Debug for NoteKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Query { .. } => "Query",
            Self::Answer { .. } => "Answer",
            Self::AutoFailed { .. } => "AutoFailed",
            Self::AutoLimited { .. } => "AutoLimited",
            Self::AutoSent { .. } => "AutoSent",
        })
    }
}

/// A note only this computer has, in one chat of one account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    pub chat: ChatId,
    /// When it was made, in Unix seconds, which places it among the messages.
    pub at: i64,
    /// The tool's name as Settings had it.
    pub tool: String,
    pub kind: NoteKind,
}

impl Note {
    /// A new note with a fresh id.
    pub fn new(chat: &str, tool: &str, kind: NoteKind) -> Self {
        Self {
            id: format!("tool-note-{:016x}", rand::random::<u64>()),
            chat: chat.to_owned(),
            at: crate::util::now(),
            tool: tool.to_owned(),
            kind,
        }
    }

    /// Whether the transcript draws it as a bubble.
    pub fn drawn(&self) -> bool {
        !matches!(self.kind, NoteKind::AutoSent { .. })
    }
}

/// Why a tool is being asked, carried to the worker and back with the answer.
#[derive(Clone, PartialEq, Eq)]
pub enum ToolPurpose {
    /// The Forward dialog: the answer becomes a draft.
    Draft,
    /// A query typed in the message box, by its note's id.
    Query { note: String },
    /// A contact's mention: the answer goes back as a reply to this message,
    /// after the tool's prefix.
    Auto {
        message: String,
        sender: String,
        prefix: String,
    },
}

/// The result an answer carries back for this purpose. A bot that answers
/// in several turns (#72) gives the Forward dialog's draft everything it has
/// said, which replaces the draft it left untouched, and a query or a
/// contact's mention only what it said last, as one more note or reply.
pub fn answer_for(
    purpose: &ToolPurpose,
    answered: crate::external_tools::Answered,
) -> Result<Option<String>, String> {
    use crate::external_tools::Answered;
    match (answered, purpose) {
        (Answered::First(result), _) => result,
        (Answered::More { whole, .. }, ToolPurpose::Draft) => Ok(Some(whole)),
        (Answered::More { text, .. }, _) => Ok(Some(text)),
    }
}

/// What the interface asks of mentions.
#[derive(Clone, PartialEq, Eq)]
pub enum ToolAction {
    /// The message box's text mentions a tool: ask it instead of sending.
    Ask { chat: ChatId, text: String },
    /// Copies an answer.
    Copy { chat: ChatId, note: String },
    /// Puts an answer in the message box, asking first when it holds text.
    Approve { chat: ChatId, note: String },
    /// The choice for a message box that held text: append, else replace.
    ApproveAs {
        chat: ChatId,
        note: String,
        append: bool,
    },
    /// Leaves the message box as it was.
    CancelApprove,
    /// Replaces the active `@` query with a tool's whole name, as the `@`
    /// list's Tools section picks it.
    InsertTool {
        name: String,
        start: usize,
        end: usize,
    },
    /// Removes a note, here only.
    Delete { chat: ChatId, note: String },
    /// Allows, or stops allowing, this chat's people to ask the tool with
    /// this name.
    SetTool {
        chat: ChatId,
        tool: String,
        on: bool,
    },
    /// Stops allowing this chat's people to ask any tool.
    ClearChat { chat: ChatId },
    /// The tool with this name left Settings: every chat of every account
    /// forgets it, unless another tool still has the name.
    ForgetTool { tool: String },
}

/// What the interface asks of the worker.
#[derive(Clone, PartialEq, Eq)]
pub enum NoteCommand {
    /// Stores a note, or replaces the one with its id.
    Put(Note),
    Delete {
        chat: ChatId,
        id: String,
    },
    /// Allows a chat's mentions of one tool (by [`tool_key`]) from this
    /// moment, or stops allowing them.
    SetTool {
        chat: ChatId,
        tool: String,
        since: Option<i64>,
    },
    /// Stops allowing a chat's mentions of every tool.
    ClearChat {
        chat: ChatId,
    },
    /// Forgets a tool (by [`tool_key`]) in every chat.
    ForgetTool {
        tool: String,
    },
    /// Turns the chats allowed before tools were allowed one by one into
    /// chats allowed to ask each of these tools (by [`tool_key`]), then
    /// forgets them.
    Migrate {
        tools: Vec<String>,
    },
    /// Remembers the Orca chat of `bot` that took this chat's messages, or
    /// forgets it (`crate::external_tools::OrcaThread`).
    OrcaChat {
        chat: ChatId,
        bot: String,
        orca_chat: Option<String>,
    },
    /// Sends a tool's answer as a reply to the mentioning message.
    Reply {
        chat: ChatId,
        text: String,
        message: String,
        sender: String,
        tool: String,
    },
}

/// Names the purpose alone: an automatic one names who asked.
impl std::fmt::Debug for ToolPurpose {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Draft => "Draft",
            Self::Query { .. } => "Query",
            Self::Auto { .. } => "Auto",
        })
    }
}

/// Names the action alone: a query carries the text typed.
impl std::fmt::Debug for ToolAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Ask { .. } => "Ask",
            Self::Copy { .. } => "Copy",
            Self::Approve { .. } => "Approve",
            Self::ApproveAs { .. } => "ApproveAs",
            Self::CancelApprove => "CancelApprove",
            Self::InsertTool { .. } => "InsertTool",
            Self::Delete { .. } => "Delete",
            Self::SetTool { .. } => "SetTool",
            Self::ClearChat { .. } => "ClearChat",
            Self::ForgetTool { .. } => "ForgetTool",
        })
    }
}

/// Names the command alone: a reply carries an answer, never logged.
impl std::fmt::Debug for NoteCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Put(_) => "Put",
            Self::Delete { .. } => "Delete",
            Self::SetTool { .. } => "SetTool",
            Self::ClearChat { .. } => "ClearChat",
            Self::ForgetTool { .. } => "ForgetTool",
            Self::Migrate { .. } => "Migrate",
            Self::OrcaChat { .. } => "OrcaChat",
            Self::Reply { .. } => "Reply",
        })
    }
}

/// What the worker tells the interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolEvent {
    /// This account's notes and allowed tools, as stored.
    Loaded {
        notes: Vec<Note>,
        /// Each chat's allowed tools (by [`tool_key`]), with when each was
        /// allowed.
        allowed: Vec<(ChatId, String, i64)>,
        /// Chats allowed by the switch that came before tools were allowed
        /// one by one, with when; [`NoteCommand::Migrate`] turns them into
        /// `allowed`.
        legacy: Vec<(ChatId, i64)>,
    },
    /// A note the worker made.
    Note(Note),
}

/// One account's notes, allowed tools and recent automatic answers.
#[derive(Default)]
pub struct AccountTools {
    notes: HashMap<ChatId, Vec<Note>>,
    /// Per chat, the tools its people may ask, by [`tool_key`], each with
    /// the moment it was allowed.
    allowed: HashMap<ChatId, HashMap<String, i64>>,
    /// When each tool was last asked by mention in each chat, by the tool's
    /// lowercase name, for the hourly limit. Kept in memory only.
    asked: HashMap<(ChatId, String), VecDeque<i64>>,
    /// The archive has been read once this session.
    loaded: bool,
    /// The tools Settings no longer has have been looked for this session.
    pruned: bool,
}

impl AccountTools {
    /// Replaces everything with what the archive holds, which the worker
    /// sends again whenever it lists the chats. On the first reading of a
    /// session, a query the tool was still answering when Parlo closed is
    /// interrupted, since its answer cannot arrive any more; those notes are
    /// returned to be stored so.
    pub fn load(&mut self, notes: Vec<Note>, allowed: Vec<(ChatId, String, i64)>) -> Vec<Note> {
        let first = !std::mem::replace(&mut self.loaded, true);
        self.notes.clear();
        let mut interrupted = Vec::new();
        for mut note in notes {
            if let NoteKind::Query { state, .. } = &mut note.kind
                && *state == QueryState::Waiting
                && first
            {
                *state = QueryState::Interrupted;
                interrupted.push(note.clone());
            }
            self.put(note);
        }
        self.allowed.clear();
        for (chat, tool, since) in allowed {
            self.set_allowed(&chat, &tool, Some(since));
        }
        interrupted
    }

    /// Adds a note, or replaces the one with its id.
    pub fn put(&mut self, note: Note) {
        let notes = self.notes.entry(note.chat.clone()).or_default();
        match notes.iter_mut().find(|known| known.id == note.id) {
            Some(known) => *known = note,
            None => {
                let at = notes.partition_point(|known| known.at <= note.at);
                notes.insert(at, note);
            }
        }
    }

    pub fn note(&self, chat: &str, id: &str) -> Option<&Note> {
        self.notes.get(chat)?.iter().find(|note| note.id == id)
    }

    pub fn remove(&mut self, chat: &str, id: &str) -> Option<Note> {
        let notes = self.notes.get_mut(chat)?;
        let at = notes.iter().position(|note| note.id == id)?;
        Some(notes.remove(at))
    }

    /// The chat's bubbles, oldest first.
    pub fn drawn(&self, chat: &str) -> Vec<Note> {
        self.notes
            .get(chat)
            .map(|notes| notes.iter().filter(|note| note.drawn()).cloned().collect())
            .unwrap_or_default()
    }

    /// The tool that sent this message by itself, if one did.
    pub fn sent_by(&self, chat: &str, message: &str) -> Option<&str> {
        self.notes
            .get(chat)?
            .iter()
            .find_map(|note| match &note.kind {
                NoteKind::AutoSent { message: sent } if sent == message => Some(note.tool.as_str()),
                _ => None,
            })
    }

    /// The messages of this chat that tools sent by themselves, with each
    /// one's tool.
    pub fn sent_marks(&self, chat: &str) -> HashMap<String, String> {
        self.notes
            .get(chat)
            .map(|notes| {
                notes
                    .iter()
                    .filter_map(|note| match &note.kind {
                        NoteKind::AutoSent { message } => {
                            Some((message.clone(), note.tool.clone()))
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// When this chat's mentions of the tool named `tool` were allowed, if
    /// they are.
    pub fn allowed_since(&self, chat: &str, tool: &str) -> Option<i64> {
        self.allowed.get(chat)?.get(&tool_key(tool)).copied()
    }

    /// How many tools this chat's people may ask.
    pub fn allowed_count(&self, chat: &str) -> usize {
        self.allowed.get(chat).map_or(0, HashMap::len)
    }

    /// Whether this chat's people may ask at least one tool.
    pub fn any_allowed(&self, chat: &str) -> bool {
        self.allowed_count(chat) > 0
    }

    /// The chats whose people may ask tools, each with its tools (by
    /// [`tool_key`], sorted), the chat allowed first first.
    pub fn allowed(&self) -> Vec<(ChatId, Vec<String>)> {
        let mut chats: Vec<_> = self
            .allowed
            .iter()
            .filter(|(_, tools)| !tools.is_empty())
            .map(|(chat, tools)| {
                let first = tools.values().min().copied().unwrap_or_default();
                let mut keys: Vec<String> = tools.keys().cloned().collect();
                keys.sort();
                (first, chat.clone(), keys)
            })
            .collect();
        chats.sort();
        chats
            .into_iter()
            .map(|(_, chat, keys)| (chat, keys))
            .collect()
    }

    /// Allows this chat's mentions of the tool named `tool` from `since`, or
    /// stops allowing them.
    pub fn set_allowed(&mut self, chat: &str, tool: &str, since: Option<i64>) {
        let key = tool_key(tool);
        if key.is_empty() {
            return;
        }
        match since {
            Some(since) => {
                self.allowed
                    .entry(chat.to_owned())
                    .or_default()
                    .insert(key, since);
            }
            None => {
                if let Some(tools) = self.allowed.get_mut(chat) {
                    tools.remove(&key);
                    if tools.is_empty() {
                        self.allowed.remove(chat);
                    }
                }
            }
        }
    }

    /// Stops allowing this chat's mentions of every tool.
    pub fn clear_chat(&mut self, chat: &str) {
        self.allowed.remove(chat);
    }

    /// Forgets the tool named `tool` in every chat; whether any chat had it.
    pub fn forget_tool(&mut self, tool: &str) -> bool {
        let key = tool_key(tool);
        let mut forgot = false;
        self.allowed.retain(|_, tools| {
            forgot |= tools.remove(&key).is_some();
            !tools.is_empty()
        });
        forgot
    }

    /// Whether the tools Settings no longer has are still to be looked for
    /// this session: true once, after the first reading. Later readings
    /// come while Settings may be mid-edit, a name half typed.
    pub fn take_prune(&mut self) -> bool {
        self.loaded && !std::mem::replace(&mut self.pruned, true)
    }

    /// The tools (by [`tool_key`]) some chat allows that are not in
    /// `known`, which Settings no longer has.
    pub fn unknown_tools(&self, known: &std::collections::HashSet<String>) -> Vec<String> {
        let mut unknown: Vec<String> = self
            .allowed
            .values()
            .flat_map(HashMap::keys)
            .filter(|key| !known.contains(*key))
            .cloned()
            .collect();
        unknown.sort();
        unknown.dedup();
        unknown
    }

    /// Counts an automatic answer of `tool` in `chat` at `now` when the
    /// tool's hourly `limit` allows one more, and says whether it did.
    pub fn take_turn(&mut self, chat: &str, tool: &str, limit: u32, now: i64) -> bool {
        let asked = self
            .asked
            .entry((chat.to_owned(), tool.trim().to_lowercase()))
            .or_default();
        while asked.front().is_some_and(|at| now - at >= LIMIT_WINDOW) {
            asked.pop_front();
        }
        if asked.len() >= limit as usize {
            return false;
        }
        asked.push_back(now);
        true
    }
}

/// What a query bubble says about its state.
pub fn state_label(state: &QueryState) -> String {
    match state {
        QueryState::Waiting => "Waiting for the answer…".to_owned(),
        QueryState::Answered => "Answered".to_owned(),
        QueryState::NoAnswer => "No answer".to_owned(),
        QueryState::Failed { reason } => reason.clone(),
        QueryState::Interrupted => "No answer: Parlo closed before it came".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::external_tools::ToolKind;

    fn tool(name: &str) -> Tool {
        Tool {
            name: name.into(),
            target: "https://example.com/hook".into(),
            ..Default::default()
        }
    }

    fn tools() -> Vec<Tool> {
        vec![tool("botName"), tool("Research bot"), tool("other")]
    }

    fn ask(text: &str) -> Mention {
        parse(text, &tools(), askable)
    }

    fn query(prompt: &str) -> Mention {
        Mention::Query {
            tool: 0,
            prompt: prompt.into(),
        }
    }

    #[test]
    fn a_mention_counts_at_the_start_the_middle_and_the_end() {
        assert_eq!(
            ask("@botName melhore a mensagem \"ola mundo\""),
            query("melhore a mensagem \"ola mundo\"")
        );
        assert_eq!(
            ask("melhore a mensagem \"ola mundo\" @botName"),
            query("melhore a mensagem \"ola mundo\"")
        );
        assert_eq!(
            ask("melhore @botName a mensagem"),
            query("melhore a mensagem")
        );
    }

    #[test]
    fn punctuation_next_to_a_mention_still_counts_and_is_tidied() {
        assert_eq!(
            ask("pode revisar o tom disso, @botName? \"ola mundo\""),
            query("pode revisar o tom disso? \"ola mundo\"")
        );
        assert_eq!(ask("@botName, resuma isto"), query("resuma isto"));
        assert_eq!(ask("(@botName) resuma"), query("() resuma"));
        assert_eq!(ask("oi @botName, tudo bem?"), query("oi, tudo bem?"));
        assert_eq!(ask("resuma isto @botName."), query("resuma isto."));
        assert_eq!(
            ask("linha um\n@botName linha dois"),
            query("linha um\nlinha dois")
        );
    }

    #[test]
    fn an_address_or_a_longer_word_is_not_a_mention() {
        assert_eq!(ask("escreva para fulano@botName.com"), Mention::None);
        assert_eq!(ask("@botNameX resuma"), Mention::None);
        assert_eq!(ask("@botName_x resuma"), Mention::None);
        assert_eq!(ask("@@botName resuma"), Mention::None);
    }

    #[test]
    fn the_name_matches_without_case() {
        assert_eq!(ask("@BOTNAME resuma"), query("resuma"));
        assert_eq!(ask("@botname resuma"), query("resuma"));
    }

    #[test]
    fn an_unknown_name_or_a_tool_without_target_is_ordinary_text() {
        assert_eq!(ask("@ana resuma isto"), Mention::None);
        let mut list = tools();
        list[0].target = "  ".into();
        assert_eq!(parse("@botName resuma", &list, askable), Mention::None);
        list[0].target = "bot".into();
        list[0].name = " ".into();
        assert_eq!(parse("@ resuma", &list, askable), Mention::None);
    }

    #[test]
    fn two_tools_are_refused_and_one_tool_twice_is_one() {
        assert_eq!(ask("@botName e @other resumam"), Mention::Several);
        assert_eq!(ask("@botName resuma, @BOTNAME"), query("resuma"));
    }

    #[test]
    fn a_mention_alone_has_no_question() {
        assert_eq!(ask("@botName"), Mention::Empty { tool: 0 });
        assert_eq!(ask("  @botName ?  "), Mention::Empty { tool: 0 });
    }

    #[test]
    fn a_name_with_a_space_is_typed_whole_and_the_longer_name_wins() {
        assert_eq!(
            ask("@Research bot find papers"),
            Mention::Query {
                tool: 1,
                prompt: "find papers".into()
            }
        );
        let list = vec![tool("Research"), tool("Research bot")];
        assert_eq!(
            parse("@research bot go", &list, askable),
            Mention::Query {
                tool: 1,
                prompt: "go".into()
            }
        );
        assert_eq!(
            parse("@research go", &list, askable),
            Mention::Query {
                tool: 0,
                prompt: "go".into()
            }
        );
    }

    #[test]
    fn contacts_reach_only_tools_that_answer() {
        let mut list = tools();
        list[0].answer = false;
        assert_eq!(parse("@botName oi", &list, answers), Mention::None);
        assert_eq!(parse("@botName oi", &list, askable), query("oi"));
        list[0].kind = ToolKind::Orca;
        list[0].answer = true;
        assert_eq!(parse("@botName oi", &list, answers), query("oi"));
    }

    #[test]
    fn typing_a_mention_is_noticed_before_it_is_whole() {
        let list = tools();
        assert!(may_ask("@", &list));
        assert!(may_ask("oi @bo", &list));
        assert!(may_ask("@botName resuma", &list));
        assert!(may_ask("@research bot x", &list));
        assert!(!may_ask("@ana oi", &list));
        assert!(!may_ask("ada@bo", &list));
        assert!(!may_ask("sem menção", &list));
    }

    #[test]
    fn notes_keep_time_order_and_an_open_query_is_interrupted_on_load() {
        let mut tools = AccountTools::default();
        let mut later = Note::new("c", "bot", NoteKind::AutoLimited { sender: "B".into() });
        later.at = 20;
        let mut earlier = Note::new(
            "c",
            "bot",
            NoteKind::Query {
                text: "@bot oi".into(),
                state: QueryState::Waiting,
            },
        );
        earlier.at = 10;
        let mut marker = Note::new(
            "c",
            "bot",
            NoteKind::AutoSent {
                message: "m1".into(),
            },
        );
        marker.at = 15;
        let interrupted = tools.load(
            vec![later.clone(), earlier.clone(), marker],
            vec![("c".into(), "bot".into(), 5)],
        );
        assert_eq!(interrupted.len(), 1);
        let drawn = tools.drawn("c");
        assert_eq!(
            drawn.iter().map(|note| note.at).collect::<Vec<_>>(),
            [10, 20]
        );
        assert!(matches!(
            &drawn[0].kind,
            NoteKind::Query {
                state: QueryState::Interrupted,
                ..
            }
        ));
        assert_eq!(tools.sent_by("c", "m1"), Some("bot"));
        assert_eq!(tools.sent_by("c", "m2"), None);
        assert_eq!(tools.allowed_since("c", " Bot "), Some(5));
        assert_eq!(tools.allowed_since("c", "other"), None);
        assert!(tools.remove("c", &later.id).is_some());
        assert_eq!(tools.drawn("c").len(), 1);
        // A later reading in the same session leaves a waiting query alone.
        let mut waiting = earlier.clone();
        waiting.id = "w".into();
        assert!(tools.load(vec![waiting], Vec::new()).is_empty());
    }

    #[test]
    fn the_hourly_limit_counts_per_chat_and_tool() {
        let mut tools = AccountTools::default();
        assert!(tools.take_turn("c", "Bot", 2, 0));
        assert!(tools.take_turn("c", "bot", 2, 10));
        assert!(!tools.take_turn("c", "bot", 2, 20));
        assert!(tools.take_turn("d", "bot", 2, 20), "another chat");
        assert!(tools.take_turn("c", "other", 2, 20), "another tool");
        assert!(
            tools.take_turn("c", "bot", 2, LIMIT_WINDOW),
            "an hour later"
        );
        assert!(
            !tools.take_turn("c", "bot", 0, 0),
            "a limit of 0 allows none"
        );
    }

    #[test]
    fn tools_are_allowed_one_by_one_per_chat() {
        let mut tools = AccountTools::default();
        assert!(!tools.any_allowed("c"), "nothing is allowed by default");
        tools.set_allowed("c", "Bot", Some(5));
        tools.set_allowed("c", "Research bot", Some(3));
        tools.set_allowed("d", "bot", Some(7));
        tools.set_allowed("e", "  ", Some(7));
        assert_eq!(tools.allowed_since("c", "BOT"), Some(5));
        assert_eq!(tools.allowed_count("c"), 2);
        assert!(
            !tools.any_allowed("e"),
            "a tool without a name is never kept"
        );
        assert_eq!(
            tools.allowed(),
            [
                (
                    "c".to_owned(),
                    vec!["bot".to_owned(), "research bot".to_owned()]
                ),
                ("d".to_owned(), vec!["bot".to_owned()]),
            ]
        );
        tools.set_allowed("c", "research bot", None);
        assert_eq!(tools.allowed_count("c"), 1);
        let known = ["research bot".to_owned()].into_iter().collect();
        assert_eq!(tools.unknown_tools(&known), ["bot"]);
        assert!(tools.forget_tool("Bot"));
        assert!(!tools.forget_tool("Bot"));
        assert!(!tools.any_allowed("c") && !tools.any_allowed("d"));
        assert!(tools.allowed().is_empty());
        tools.set_allowed("c", "bot", Some(1));
        tools.set_allowed("c", "other", Some(1));
        tools.clear_chat("c");
        assert!(!tools.any_allowed("c"));
    }

    #[test]
    fn debug_never_shows_a_note_text() {
        let note = Note::new(
            "c",
            "bot",
            NoteKind::Answer {
                text: "secret answer".into(),
                query: "q".into(),
            },
        );
        assert!(!format!("{note:?}").contains("secret"));
    }
}
