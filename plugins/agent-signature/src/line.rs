//! The line with the name: how it is written, and when a message needs it.

use parlo_plugin::types::{SendKind, TicketState};
use serde::{Deserialize, Serialize};

pub const DEFAULT_FORMAT: &str = "*{name}:*";
const NAME: &str = "{name}";
const SECTOR: &str = "{sector}";
/// A message is known this long after it left, at the latest.
const JUST_NOW: i64 = 60 * 1000;

/// An item of the setting `people`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub sector: String,
}

/// The first line of a message with a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    /// The format has a sign of its own, such as the colon of `*{name}:*`.
    marked: bool,
}

impl Person {
    /// None for someone without a name.
    pub fn line(&self, format: &str) -> Option<Line> {
        let (name, sector) = (plain_name(&self.name), plain_name(&self.sector));
        if name.is_empty() {
            return None;
        }
        let format = if sector.is_empty() && format.contains(SECTOR) {
            DEFAULT_FORMAT
        } else {
            format
        };
        let own = format.replace(SECTOR, "").replace(NAME, "");
        let marked = |c: char| !c.is_alphanumeric() && !c.is_whitespace() && !is_markup(c);
        let text = format
            .replace(['\r', '\n'], " ")
            .replace(SECTOR, &sector)
            .replace(NAME, &name);
        Some(Line {
            text: text.trim().to_owned(),
            marked: own.contains(marked),
        })
        .filter(|line| !line.text.is_empty())
    }
}

impl Line {
    /// Whether a text begins with this line, also typed by hand: without the
    /// bold, or in small letters. Where nothing but the name is in the line,
    /// it has to be the very same, or "bia" to a client would be a signature.
    pub fn is_on(&self, text: &str) -> bool {
        let bare = |text: &str| one_line(&text.replace(is_markup, "")).to_lowercase();
        let first = first_line(text);
        first == self.text || self.marked && bare(first) == bare(&self.text)
    }
}

pub fn first_line(text: &str) -> &str {
    let first = text.trim_start().lines().next().unwrap_or_default();
    first.trim_end()
}

/// The signs WhatsApp formats with.
fn is_markup(c: char) -> bool {
    matches!(c, '*' | '_' | '~' | '`')
}

/// A name that can stand inside bold: on one line, without signs that format or
/// that nobody sees. A `_` between two letters, as in `ana_souza`, formats
/// nothing.
fn plain_name(name: &str) -> String {
    let chars: Vec<char> = name.chars().filter(|c| !is_hidden(*c)).collect();
    let is_letter = |at: Option<usize>| {
        at.and_then(|at| chars.get(at))
            .is_some_and(|c| c.is_alphanumeric())
    };
    let kept = chars.iter().enumerate().filter(|(at, c)| match c {
        '_' => is_letter(at.checked_sub(1)) && is_letter(Some(at + 1)),
        c => !is_markup(**c),
    });
    let name = one_line(&kept.map(|(_, c)| *c).collect::<String>());
    if name.chars().all(|c| is_joiner(c) || c == ' ') {
        return String::new();
    }
    name
}

/// Signs without a shape, those that turn the direction of a line among them.
fn is_hidden(c: char) -> bool {
    c.is_control() && !c.is_whitespace()
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}' | '\u{200e}' | '\u{200f}'
            | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}'
            | '\u{feff}' | '\u{ffa0}' | '\u{fff9}'..='\u{fffb}')
}

/// Signs without a shape that emoji and some scripts need between others.
fn is_joiner(c: char) -> bool {
    matches!(c, '\u{200c}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0000}'..='\u{e01ef}')
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Who is answering: the one chosen. The only one there is needs no choice, but
/// does not take the place of someone chosen who is gone.
pub fn current<'a>(people: &'a [Person], chosen: Option<&str>) -> Option<&'a Person> {
    match (chosen, people) {
        (Some(chosen), _) => people.iter().find(|one| one.id == chosen),
        (None, [only]) => Some(only),
        (None, _) => None,
    }
}

/// Whether the name belongs in a send. `captions`: a file without one gets it.
pub fn belongs(kind: SendKind, text: &str, captions: bool) -> bool {
    match kind {
        SendKind::Text => true,
        SendKind::Media => captions || !text.trim().is_empty(),
        SendKind::Edit => false,
    }
}

/// Whether the name is there whatever was shown before. A file is uploaded
/// first, and someone else's text may pass it on the way.
pub fn is_in_every(show: &str, kind: SendKind) -> bool {
    show == "every" || kind == SendKind::Media
}

/// The text with the line on top, or the line alone over a file without a
/// caption. The text stays as it is, so its mentions do too.
pub fn sign(text: &str, line: &str) -> String {
    if text.trim().is_empty() {
        line.to_owned()
    } else {
        format!("{line}\n{text}")
    }
}

/// What the chat last showed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    /// None after a message of a plugin, or two names that came out of order.
    pub line: Option<String>,
    /// The newest message of ours there, in Unix milliseconds.
    pub at: i64,
}

impl Shown {
    /// After a message that is not the user's own, whatever is on it.
    pub fn broken(self) -> Self {
        Self { line: None, ..self }
    }

    /// After a message of ours from `at`, with this line on it if it has one.
    /// One from the phone may come late, and be older than what is known.
    pub fn after(before: Option<Self>, line: Option<String>, at: i64) -> Option<Self> {
        let Some(before) = before else {
            let line = Some(line?);
            return Some(Self { line, at });
        };
        let line = match line {
            Some(line) if at < before.at && before.line.as_ref() != Some(&line) => None,
            None => before.line,
            line => line,
        };
        let at = at.max(before.at);
        Some(Self { line, at })
    }
}

/// An earlier send with a name, or of a plugin, whose message is not known yet.
pub struct Earlier {
    /// None for a plugin's: there is no telling whose name it has.
    pub line: Option<String>,
    /// None when Parlo holds it no longer: it left just now, or was given up.
    pub state: Option<TicketState>,
    /// When it was sent, in Unix milliseconds.
    pub at: i64,
}

/// Whether a message needs the line, where it is not in every one. In doubt it
/// does: a name twice does no harm, a missing one takes a message for someone
/// else's. A clock that was set back by as much counts as time that passed.
pub fn is_due(
    line: &str,
    shown: Option<&Shown>,
    earlier: &[Earlier],
    now: i64,
    again_after: i64,
) -> bool {
    let is_shown = shown.is_some_and(|shown| {
        shown.line.as_deref() == Some(line) && (now - shown.at).abs() < again_after
    });
    // One that is held comes later, if ever. Of one given up nothing comes.
    let may_come_between = |send: &Earlier| match send.state {
        Some(state) => state != TicketState::Parked,
        None => now - send.at < JUST_NOW,
    };
    let mut others = earlier
        .iter()
        .filter(|send| send.line.as_deref() != Some(line));
    !is_shown || others.any(may_come_between)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 60 * 60 * 1000;

    fn person(name: &str, sector: &str) -> Person {
        Person {
            id: name.to_lowercase(),
            name: name.to_owned(),
            sector: sector.to_owned(),
        }
    }

    fn line(name: &str, sector: &str, format: &str) -> String {
        person(name, sector).line(format).expect("a line").text
    }

    #[test]
    fn the_format_is_the_users() {
        assert_eq!(line("Ana", "", DEFAULT_FORMAT), "*Ana:*");
        let both = "*{name} - {sector}:*";
        assert_eq!(line("Ana", "Support", both), "*Ana - Support:*");
        assert_eq!(line("Ana", "", both), "*Ana:*");
        assert_eq!(
            line("Ana", "Support", "_{sector}_ | {name}"),
            "_Support_ | Ana"
        );
        assert_eq!(line("Ana", "", "{name}\nhere"), "Ana here");
        assert_eq!(person("Ana", "").line("  "), None);
    }

    #[test]
    fn a_name_cannot_break_the_bold() {
        for (name, shown) in [
            ("*Ana*", "*Ana:*"),
            ("An*a", "*Ana:*"),
            ("~Ana~ `x`", "*Ana x:*"),
            ("_Ana_", "*Ana:*"),
            ("ana_souza", "*ana_souza:*"),
            ("Ana\r\nSouza\n", "*Ana Souza:*"),
            ("  Ana * ", "*Ana:*"),
            ("José 😀 D'Ávila", "*José 😀 D'Ávila:*"),
            ("{sector}", "*{sector}:*"),
            ("Ana\u{202e}", "*Ana:*"),
            ("\u{2067}A\u{200b}na", "*Ana:*"),
            ("👩\u{200d}💻 Ana", "*👩\u{200d}💻 Ana:*"),
            ("می\u{200c}نا", "*می\u{200c}نا:*"),
        ] {
            assert_eq!(line(name, "", DEFAULT_FORMAT), shown, "{name:?}");
        }
        assert_eq!(line("Ana", "*N_1*", "*{name}, {sector}*"), "*Ana, N_1*");
        for empty in [
            "",
            "  \n",
            "***",
            "_",
            "\u{200b}\u{2060}",
            "\u{200d} \u{fe0f}",
            "\u{3164}",
        ] {
            assert_eq!(person(empty, "Support").line("*{sector}*"), None);
        }
    }

    #[test]
    fn someone_chosen_who_is_gone_is_nobody() {
        let two = [person("Ana", ""), person("Bia", "")];
        let id = |people, chosen| current(people, chosen).map(|one: &Person| one.id.as_str());
        assert_eq!(id(&two, Some("bia")), Some("bia"));
        assert_eq!(id(&two, None), None);
        assert_eq!(id(&two[..1], None), Some("ana"));
        assert_eq!(id(&two[..1], Some("bia")), None);
        assert_eq!(id(&[], None), None);
    }

    #[test]
    fn a_file_without_a_caption_gets_one_only_by_choice() {
        assert!(belongs(SendKind::Media, "the menu", false));
        assert!(!belongs(SendKind::Media, " \n", false));
        assert!(belongs(SendKind::Media, "", true));
        assert!(belongs(SendKind::Text, "hi", false));
        assert!(!belongs(SendKind::Edit, "hi", true));
    }

    #[test]
    fn a_line_typed_by_hand_is_known() {
        let ana = person("Ana", "").line(DEFAULT_FORMAT).unwrap();
        for typed in [
            "*Ana:*\nhi",
            "Ana:\nhi",
            "\n *ana:* \nhi",
            "*Ana:*",
            "*Ana:*\r\nhi",
        ] {
            assert!(ana.is_on(typed), "{typed:?}");
        }
        for other in ["Ana: hi", "Ana\nhi", "hi\n*Ana:*", "*Bia:*\nhi", ""] {
            assert!(!ana.is_on(other), "{other:?}");
        }
    }

    #[test]
    fn a_name_alone_has_to_be_the_very_line() {
        let bold = person("Bia", "").line("*{name}*").unwrap();
        let plain = person("Bia", "").line("{name}").unwrap();
        assert!(bold.is_on("*Bia*\nhi") && plain.is_on("Bia\nhi"));
        for text in ["bia\nhi", "Bia!", "*bia*\nhi", "_Bia_\nhi"] {
            assert!(!bold.is_on(text) && !plain.is_on(text), "{text:?}");
        }
        assert!(!bold.is_on("Bia\nhi"));
    }

    #[test]
    fn the_text_below_stays_as_it_is() {
        let text = " @15550001111 *look*:\n> quoted\n```code```  ";
        assert_eq!(sign(text, "*Ana:*").strip_prefix("*Ana:*\n"), Some(text));
        assert_eq!(sign("", "*Ana:*"), "*Ana:*");
        assert_eq!(sign(" \n", "*Ana:*"), "*Ana:*");
    }

    fn shown(line: &str, hour: i64) -> Shown {
        Shown {
            line: Some(line.to_owned()),
            at: hour * HOUR,
        }
    }

    #[test]
    fn the_line_is_due_first_and_when_something_changed() {
        let ana = shown("*Ana:*", 100);
        let due = |line, hour| is_due(line, Some(&ana), &[], hour * HOUR, 4 * HOUR);
        assert!(is_due("*Ana:*", None, &[], 0, 4 * HOUR));
        assert!(!due("*Ana:*", 100));
        assert!(!due("*Ana:*", 103));
        assert!(due("*Ana:*", 104));
        assert!(due("*Bia:*", 100));
        // The clock was set back.
        assert!(!due("*Ana:*", 99));
        assert!(due("*Ana:*", 2));
    }

    #[test]
    fn an_earlier_send_never_stands_for_the_name() {
        use TicketState::{Checking, Parked, Queued, Sending};
        let now = 100 * HOUR;
        let due = |before: Option<&Shown>, sends: &[(&str, Option<TicketState>, i64)]| {
            let earlier = sends.iter().map(|(line, state, ago)| Earlier {
                line: Some((*line).to_owned()),
                state: *state,
                at: now - ago,
            });
            let earlier: Vec<_> = earlier.collect();
            is_due("*Ana:*", before, &earlier, now, 4 * HOUR)
        };
        // A file that uploads comes after the text that is sent meanwhile.
        for state in [
            Some(Sending),
            Some(Checking),
            Some(Queued),
            Some(Parked),
            None,
        ] {
            assert!(due(None, &[("*Ana:*", state, 0)]), "{state:?}");
        }
        // Someone else's stands between, or may.
        let ana = shown("*Ana:*", 100);
        for state in [Some(Checking), Some(Queued), Some(Sending), None] {
            assert!(due(Some(&ana), &[("*Bia:*", state, 0)]), "{state:?}");
        }
        assert!(!due(Some(&ana), &[("*Ana:*", Some(Sending), 0)]));
        // A plugin's, on its way.
        let of_plugin = Earlier {
            line: None,
            state: Some(Queued),
            at: now,
        };
        assert!(is_due("*Ana:*", Some(&ana), &[of_plugin], now, 4 * HOUR));
        // Held, or given up long ago.
        assert!(!due(Some(&ana), &[("*Bia:*", Some(Parked), 0)]));
        assert!(!due(Some(&ana), &[("*Bia:*", None, HOUR)]));
    }

    #[test]
    fn what_was_shown_follows_the_messages() {
        let after = |before, line: Option<&str>, hour| {
            Shown::after(before, line.map(str::to_owned), hour * HOUR)
        };
        assert_eq!(after(None, None, 5), None);
        let broken = Some(shown("*Ana:*", 5).broken());
        assert!(is_due("*Ana:*", broken.as_ref(), &[], 5 * HOUR, 4 * HOUR));
        assert_eq!(after(broken.clone(), None, 5), broken);
        assert_eq!(after(broken, Some("*Ana:*"), 5), Some(shown("*Ana:*", 5)));
        assert_eq!(after(None, Some("*Ana:*"), 5), Some(shown("*Ana:*", 5)));
        let ana = || Some(shown("*Ana:*", 5));
        assert_eq!(after(ana(), None, 8), Some(shown("*Ana:*", 8)));
        assert_eq!(after(ana(), Some("*Bia:*"), 6), Some(shown("*Bia:*", 6)));
        // From the phone, and told late.
        assert_eq!(after(ana(), None, 3), ana());
        assert_eq!(after(ana(), Some("*Ana:*"), 3), ana());
        // Another name that comes late: it may stand above or below the last.
        let late = after(ana(), Some("*Bia:*"), 3);
        let due = |line| is_due(line, late.as_ref(), &[], 5 * HOUR, 4 * HOUR);
        assert!(due("*Ana:*") && due("*Bia:*"));
        // A second one that comes late changes nothing.
        let late = after(after(ana(), Some("*Bia:*"), 3), Some("*Bia:*"), 4);
        assert!(is_due("*Bia:*", late.as_ref(), &[], 5 * HOUR, 4 * HOUR));
        let newer = after(late, Some("*Bia:*"), 6);
        assert!(!is_due("*Bia:*", newer.as_ref(), &[], 6 * HOUR, 4 * HOUR));
    }

    #[test]
    fn a_file_always_has_the_name() {
        assert!(is_in_every("first", SendKind::Media));
        assert!(!is_in_every("first", SendKind::Text));
        assert!(is_in_every("every", SendKind::Text));
    }
}
