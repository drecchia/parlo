//! Follows an Orca bot's chat after a message to it, turn by turn.
//!
//! A bot may end its turn before it has the answer: it says "I'm looking it
//! up, I'll send the figure when the query finishes", starts the query in
//! the background, and Orca reports the chat `done`. When the query ends, a
//! new turn starts in the same chat (Orca files the background task's end as
//! a `system` message, not as a message to the bot) and the bot says the
//! rest. So the first `done` is not the end: [`Watch`] keeps reading after it
//! and hands over what each later turn says, until the chat has been quiet
//! for [`FOLLOW_UP`] (#72).

use std::time::{Duration, Instant};

use super::MAX_ANSWER;

/// How long a chat must stay quiet after the bot's last turn before Parlo
/// stops reading it. A bot's background work that takes longer than this
/// finishes in Orca only.
pub(super) const FOLLOW_UP: Duration = Duration::from_secs(120);
/// The longest Parlo follows one chat, however busy the bot keeps it.
pub(super) const WATCH_LIMIT: Duration = Duration::from_secs(30 * 60);
/// How often a quiet chat is read once the bot has answered.
pub(super) const QUIET_POLL: Duration = Duration::from_secs(5);

/// What one read of the chat gave.
#[derive(Debug, PartialEq)]
pub(super) enum Step {
    /// A turn ended with something new: `text` is what it said, `whole` all
    /// the bot has said since the message, both cut to [`MAX_ANSWER`].
    Answered { text: String, whole: String },
    /// Nothing new yet.
    Waiting,
}

/// The state of following one chat.
pub(super) struct Watch {
    /// The id Orca gave our message, which its text names in a read: the
    /// answer is what follows the message that carries it.
    mark: Option<String>,
    /// Whether the chat was started by this message, so holds nothing older.
    fresh: bool,
    /// Each message the bot said and Parlo already handed over.
    delivered: Vec<String>,
    /// The bot's messages in the previous read, for a read without a state.
    previous: Option<Vec<String>>,
    /// The last read that differed from the one before, or showed the bot
    /// at work.
    last_activity: Option<Instant>,
}

/// A new chat, with no id to find our message by.
impl Default for Watch {
    fn default() -> Self {
        Self::new(None, true)
    }
}

impl Watch {
    /// Follows the chat after our message, found by `mark` (the id Orca gave
    /// it); `fresh` when the message started the chat.
    pub(super) fn new(mark: Option<String>, fresh: bool) -> Self {
        Self {
            mark,
            fresh,
            delivered: Vec::new(),
            previous: None,
            last_activity: None,
        }
    }

    /// Whether the bot has answered at least once.
    #[cfg(test)]
    fn answered(&self) -> bool {
        !self.delivered.is_empty()
    }

    /// Takes one `orca agent read --json` of the chat, made at `now`.
    pub(super) fn read(&mut self, read: &serde_json::Value, now: Instant) -> Step {
        // A chat used before shows only earlier answers until our message
        // appears in it.
        let Some(said) = bot_messages(read, self.mark.as_deref(), self.fresh) else {
            return Step::Waiting;
        };
        let state = read.pointer("/result/state").and_then(|s| s.as_str());
        // No state means unknown, never done: messages that stopped changing
        // between two reads are taken then.
        let done = match state {
            Some(state) => state == "done",
            None => !said.is_empty() && self.previous.as_ref() == Some(&said),
        };
        if !done || self.previous.as_ref() != Some(&said) {
            self.last_activity = Some(now);
        }
        self.previous = Some(said.clone());
        if !done {
            return Step::Waiting;
        }
        let new = self.unseen(&said);
        if new.is_empty() {
            return Step::Waiting;
        }
        self.last_activity = Some(now);
        let text = clip(&new.join("\n\n"));
        self.delivered.extend(new);
        let whole = clip(&self.delivered.join("\n\n"));
        if text.is_empty() {
            return Step::Waiting;
        }
        Step::Answered { text, whole }
    }

    /// Whether to read the chat again at `now`, once the bot has answered:
    /// until it has been quiet for [`FOLLOW_UP`], and never past
    /// [`WATCH_LIMIT`] from `start`.
    pub(super) fn keep_following(&self, start: Instant, now: Instant) -> bool {
        let since = self.last_activity.unwrap_or(start);
        now < since + FOLLOW_UP && now < start + WATCH_LIMIT
    }

    /// The bot's messages in this read that come after the last one handed
    /// over. When that one is no longer in the read (a new message to the
    /// bot, or a read window that moved past it), all of them.
    fn unseen(&self, said: &[String]) -> Vec<String> {
        let from = self
            .delivered
            .last()
            .and_then(|last| said.iter().rposition(|text| text == last))
            .map_or(0, |at| at + 1);
        said[from..].to_vec()
    }
}

/// What the bot said after our message and before the next message to it,
/// one entry per message, trimmed. Our message is the newest one to the bot
/// that carries `mark` (the id Orca gave it, which its text names). Until the
/// read shows it, a chat used before (`fresh` false) gives `None`: what it
/// holds answers earlier messages. A new chat holds nothing older than ours,
/// so there it is the first message to the bot, and when that has left the
/// read's window, everything the bot said in it. Tool runs and Orca's own
/// `system` lines are not the bot's.
fn bot_messages(read: &serde_json::Value, mark: Option<&str>, fresh: bool) -> Option<Vec<String>> {
    let Some(entries) = read
        .pointer("/result/entries")
        .and_then(serde_json::Value::as_array)
    else {
        return Some(Vec::new());
    };
    let said = |entry: &serde_json::Value, role: &str| {
        entry.get("kind").and_then(|k| k.as_str()) == Some("message")
            && entry.get("role").and_then(|r| r.as_str()) == Some(role)
    };
    let asked = |entry: &serde_json::Value| said(entry, "user");
    let ours = match mark {
        Some(mark) => entries.iter().rposition(|entry| {
            asked(entry)
                && entry
                    .get("text")
                    .and_then(|t| t.as_str())
                    .is_some_and(|text| text.contains(mark))
        }),
        None if fresh => None,
        None => entries.iter().rposition(asked),
    };
    let after = match ours {
        Some(at) => at + 1,
        None if fresh => entries.iter().position(asked).map_or(0, |at| at + 1),
        None => return None,
    };
    // A later message to the bot (another send, or its owner typing in
    // Orca) starts what answers it, not us.
    let until = entries[after..]
        .iter()
        .position(asked)
        .map_or(entries.len(), |at| after + at);
    Some(
        entries[after..until]
            .iter()
            .filter(|entry| said(entry, "assistant"))
            .filter_map(|entry| entry.get("text")?.as_str())
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

/// The text cut to [`MAX_ANSWER`] bytes on a character boundary, trimmed.
fn clip(text: &str) -> String {
    let mut end = text.len().min(MAX_ANSWER);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(state: Option<&str>, entries: serde_json::Value) -> serde_json::Value {
        match state {
            Some(state) => json!({"ok": true, "result": {"state": state, "entries": entries}}),
            None => json!({"ok": true, "result": {"entries": entries}}),
        }
    }

    fn user(text: &str) -> serde_json::Value {
        json!({"kind": "message", "role": "user", "text": text})
    }

    fn bot(text: &str) -> serde_json::Value {
        json!({"kind": "message", "role": "assistant", "text": text})
    }

    fn system(text: &str) -> serde_json::Value {
        json!({"kind": "message", "role": "system", "text": text})
    }

    fn tool() -> serde_json::Value {
        json!({"kind": "tool", "name": "Agent", "state": "completed"})
    }

    fn answered(text: &str, whole: &str) -> Step {
        Step::Answered {
            text: text.into(),
            whole: whole.into(),
        }
    }

    #[test]
    fn the_answer_is_what_the_bot_said_after_the_message() {
        let mut watch = Watch::default();
        let now = Instant::now();
        let entries = json!([
            user("From: PARLO (parlo) (handoff) hi"),
            tool(),
            bot(" Looking. "),
            bot("pong"),
        ]);
        assert_eq!(
            watch.read(&read(Some("done"), entries), now),
            answered("Looking.\n\npong", "Looking.\n\npong")
        );
        assert!(watch.answered());
    }

    #[test]
    fn nothing_is_taken_while_the_bot_works() {
        let mut watch = Watch::default();
        let now = Instant::now();
        let entries = json!([user("hi"), bot("half")]);
        assert_eq!(
            watch.read(&read(Some("working"), entries), now),
            Step::Waiting
        );
        assert_eq!(
            watch.read(&read(Some("done"), json!([user("hi")])), now),
            Step::Waiting
        );
        assert!(!watch.answered());
    }

    /// The bot of #72: it ends its first turn promising the figure, a
    /// background query ends in a `system` line, and a second turn says it.
    #[test]
    fn a_turn_after_the_first_answer_is_handed_over_too() {
        let mut watch = Watch::default();
        let start = Instant::now();
        let first = json!([
            user("hi"),
            tool(),
            system("Started background command"),
            bot("Looking it up. I'll send the balance when the query ends."),
        ]);
        assert_eq!(
            watch.read(&read(Some("done"), first.clone()), start),
            answered(
                "Looking it up. I'll send the balance when the query ends.",
                "Looking it up. I'll send the balance when the query ends."
            )
        );
        let later = start + Duration::from_secs(30);
        // Still quiet: nothing new, and the chat is still followed.
        assert_eq!(watch.read(&read(Some("done"), first), later), Step::Waiting);
        assert!(watch.keep_following(start, later));
        let working = json!([
            user("hi"),
            tool(),
            system("Started background command"),
            bot("Looking it up. I'll send the balance when the query ends."),
            system("Background command completed"),
            tool(),
        ]);
        assert_eq!(
            watch.read(&read(Some("working"), working), later),
            Step::Waiting
        );
        let second = json!([
            user("hi"),
            tool(),
            system("Started background command"),
            bot("Looking it up. I'll send the balance when the query ends."),
            system("Background command completed"),
            tool(),
            bot("The balance is 199.48."),
        ]);
        assert_eq!(
            watch.read(&read(Some("done"), second.clone()), later),
            answered(
                "The balance is 199.48.",
                "Looking it up. I'll send the balance when the query ends.\n\nThe balance is 199.48."
            )
        );
        // Read again, the same turn is not handed over twice.
        assert_eq!(
            watch.read(&read(Some("done"), second), later),
            Step::Waiting
        );
    }

    #[test]
    fn a_quiet_chat_is_let_go_and_a_busy_one_only_up_to_the_limit() {
        let mut watch = Watch::default();
        let start = Instant::now();
        let entries = json!([user("hi"), bot("pong")]);
        watch.read(&read(Some("done"), entries.clone()), start);
        let quiet = start + FOLLOW_UP - Duration::from_secs(1);
        watch.read(&read(Some("done"), entries.clone()), quiet);
        assert!(watch.keep_following(start, quiet));
        assert!(!watch.keep_following(start, start + FOLLOW_UP));
        // A bot at work keeps it followed, but not forever.
        let mut at = start;
        while at < start + WATCH_LIMIT {
            at += Duration::from_secs(60);
            watch.read(&read(Some("working"), entries.clone()), at);
        }
        assert!(!watch.keep_following(start, at));
    }

    #[test]
    fn a_read_without_state_takes_messages_that_stopped_changing() {
        let mut watch = Watch::default();
        let now = Instant::now();
        let entries = json!([user("hi"), bot("pong")]);
        assert_eq!(watch.read(&read(None, entries.clone()), now), Step::Waiting);
        assert_eq!(
            watch.read(&read(None, entries), now),
            answered("pong", "pong")
        );
    }

    #[test]
    fn a_window_past_the_message_counts_all_the_bot_said_once() {
        let mut watch = Watch::default();
        let now = Instant::now();
        assert_eq!(
            watch.read(&read(Some("done"), json!([bot("pong")])), now),
            answered("pong", "pong")
        );
        // The window moved: only what follows the last handed-over message.
        assert_eq!(
            watch.read(&read(Some("done"), json!([bot("pong"), bot("more")])), now),
            answered("more", "pong\n\nmore")
        );
    }

    #[test]
    fn in_a_chat_used_before_the_answer_follows_our_message() {
        let now = Instant::now();
        let before = json!([user("From: whatsapp@Ada@1 --id msg_old"), bot("old answer")]);
        // Our message is not in the chat yet: the old answer is not ours.
        let mut watch = Watch::new(Some("msg_new".into()), false);
        assert_eq!(
            watch.read(&read(Some("done"), before.clone()), now),
            Step::Waiting
        );
        let after = json!([
            user("From: whatsapp@Ada@1 --id msg_old"),
            bot("old answer"),
            user("From: whatsapp@Ada@1 --id msg_new"),
            bot("new answer"),
            user("From: the owner, typed in Orca"),
            bot("an answer to the owner"),
        ]);
        // A message the owner typed afterwards neither hides ours nor adds
        // its answer to ours.
        assert_eq!(
            watch.read(&read(Some("done"), after), now),
            answered("new answer", "new answer")
        );
        // A new chat whose text names no id still finds the answer.
        let mut watch = Watch::new(Some("msg_unknown".into()), true);
        assert_eq!(
            watch.read(&read(Some("done"), before), now),
            answered("old answer", "old answer")
        );
    }

    #[test]
    fn a_long_answer_is_cut() {
        let mut watch = Watch::default();
        let entries = json!([bot(&"é".repeat(MAX_ANSWER))]);
        let Step::Answered { text, whole } =
            watch.read(&read(Some("done"), entries), Instant::now())
        else {
            panic!("no answer");
        };
        assert!(text.len() <= MAX_ANSWER && whole.len() <= MAX_ANSWER);
    }
}
