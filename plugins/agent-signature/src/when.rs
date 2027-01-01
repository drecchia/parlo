//! What the user had chosen when a message was sent. Parlo may ask about it
//! much later, after another plugin took its time or waited for the user.
//!
//! All times are in Unix milliseconds. `now` is when it is asked: a change that
//! is later than that was made before the clock was set back, and counts.

use serde::{Deserialize, Serialize};

/// Changes kept. A message waits through far fewer.
const MOST_CHANGES: usize = 50;

/// Who is answering, and the line that stood above the message box, with since
/// when, oldest first. A line has the name, the sector and the format of its
/// time, whatever became of them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answering {
    /// The id of who was picked.
    pub chosen: Option<String>,
    lines: Vec<Change>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Change {
    line: Option<String>,
    at: i64,
}

impl Answering {
    /// The line from now on.
    pub fn show(&mut self, line: Option<String>, now: i64) {
        if self.lines.last().is_some_and(|last| last.line == line) {
            return;
        }
        // Made before the clock was set back, so before all it says from here on.
        for change in self.lines.iter_mut().filter(|change| change.at > now) {
            change.at = i64::MIN;
        }
        self.lines.push(Change { line, at: now });
        let over = self.lines.len().saturating_sub(MOST_CHANGES);
        self.lines.drain(..over);
    }

    /// The line of this moment; none while nobody was answering.
    pub fn line(&self, moment: i64, now: i64) -> Option<&str> {
        let mut made = self.lines.iter().rev();
        made.find(|change| was_made(change.at, moment, now))?
            .line
            .as_deref()
    }

    /// Whether the line changed after this moment.
    pub fn changed_since(&self, moment: i64, now: i64) -> bool {
        let last = self.lines.last();
        last.is_some_and(|last| !was_made(last.at, moment, now))
    }
}

/// Whether a message of this moment goes without the name: the user asked for
/// that, and had not put the name back.
pub fn skips(asked: i64, put_back: Option<i64>, moment: i64, now: i64) -> bool {
    was_made(asked, moment, now) && !put_back.is_some_and(|at| was_made(at, moment, now))
}

fn was_made(change: i64, moment: i64, now: i64) -> bool {
    change <= moment || change > now
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(answering: &mut Answering, line: &str, now: i64) {
        answering.show(Some(line.to_owned()), now);
    }

    #[test]
    fn a_message_has_the_line_of_when_it_was_sent() {
        let mut answering = Answering::default();
        assert_eq!(answering.line(5, 100), None);
        show(&mut answering, "Ana", 10);
        show(&mut answering, "Bia", 20);
        show(&mut answering, "Bia", 25);
        answering.show(None, 30);
        show(&mut answering, "Bia", 40);
        let line = |moment| answering.line(moment, 100);
        assert_eq!(line(9), None);
        assert_eq!(line(10), Some("Ana"));
        assert_eq!(line(19), Some("Ana"));
        assert_eq!(line(29), Some("Bia"));
        assert_eq!(line(30), None);
        assert_eq!(line(99), Some("Bia"));
        assert_eq!(answering.lines.len(), 4);
        assert!(answering.changed_since(39, 100));
        assert!(!answering.changed_since(40, 100));
    }

    #[test]
    fn a_clock_that_was_set_back_keeps_the_last_line() {
        let mut answering = Answering::default();
        show(&mut answering, "Ana", 1000);
        show(&mut answering, "Bia", 2000);
        // It is 500 again.
        assert_eq!(answering.line(500, 500), Some("Bia"));
        assert!(!answering.changed_since(400, 500));
        show(&mut answering, "Ana", 600);
        assert_eq!(answering.line(599, 700), Some("Bia"));
        assert_eq!(answering.line(600, 700), Some("Ana"));
    }

    #[test]
    fn old_lines_are_dropped() {
        let mut answering = Answering::default();
        for at in 0..60 {
            show(&mut answering, &at.to_string(), at);
        }
        assert_eq!(answering.lines.len(), MOST_CHANGES);
        assert_eq!(answering.line(59, 100), Some("59"));
        assert_eq!(answering.line(10, 100), Some("10"));
    }

    #[test]
    fn a_skip_is_for_messages_sent_while_it_was_on() {
        assert!(!skips(10, None, 9, 100));
        assert!(skips(10, None, 10, 100));
        assert!(!skips(10, Some(20), 9, 100));
        assert!(skips(10, Some(20), 19, 100));
        assert!(!skips(10, Some(20), 20, 100));
        // The clock was set back.
        assert!(skips(10, None, 5, 5));
        assert!(!skips(10, Some(20), 5, 5));
    }
}
