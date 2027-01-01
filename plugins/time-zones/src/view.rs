//! What the user sees, as trees. The English texts are the keys of `i18n/`.
//!
//! A tree stays on the screen until another one comes, so nothing here says
//! what the time is *now*: it would be wrong a minute later. The band has the
//! difference, which changes a few times a year, and the card and the dialog
//! say when it was that time.

use jiff::Timestamp;
use parlo_plugin::types::{
    Arg, Finding, Label, Menu, MenuItem, MomentStyle, Node, Severity, Span, Tone,
};

use crate::zone::{Place, Sure};

pub const OPEN: &str = "open";
pub const PAUSE: &str = "pause";
pub const RESUME: &str = "resume";
pub const FIND: &str = "find";
pub const FORGET: &str = "forget";
pub const OFF: &str = "off";
/// Followed by the name of a zone.
pub const USE: &str = "use/";

/// The name of the field in the dialog.
pub const CITY: &str = "city";

/// Zones of a search that are listed.
const LISTED: usize = 8;

/// The same for every chat, so that it opens without asking the plugin.
pub fn menu() -> Menu {
    Menu {
        items: vec![
            MenuItem::action("Time zone of this contact…".into(), OPEN),
            MenuItem::Setting {
                setting: "warn".to_owned(),
            },
            MenuItem::action("Ask nothing for the rest of today".into(), PAUSE),
        ],
    }
}

/// Above the message box. `asks`: the user wants to be asked at night here.
pub fn band(place: Option<(&Place, i32)>, asks: bool) -> Node {
    let Some((place, ahead)) = place else {
        // Without a zone nothing can be asked, which the user should know.
        let text = "The time zone of this contact is not known, so nothing is asked at night.";
        let set = Node::button("Set it…".into(), OPEN, Tone::Neutral);
        let off = Node::button("Never ask here".into(), OFF, Tone::Neutral);
        return row(match asks {
            true => vec![line(text, Tone::Secondary), set, off],
            false => Vec::new(),
        });
    };
    if ahead == 0 {
        return row(Vec::new());
    }
    let key = match ahead > 0 {
        true => "It is {length} later there ({city})",
        false => "It is {length} earlier there ({city})",
    };
    let args = [
        ("length", length(ahead.unsigned_abs()).into()),
        ("city", place.city().into()),
    ];
    let mut children = vec![line(Label::with(key, args), Tone::Neutral)];
    if place.sure != Sure::Said {
        children.push(line("A guess from the number", Tone::Secondary));
        children.push(Node::button("Check…".into(), OPEN, Tone::Neutral));
    }
    row(children)
}

/// The card of a message that is about to leave. The same id each time: one
/// the user passed over is not asked again.
pub fn night(place: &Place, now: Timestamp) -> Finding {
    let key = match place.sure {
        Sure::Said => "It was {time} in {city} when Parlo was about to send this.",
        Sure::Guessed | Sure::Mostly => {
            "It was {time} in {city} when Parlo was about to send this. That the contact is there is a guess from the number."
        }
    };
    let args = [
        ("time", place.time(now).into()),
        ("city", place.city().into()),
    ];
    Finding {
        id: "night".to_owned(),
        level: Severity::Stop,
        text: Label::with(key, args),
        answer: Some("Send anyway".into()),
    }
}

/// The zone of a contact and how to correct it. `paused` is the moment until
/// which nothing is asked, and `found` what a search brought.
pub fn dialog(
    place: Option<&Place>,
    now: Timestamp,
    paused: Option<i64>,
    found: Option<&[String]>,
) -> Node {
    let mut children = Vec::new();
    match place {
        None => children.push(line(
            "The number does not say where this contact is.",
            Tone::Neutral,
        )),
        Some(place) => {
            children.push(line(Label::verbatim(&place.name), Tone::Neutral));
            let args = [
                ("here", moment(now.as_millisecond())),
                ("there", place.time(now).into()),
            ];
            children.push(line(
                Label::with("{here} here, {there} there", args),
                Tone::Neutral,
            ));
            let (why, button) = match place.sure {
                Sure::Said => (
                    "You said so.",
                    Node::button("Go by the number again".into(), FORGET, Tone::Neutral),
                ),
                sure => (
                    match sure {
                        Sure::Mostly => {
                            "A guess from the number, which says where the line is from, not where the person is. A small part of that place has another time."
                        }
                        _ => {
                            "A guess from the number, which says where the line is from, not where the person is."
                        }
                    },
                    Node::button("This is right".into(), use_zone(&place.name), Tone::Accent),
                ),
            };
            children.push(line(why, Tone::Secondary));
            children.push(button);
        }
    }
    children.push(Node::Input {
        name: CITY.to_owned(),
        label: "Another city or time zone".into(),
        value: String::new(),
        lines: None,
        max: Some(40),
        placeholder: Some("Lisbon, or Europe/Lisbon".into()),
        submit: Some(FIND.to_owned()),
    });
    children.push(Node::button("Look for it".into(), FIND, Tone::Neutral));
    if let Some(found) = found {
        children.extend(results(found));
    }
    if let Some(until) = paused {
        let text = Label::with(
            "Nothing is asked until {moment}.",
            [("moment", moment(until))],
        );
        children.push(line(text, Tone::Secondary));
        children.push(Node::button("Ask again".into(), RESUME, Tone::Neutral));
    }
    stack(false, children)
}

fn results(found: &[String]) -> Vec<Node> {
    let buttons = found.iter().take(LISTED);
    let mut nodes: Vec<_> = buttons
        .map(|name| Node::button(Label::verbatim(name), use_zone(name), Tone::Neutral))
        .collect();
    if found.is_empty() {
        let text =
            "No time zone has this name. Try a large city with the same time, by its English name.";
        nodes.push(line(text, Tone::Secondary));
    }
    if found.len() > LISTED {
        nodes.push(line(
            "There are more. Write more of the name.",
            Tone::Secondary,
        ));
    }
    nodes
}

fn use_zone(name: &str) -> String {
    format!("{USE}{name}")
}

/// `45 min`, `3 h`, `5 h 30 min`: the units read the same in every language the
/// plugin has.
fn length(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

/// Parlo writes it in the language and the time zone of whoever reads it.
fn moment(at: i64) -> Arg {
    Arg::Moment {
        at,
        style: MomentStyle::Moment,
    }
}

fn line(text: impl Into<Label>, tone: Tone) -> Node {
    Node::text(vec![Span {
        text: text.into(),
        tone,
        strong: false,
        background: None,
        strike: false,
    }])
}

fn row(children: Vec<Node>) -> Node {
    stack(true, children)
}

fn stack(row: bool, children: Vec<Node>) -> Node {
    Node::Stack {
        row,
        align: None,
        children,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Timestamp {
        "2026-05-11T06:12:00Z".parse().unwrap()
    }

    fn place(said: &str, number: &str) -> Place {
        Place::of(said, &format!("{number}@s.whatsapp.net")).unwrap()
    }

    /// The texts and buttons, as a story writes them but in Portuguese too.
    fn lines(node: &Node) -> Vec<String> {
        match node {
            Node::Stack { children, .. } => children.iter().flat_map(lines).collect(),
            Node::Text { spans, .. } => vec![said(&spans[0].text)],
            Node::Button { label, .. } => vec![format!("[{}]", said(label))],
            Node::Input { .. } => vec!["<city>".to_owned()],
            _ => panic!("nothing else is drawn"),
        }
    }

    fn said(label: &Label) -> String {
        match label {
            Label::Text(text) => text.clone(),
            Label::Verbatim { verbatim } => verbatim.clone(),
            Label::Key { key, args } => args.iter().fold(key.clone(), |text, (name, arg)| {
                let arg = match arg {
                    Arg::Text(arg) => arg,
                    _ => "{moment}",
                };
                text.replace(&format!("{{{name}}}"), arg)
            }),
        }
    }

    #[test]
    fn the_band_says_the_difference_and_that_it_is_a_guess() {
        let guessed = place("", "819012345678");
        let wanted = [
            "It is 12 h later there (Tokyo)",
            "A guess from the number",
            "[Check…]",
        ];
        assert_eq!(lines(&band(Some((&guessed, 720)), true)), wanted);
        let confirmed = place("America/New_York", "819012345678");
        let earlier = ["It is 1 h 30 min earlier there (New York)"];
        assert_eq!(lines(&band(Some((&confirmed, -90)), false)), earlier);
    }

    #[test]
    fn there_is_no_band_where_the_clocks_agree_or_nothing_is_asked() {
        let guessed = place("", "5511987654321");
        assert!(lines(&band(Some((&guessed, 0)), true)).is_empty());
        assert!(lines(&band(None, false)).is_empty());
        assert_eq!(lines(&band(None, true)).len(), 3);
    }

    #[test]
    fn the_card_says_when_it_was_that_time_and_can_be_passed_over() {
        let finding = night(&place("", "5511987654321"), now());
        let text = said(&finding.text);
        assert!(text.starts_with("It was 03:12 in Sao Paulo when"), "{text}");
        assert!(text.ends_with("a guess from the number."), "{text}");
        assert_eq!(finding.answer, Some("Send anyway".into()));
        let confirmed = night(&place("Asia/Tokyo", "5511987654321"), now());
        assert!(!said(&confirmed.text).contains("guess"));
        assert_eq!(confirmed.id, finding.id);
    }

    #[test]
    fn the_dialog_offers_to_confirm_a_guess_and_to_take_back_what_was_said() {
        let of = |place: &Place| lines(&dialog(Some(place), now(), None, None));
        let guessed = of(&place("", "5511987654321"));
        assert_eq!(
            guessed[..2],
            ["America/Sao_Paulo", "{moment} here, 03:12 there"]
        );
        assert!(guessed.contains(&"[This is right]".to_owned()));
        let confirmed = of(&place("America/Sao_Paulo", "5511987654321"));
        assert!(confirmed.contains(&"[Go by the number again]".to_owned()));
        assert!(!confirmed.contains(&"[This is right]".to_owned()));
    }

    #[test]
    fn a_search_lists_some_and_says_when_there_are_more_or_none() {
        let names: Vec<String> = (0..9).map(|n| format!("Europe/{n}")).collect();
        let listed = lines(&stack(false, results(&names)));
        assert_eq!(listed[0], "[Europe/0]");
        assert_eq!(listed.len(), LISTED + 1);
        assert_eq!(results(&names[..LISTED]).len(), LISTED);
        assert_eq!(results(&[]).len(), 1);
    }

    #[test]
    fn a_length_has_hours_and_minutes() {
        assert_eq!([45, 60, 345].map(length), ["45 min", "1 h", "5 h 45 min"]);
    }
}
