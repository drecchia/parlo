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
//!
//! Unlike the branch's, a [`Watch`] can be kept in a record, so its times are
//! Unix seconds, and it holds at most twice [`MAX_ANSWER`] of text.

use std::ops::Range;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{MAX_ANSWER, one_line};

/// How long a chat must stay quiet after the bot's last turn before Parlo
/// stops reading it. A bot's background work that takes longer than this
/// finishes in Orca only.
pub const FOLLOW_UP: Duration = Duration::from_secs(120);
/// The longest Parlo follows one chat, however busy the bot keeps it.
pub const WATCH_LIMIT: Duration = Duration::from_secs(30 * 60);
/// How often a quiet chat is read once the bot has answered.
pub const QUIET_POLL: Duration = Duration::from_secs(5);
/// How far back the computer's clock may move without ending a wait.
const CLOCK_SLACK: i64 = 60;

/// What one read of the chat gave.
#[derive(PartialEq)]
pub enum Step {
    /// A turn ended with something new: `text` is what it said, `whole` all
    /// the bot has said since the message, both cut to [`MAX_ANSWER`].
    Answered { text: String, whole: String },
    /// Nothing new yet.
    Waiting,
}

/// The chat ended in an error: nothing more comes in it.
#[derive(PartialEq)]
pub struct Stopped {
    /// Orca's words, on one line.
    pub reason: Option<String>,
    /// Whether it is our message that failed, not one after ours once that
    /// was answered.
    pub ours: bool,
}

/// The state of following one chat.
#[derive(Clone, Serialize, Deserialize)]
pub struct Watch {
    /// The id Orca gave our message, which its text names in a read: the
    /// answer is what follows the message that carries it.
    mark: Option<String>,
    /// Whether the chat was started by this message, so holds nothing older.
    fresh: bool,
    /// The last message handed over, cut as [`clip`] does.
    last: Option<String>,
    /// All that was handed over, cut the same way.
    whole: String,
    /// The bot's messages in the previous read, for a read without a state.
    #[serde(skip)]
    previous: Option<Vec<String>>,
    /// The last read that differed from the one before, or showed the bot
    /// at work.
    last_activity: Option<i64>,
}

redacted!(Step, Stopped, Watch);

/// Orca's words when a read chat ended in an error: its newest entry is one. A
/// bot at work may still get over it, so then it is no end yet.
pub fn ended(read: &serde_json::Value) -> Option<Option<String>> {
    let newest = read.pointer("/result/entries")?.as_array()?.last()?;
    let working = read.pointer("/result/state").and_then(|s| s.as_str()) == Some("working");
    let error = newest.get("kind").and_then(|k| k.as_str()) == Some("error");
    (error && !working).then(|| one_line(newest.get("text")?.as_str()?))
}

/// Whether `span` has passed at `now`. A clock set far back counts as passed,
/// so it cannot stretch a wait.
fn passed(since: i64, now: i64, span: Duration) -> bool {
    let elapsed = now.saturating_sub(since);
    elapsed >= span.as_secs() as i64 || elapsed < -CLOCK_SLACK
}

impl Watch {
    /// Follows the chat after our message, found by `mark` (the id Orca gave
    /// it); `fresh` when the message started the chat.
    pub fn new(mark: Option<String>, fresh: bool) -> Self {
        Self {
            mark,
            fresh,
            last: None,
            whole: String::new(),
            previous: None,
            last_activity: None,
        }
    }

    /// Whether the bot has answered at least once.
    pub fn answered(&self) -> bool {
        self.last.is_some()
    }

    /// Takes one `orca agent read --json` of the chat, made at `now`.
    pub fn read(&mut self, read: &serde_json::Value, now: i64) -> Step {
        // A chat used before shows only earlier answers until our message
        // appears in it.
        let Some(said) = bot_messages(read, self.mark.as_deref(), self.fresh) else {
            return Step::Waiting;
        };
        let state = read.pointer("/result/state").and_then(|s| s.as_str());
        let changed = self.previous.as_ref() != Some(&said);
        // No state means unknown, never done: messages that stopped changing
        // between two reads are taken then. After an error nothing is added.
        let done = match state {
            _ if ended(read).is_some() => true,
            Some(state) => state == "done",
            None => !said.is_empty() && !changed,
        };
        if !done || changed {
            self.last_activity = Some(now);
        }
        let new = if done { self.unseen(&said) } else { &[] };
        let step = match new.last() {
            Some(last) => {
                self.last_activity = Some(now);
                self.last = Some(clip(last).to_owned());
                let text = new.join("\n\n");
                if !self.whole.is_empty() {
                    self.whole.push_str("\n\n");
                }
                self.whole.push_str(&text);
                self.whole = clip(&self.whole).to_owned();
                Step::Answered {
                    text: clip(&text).to_owned(),
                    whole: self.whole.clone(),
                }
            }
            None => Step::Waiting,
        };
        self.previous = Some(said);
        step
    }

    /// Whether the chat ended in an error, asked after [`Watch::read`] took the
    /// same read. `waited`: our message had time to show in the chat. Until
    /// then the error may be older than it.
    pub fn stopped(&self, read: &serde_json::Value, waited: bool) -> Option<Stopped> {
        let reason = ended(read)?;
        let entries = read.pointer("/result/entries")?.as_array()?;
        let newest = match turn(entries, self.mark.as_deref(), self.fresh) {
            Some(ours) => ours.end == entries.len(),
            None if waited || self.answered() => false,
            None => return None,
        };
        Some(Stopped {
            reason,
            ours: newest || !self.answered(),
        })
    }

    /// Whether to read the chat again at `now`, once the bot has answered:
    /// until it has been quiet for [`FOLLOW_UP`], and never past
    /// [`WATCH_LIMIT`] from `start`.
    pub fn keep_following(&self, start: i64, now: i64) -> bool {
        let since = self.last_activity.unwrap_or(start);
        !passed(since, now, FOLLOW_UP) && !passed(start, now, WATCH_LIMIT)
    }

    /// The bot's messages in this read that come after the last one handed
    /// over. When that one is no longer in the read (a new message to the
    /// bot, or a read window that moved past it), all of them.
    fn unseen<'a>(&self, said: &'a [String]) -> &'a [String] {
        let from = self
            .last
            .as_ref()
            .and_then(|last| said.iter().rposition(|text| clip(text) == last))
            .map_or(0, |at| at + 1);
        &said[from..]
    }
}

fn said(entry: &serde_json::Value, role: &str) -> bool {
    entry.get("kind").and_then(|k| k.as_str()) == Some("message")
        && entry.get("role").and_then(|r| r.as_str()) == Some(role)
}

/// What the bot said in our [`turn`], one entry per message, trimmed. Tool
/// runs and Orca's own `system` lines are not the bot's.
fn bot_messages(read: &serde_json::Value, mark: Option<&str>, fresh: bool) -> Option<Vec<String>> {
    let Some(entries) = read
        .pointer("/result/entries")
        .and_then(serde_json::Value::as_array)
    else {
        return Some(Vec::new());
    };
    Some(
        entries[turn(entries, mark, fresh)?]
            .iter()
            .filter(|entry| said(entry, "assistant"))
            .filter_map(|entry| entry.get("text")?.as_str())
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

/// The entries after our message and before the next message to the bot. Our
/// message is the newest one to the bot that carries `mark` (the id Orca gave
/// it, which its text names). Until the read shows it, a chat used before
/// (`fresh` false) gives `None`: what it holds answers earlier messages. A new
/// chat holds nothing older than ours, so there it is the first message to the
/// bot, and when that has left the read's window, everything in it.
fn turn(entries: &[serde_json::Value], mark: Option<&str>, fresh: bool) -> Option<Range<usize>> {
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
    Some(after..until)
}

/// The text cut to [`MAX_ANSWER`] bytes on a character boundary, trimmed.
fn clip(text: &str) -> &str {
    text[..text.floor_char_boundary(MAX_ANSWER)].trim()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FOLLOW: i64 = FOLLOW_UP.as_secs() as i64;
    const LIMIT: i64 = WATCH_LIMIT.as_secs() as i64;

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

    fn fresh() -> Watch {
        Watch::new(None, true)
    }

    fn answered(text: &str, whole: &str) -> Step {
        Step::Answered {
            text: text.into(),
            whole: whole.into(),
        }
    }

    #[test]
    fn the_answer_is_what_the_bot_said_after_the_message() {
        let mut watch = fresh();
        let entries = json!([
            user("From: PARLO (parlo) (handoff) hi"),
            tool(),
            bot(" Looking. "),
            bot("pong"),
        ]);
        assert_eq!(
            watch.read(&read(Some("done"), entries), 0),
            answered("Looking.\n\npong", "Looking.\n\npong")
        );
        assert!(watch.answered());
    }

    #[test]
    fn nothing_is_taken_while_the_bot_works() {
        let mut watch = fresh();
        let entries = json!([user("hi"), bot("half")]);
        assert_eq!(
            watch.read(&read(Some("working"), entries), 0),
            Step::Waiting
        );
        assert_eq!(
            watch.read(&read(Some("done"), json!([user("hi")])), 0),
            Step::Waiting
        );
        assert!(!watch.answered());
    }

    /// The bot of #72: it ends its first turn promising the figure, a
    /// background query ends in a `system` line, and a second turn says it.
    /// The plugin's instance ends in between, and the watch goes on from its
    /// record.
    #[test]
    fn a_turn_after_the_first_answer_is_handed_over_too() {
        let mut watch = fresh();
        let promise = "Looking it up. I'll send the balance when the query ends.";
        let first = json!([
            user("hi"),
            tool(),
            system("Started background command"),
            bot(promise),
        ]);
        assert_eq!(
            watch.read(&read(Some("done"), first.clone()), 0),
            answered(promise, promise)
        );
        let kept = serde_json::to_string(&watch).unwrap();
        let mut watch: Watch = serde_json::from_str(&kept).unwrap();
        // Still quiet: nothing new, and the chat is still followed.
        assert_eq!(watch.read(&read(Some("done"), first), 30), Step::Waiting);
        assert!(watch.keep_following(0, 30));
        let working = json!([
            user("hi"),
            tool(),
            system("Started background command"),
            bot(promise),
            system("Background command completed"),
            tool(),
        ]);
        assert_eq!(
            watch.read(&read(Some("working"), working), 30),
            Step::Waiting
        );
        let second = json!([
            user("hi"),
            tool(),
            system("Started background command"),
            bot(promise),
            system("Background command completed"),
            tool(),
            bot("The balance is 199.48."),
        ]);
        assert_eq!(
            watch.read(&read(Some("done"), second.clone()), 30),
            answered(
                "The balance is 199.48.",
                &format!("{promise}\n\nThe balance is 199.48.")
            )
        );
        // Read again, the same turn is not handed over twice.
        assert_eq!(watch.read(&read(Some("done"), second), 30), Step::Waiting);
    }

    #[test]
    fn a_quiet_chat_is_let_go_and_a_busy_one_only_up_to_the_limit() {
        let mut watch = fresh();
        let start = 1_700_000_000;
        let entries = json!([user("hi"), bot("pong")]);
        watch.read(&read(Some("done"), entries.clone()), start);
        let quiet = start + FOLLOW - 1;
        watch.read(&read(Some("done"), entries.clone()), quiet);
        assert!(watch.keep_following(start, quiet));
        assert!(!watch.keep_following(start, start + FOLLOW));
        // A clock corrected by a second goes on; one set back a day does not.
        assert!(watch.keep_following(start, start - 1));
        assert!(!watch.keep_following(start, start - 86_400));
        // A bot at work keeps it followed, but not forever.
        let mut at = start;
        while at < start + LIMIT {
            at += 60;
            watch.read(&read(Some("working"), entries.clone()), at);
        }
        assert!(!watch.keep_following(start, at));
    }

    #[test]
    fn a_read_without_state_takes_messages_that_stopped_changing() {
        let mut watch = fresh();
        let entries = json!([user("hi"), bot("pong")]);
        assert_eq!(watch.read(&read(None, entries.clone()), 0), Step::Waiting);
        assert_eq!(
            watch.read(&read(None, entries), 0),
            answered("pong", "pong")
        );
    }

    #[test]
    fn a_window_past_the_message_counts_all_the_bot_said_once() {
        let mut watch = fresh();
        assert_eq!(
            watch.read(&read(Some("done"), json!([bot("pong")])), 0),
            answered("pong", "pong")
        );
        // The window moved: only what follows the last handed-over message.
        assert_eq!(
            watch.read(&read(Some("done"), json!([bot("pong"), bot("more")])), 0),
            answered("more", "pong\n\nmore")
        );
    }

    #[test]
    fn in_a_chat_used_before_the_answer_follows_our_message() {
        let before = json!([user("From: whatsapp@Ada@1 --id msg_old"), bot("old answer")]);
        // Our message is not in the chat yet: the old answer is not ours.
        let mut watch = Watch::new(Some("msg_new".into()), false);
        assert_eq!(
            watch.read(&read(Some("done"), before.clone()), 0),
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
            watch.read(&read(Some("done"), after), 0),
            answered("new answer", "new answer")
        );
        // A new chat whose text names no id still finds the answer.
        let mut watch = Watch::new(Some("msg_unknown".into()), true);
        assert_eq!(
            watch.read(&read(Some("done"), before), 0),
            answered("old answer", "old answer")
        );
    }

    fn error() -> serde_json::Value {
        json!({"kind": "error", "text": " No saved\nconversation. "})
    }

    fn stopped(ours: bool) -> Option<Stopped> {
        let reason = Some("No saved conversation.".to_owned());
        Some(Stopped { reason, ours })
    }

    #[test]
    fn an_error_ends_the_chat_after_what_the_bot_said_before_it() {
        let mut watch = fresh();
        let entries = json!([user("hi"), bot("Looking."), error()]);
        // Orca gives no state for such a chat, and one read is enough.
        let dead = read(None, entries.clone());
        assert_eq!(watch.read(&dead, 0), answered("Looking.", "Looking."));
        assert_eq!(watch.stopped(&dead, false), stopped(true));
        // Read again, by the next instance: only the error is left.
        assert_eq!(watch.read(&dead, 1), Step::Waiting);
        assert_eq!(watch.stopped(&dead, false), stopped(true));
        // A bot still at work may get over it.
        let mut watch = fresh();
        let working = read(Some("working"), entries);
        assert_eq!(watch.read(&working, 0), Step::Waiting);
        assert_eq!(watch.stopped(&working, true), None);
        // One without words is an error all the same.
        let mute = read(None, json!([user("hi"), {"kind": "error"}]));
        let ended = watch.stopped(&mute, false).unwrap();
        assert_eq!((ended.reason, ended.ours), (None, true));
    }

    #[test]
    fn an_error_with_something_after_it_changes_nothing() {
        let mut watch = Watch::new(Some("new".into()), false);
        let entries = json!([user("old"), error(), user("--id new"), bot("pong")]);
        let alive = read(Some("done"), entries);
        assert_eq!(watch.read(&alive, 0), answered("pong", "pong"));
        assert_eq!(watch.stopped(&alive, true), None);
    }

    #[test]
    fn an_error_before_our_message_shows_counts_once_it_had_time_to() {
        let mut watch = Watch::new(Some("new".into()), false);
        let dead = read(None, json!([user("old"), bot("old answer"), error()]));
        assert_eq!(watch.read(&dead, 0), Step::Waiting);
        assert_eq!(watch.stopped(&dead, false), None);
        assert_eq!(watch.stopped(&dead, true), stopped(true));
    }

    /// The question after ours kills the chat while ours is still followed.
    #[test]
    fn an_error_of_a_later_message_is_not_ours_once_we_were_answered() {
        let dead = json!([user("--id a"), bot("pong"), user("--id b"), error()]);
        let mut watch = Watch::new(Some("--id a".into()), false);
        assert_eq!(
            watch.read(&read(None, dead.clone()), 0),
            answered("pong", "pong")
        );
        assert_eq!(watch.stopped(&read(None, dead), true), stopped(false));
        // Never answered, ours failed with it.
        let dead = read(None, json!([user("--id a"), user("--id b"), error()]));
        let mut watch = Watch::new(Some("--id a".into()), false);
        assert_eq!(watch.read(&dead, 0), Step::Waiting);
        assert_eq!(watch.stopped(&dead, true), stopped(true));
    }

    #[test]
    fn a_long_answer_is_cut_and_not_handed_over_again() {
        let mut watch = fresh();
        let long = "é".repeat(MAX_ANSWER);
        let entries = json!([bot(&long)]);
        let Step::Answered { text, whole } = watch.read(&read(Some("done"), entries.clone()), 0)
        else {
            panic!("no answer");
        };
        assert!(text.len() <= MAX_ANSWER && whole.len() <= MAX_ANSWER);
        assert_eq!(watch.read(&read(Some("done"), entries), 1), Step::Waiting);
        // What is kept in a record stays bounded, however much the bot says.
        let entries = json!([bot(&long), bot(&"x".repeat(MAX_ANSWER))]);
        assert!(watch.read(&read(Some("done"), entries), 2) != Step::Waiting);
        assert!(serde_json::to_string(&watch).unwrap().len() < 2 * MAX_ANSWER + 1024);
    }

    #[test]
    fn a_read_of_another_shape_is_no_answer() {
        let mut watch = fresh();
        for odd in [
            json!(null),
            json!([]),
            json!({"result": {"state": 3, "entries": {"0": "x"}}}),
            read(
                Some("done"),
                json!([null, 7, {"kind": "message"}, {"kind": "message", "role": "assistant", "text": 5}]),
            ),
        ] {
            assert_eq!(watch.read(&odd, 0), Step::Waiting);
        }
    }
}
