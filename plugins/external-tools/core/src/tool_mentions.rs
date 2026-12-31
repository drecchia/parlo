//! External tools asked by mention: `@name` in the message box asks the tool
//! named so in private, and a chat that allows mentions of a tool lets the
//! other side's `@name` of that tool get an answer sent back as a reply. Each
//! chat allows the tools checked in its menu, one by one.
//!
//! A query and its answer are local notes: they live only in this account's
//! encrypted archive, are drawn in the chat as bubbles of their own, and never
//! pass through WhatsApp.

use std::collections::VecDeque;

use parlo_plugin_types::{Choices, Item, Label, MessageStored};
use serde::{Deserialize, Serialize};

use crate::external_tools::{Answered, Tool};
use crate::texts;

/// How long a tool's automatic answers count against its hourly limit, in
/// milliseconds.
pub const LIMIT_WINDOW: i64 = 3_600_000;

/// One mention of a tool found in a text: the tool's index in Settings and
/// the byte range of `@name`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub tool: usize,
    pub start: usize,
    pub end: usize,
}

/// What a text asks of the tools.
#[derive(Clone, PartialEq, Eq)]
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
pub fn find(
    text: &str,
    tools: &[Item<Tool>],
    eligible: impl Fn(&Item<Tool>) -> bool,
) -> Vec<Found> {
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
                let length = prefix_len(rest, tool.fields.name())?;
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
pub fn parse(text: &str, tools: &[Item<Tool>], eligible: impl Fn(&Item<Tool>) -> bool) -> Mention {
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
pub fn askable(tool: &Item<Tool>) -> bool {
    tool.fields.usable()
}

/// A tool a contact may ask: usable, and with **Answer** on, since an
/// automatic reply needs an answer to send.
pub fn answers(tool: &Item<Tool>) -> bool {
    tool.fields.usable() && tool.fields.answer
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
    /// One the branch kept is a plain English text, which is a label too.
    Failed { reason: Label },
    /// Parlo closed before the tool finished.
    Interrupted,
}

/// What a local note is.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NoteKind {
    /// Our own question to a tool, typed in the message box.
    Query { text: String, state: QueryState },
    /// The tool's answer to the query with this id; empty for one to messages
    /// forwarded to it, when the message box was in use.
    Answer { text: String, query: String },
    /// Messages forwarded to the tool, which may have them, when Parlo closed
    /// before it answered.
    ForwardInterrupted,
    /// A contact's mention that got no answer sent: the tool failed, did not
    /// answer, or the message could not go out.
    AutoFailed { sender: String, reason: Label },
    /// The answer to a contact's mention may have gone out or not.
    AutoUnsure { sender: String },
    /// A contact's mention over the tool's hourly limit, not asked.
    AutoLimited { sender: String },
    /// This sent message is a tool's automatic answer. Only the branch keeps
    /// one: here the message carries its mark from the start.
    AutoSent { message: String },
}

/// Names the kind alone: notes hold queries and answers, which are never
/// logged.
impl std::fmt::Debug for NoteKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Query { .. } => "Query",
            Self::Answer { .. } => "Answer",
            Self::ForwardInterrupted => "ForwardInterrupted",
            Self::AutoFailed { .. } => "AutoFailed",
            Self::AutoUnsure { .. } => "AutoUnsure",
            Self::AutoLimited { .. } => "AutoLimited",
            Self::AutoSent { .. } => "AutoSent",
        })
    }
}

/// A note only this computer has: the value of a record of its chat, whose
/// key has the note's id.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    /// When it was made, in Unix milliseconds, which places it among the
    /// messages.
    pub at: i64,
    /// The tool's name as Settings had it.
    pub tool: String,
    pub kind: NoteKind,
}

redacted!(Mention, Note, QueryState);

/// How a query stands once the tool gave `result`.
pub fn query_state(result: &Answered) -> QueryState {
    match result {
        Ok(Some(_)) => QueryState::Answered,
        Ok(None) => QueryState::NoAnswer,
        Err(reason) => QueryState::Failed {
            reason: reason.clone(),
        },
    }
}

/// What goes back to a contact: the answer after the tool's prefix. `Err`
/// sends nothing, and is the reason for the note.
pub fn auto_reply(prefix: &str, result: Answered) -> Result<String, Label> {
    let text = result?.ok_or(texts::NO_ANSWER)?;
    let prefix = prefix.trim();
    Ok(if prefix.is_empty() {
        text
    } else {
        format!("{prefix} {text}")
    })
}

/// When one tool was asked by the mentions of one chat, in Unix milliseconds,
/// for its hourly limit. Kept in a record: an instance that stops when idle
/// would otherwise forget it within the hour.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Asked(VecDeque<i64>);

impl Asked {
    /// Counts one more automatic answer at `now` when the tool's hourly
    /// `limit` allows it, and says whether it did.
    pub fn take_turn(&mut self, limit: u32, now: i64) -> bool {
        while self.0.front().is_some_and(|at| now - at >= LIMIT_WINDOW) {
            self.0.pop_front();
        }
        if self.0.len() >= limit as usize {
            return false;
        }
        self.0.push_back(now);
        true
    }
}

/// The tool a contact's message asks, by its index, and the question. A
/// mention of a tool the chat does not allow (`allowed`), or did not allow yet
/// at the time of the message, is ordinary text. Only a new text nobody read
/// yet asks: not one of ours, an edit or history. The caller counts the answer
/// ([`Asked`]) before it asks.
pub fn incoming(
    message: &MessageStored,
    allowed: &Choices,
    tools: &[Item<Tool>],
) -> Option<(usize, String)> {
    let new = message.is_new && message.live && message.unread;
    if message.from_me || message.details.edited || !new {
        return None;
    }
    let parlo_plugin_types::Content::Text { text } = &message.content else {
        return None;
    };
    let at = message.details.at;
    // The message's time has whole seconds.
    let allows = |tool: &Item<Tool>| {
        let choice = allowed.get(&tool.id);
        answers(tool) && choice.is_some_and(|choice| at / 1000 >= choice.since / 1000)
    };
    match parse(text, tools, allows) {
        Mention::Query { tool, prompt } => Some((tool, prompt)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::external_tools::tolerant;
    use serde_json::{Value, json};

    fn listed(tools: Value) -> Vec<Item<Tool>> {
        tolerant(tools)
    }

    fn named(names: &[&str]) -> Vec<Item<Tool>> {
        let tool = |name: &&str| json!({"id": name, "name": name, "url": {"secret": "set"}});
        listed(names.iter().map(tool).collect())
    }

    fn tools() -> Vec<Item<Tool>> {
        named(&["botName", "Research bot", "other"])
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
        let list = listed(json!([{"id": "a", "name": "botName"}]));
        assert_eq!(parse("@botName resuma", &list, askable), Mention::None);
        let list = named(&[" "]);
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
        let list = named(&["Research", "Research bot"]);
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
        list[0].fields.answer = false;
        assert_eq!(parse("@botName oi", &list, answers), Mention::None);
        assert_eq!(parse("@botName oi", &list, askable), query("oi"));
        let list = listed(json!([{"id": "a", "name": "botName", "kind": "orca", "bot": "b"}]));
        assert_eq!(parse("@botName oi", &list, answers), query("oi"));
    }

    #[test]
    fn the_hourly_limit_outlives_the_instance() {
        let mut asked = Asked::default();
        assert!(asked.take_turn(2, 0));
        assert!(asked.take_turn(2, 10));
        let kept = serde_json::to_string(&asked).unwrap();
        let mut asked: Asked = serde_json::from_str(&kept).unwrap();
        assert!(!asked.take_turn(2, 20));
        assert!(asked.take_turn(2, LIMIT_WINDOW), "an hour later");
        assert!(!asked.take_turn(2, LIMIT_WINDOW + 1), "the second counts");
        assert!(
            !Asked::default().take_turn(0, 0),
            "a limit of 0 allows none"
        );
    }

    #[test]
    fn debug_never_shows_a_note_text() {
        let note = Note {
            at: 1,
            tool: "bot".into(),
            kind: NoteKind::Answer {
                text: "secret answer".into(),
                query: "q".into(),
            },
        };
        let shown = format!("{note:?} {:?} {:?}", note.kind, ask("@botName secret"));
        assert!(!shown.contains("secret"), "{shown}");
    }

    /// The branch keeps notes in this shape, and adoption hands them over.
    #[test]
    fn a_note_the_branch_stored_is_read_and_written_the_same() {
        for note in [
            json!({"at": 1, "tool": "Bot",
                "kind": {"kind": "query", "text": "@Bot oi",
                    "state": {"state": "failed", "reason": "Bot could not be reached"}}}),
            json!({"at": 2, "tool": "Bot",
                "kind": {"kind": "answer", "text": "olá", "query": "tool-note-1"}}),
            json!({"at": 3, "tool": "Bot",
                "kind": {"kind": "auto_failed", "sender": "Ada", "reason": "No answer"}}),
            json!({"at": 4, "tool": "Bot",
                "kind": {"kind": "auto_sent", "message": "m"}}),
        ] {
            let read: Note = serde_json::from_value(note.clone()).unwrap();
            assert_eq!(serde_json::to_value(read).unwrap(), note);
        }
    }

    #[test]
    fn a_contact_asks_only_a_checked_tool_and_only_with_new_messages() {
        let mut list = tools();
        list.extend(listed(json!([
            {"id": "Quiet", "name": "Quiet", "answer": false, "url": {"secret": "set"}},
        ])));
        let allowed = |tools: &[&str]| -> Choices {
            let tool = |tool: &&str| ((*tool).to_owned(), json!({"since": 100_700}));
            let tools: serde_json::Map<_, _> = tools.iter().map(tool).collect();
            serde_json::from_value(tools.into()).unwrap()
        };
        let checked = allowed(&["botName", "Quiet"]);
        let message = |text: &str, change: Value| {
            let mut message = json!({
                "ref": {"account": "1", "chat": "g", "id": "a"}, "sender": "x",
                "at": 100_000, "from-me": false, "is-new": true, "live": true, "unread": true,
                "content": {"kind": "text", "text": text},
            });
            for (key, value) in change.as_object().unwrap() {
                message[key] = value.clone();
            }
            serde_json::from_value::<MessageStored>(message).unwrap()
        };
        let asks = |text: &str, change| incoming(&message(text, change), &checked, &list);
        let question = "@botName deadline?";
        // Checked in the second the message came.
        assert_eq!(asks(question, json!({})), Some((0, "deadline?".to_owned())));
        let plain = message(question, json!({}));
        assert_eq!(incoming(&plain, &allowed(&[]), &list), None);
        for change in [
            json!({"from-me": true}),
            json!({"edited": true}),
            json!({"is-new": false}),
            json!({"live": false}),
            json!({"unread": false}),
            json!({"at": 99_999}),
            json!({"content": {"kind": "image", "caption": question}}),
        ] {
            assert_eq!(asks(question, change.clone()), None, "{change}");
        }
        for text in [
            "@Quiet deadline?",
            "@other deadline?",
            "@botName",
            "deadline? @Ana",
        ] {
            assert_eq!(asks(text, json!({})), None, "{text}");
        }
        // A tool the chat does not allow is ordinary text, so it does not
        // make the mention of an allowed one ambiguous.
        assert_eq!(
            asks("@botName like @other", json!({})),
            Some((0, "like @other".to_owned()))
        );
    }

    #[test]
    fn an_automatic_answer_goes_after_its_prefix_and_a_failure_not_at_all() {
        let some = |text: &str| Ok(Some(text.to_owned()));
        assert_eq!(
            auto_reply(" 🤖 Bot: ", some("Friday")),
            Ok("🤖 Bot: Friday".to_owned())
        );
        assert_eq!(auto_reply(" ", some("Friday")), Ok("Friday".to_owned()));
        assert_eq!(auto_reply("🤖", Ok(None)), Err(texts::NO_ANSWER.into()));
        let failure = texts::unreachable("Bot");
        assert_eq!(auto_reply("🤖", Err(failure.clone())), Err(failure));
    }

    #[test]
    fn a_query_ends_as_its_result_says() {
        assert!(query_state(&Ok(Some("hi".into()))) == QueryState::Answered);
        assert!(query_state(&Ok(None)) == QueryState::NoAnswer);
        let reason = texts::http_status("Bot", 500);
        assert!(query_state(&Err(reason.clone())) == QueryState::Failed { reason });
    }
}
