//! What the user reads: the band of a chat, its details, and the section in
//! Settings.

use parlo_plugin_types::{Arg, Label, MomentStyle, Node, Span, Tone};

use crate::health::{Health, Incident, MINUTE, State};
use crate::service::{Service, Why};
use crate::texts::duration;

/// Actions of the buttons.
pub const DETAILS: &str = "details";
pub const CHECK: &str = "check";
pub const TELL: &str = "tell";
pub const TELL_BACK: &str = "tell-back";
pub const DISMISS: &str = "dismiss";

/// Lines of one kind in a band, which stands over the chat all the time.
const MOST_LINES: usize = 4;
/// Problems listed for each service in the details.
const MOST_INCIDENTS: usize = 5;
/// Characters of a service's name.
const LONGEST_NAME: usize = 40;

/// A service as it is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seat {
    pub service: Service,
    pub health: Health,
    /// The health's own, or no data when the last check is long ago.
    pub state: State,
}

impl Seat {
    /// `longest` is how old the last check may be and still count.
    pub fn new(service: Service, health: Option<Health>, now: i64, longest: i64) -> Self {
        let health = health.unwrap_or_else(|| Health::new(service.clone()));
        let old = health
            .last
            .is_none_or(|last| now - last.at > longest || last.at > now);
        let state = if old { State::NoData } else { health.state() };
        Self {
            service,
            health,
            state,
        }
    }

    pub fn name(&self) -> String {
        named(&self.service)
    }

    fn why(&self) -> Option<Why> {
        if self.state == State::NoData && self.health.state() != State::NoData {
            let last = self.health.last.and_then(|last| last.why);
            let asked_to_wait = last.filter(|why| *why == Why::TooOften);
            return asked_to_wait.or(Some(Why::Old));
        }
        self.health.why()
    }

    /// When what is shown began: a problem, as the client is told of it.
    fn since(&self) -> Option<i64> {
        let trouble = self.health.trouble().map(|trouble| trouble.at);
        trouble.or(self.health.since())
    }
}

/// A service that is back, and the chat was being told about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Back {
    pub name: String,
    pub at: i64,
}

pub fn named(service: &Service) -> String {
    let name = service.name.trim();
    match name.char_indices().nth(LONGEST_NAME) {
        Some((at, _)) => format!("{}…", name[..at].trim_end()),
        None if name.is_empty() => "?".to_owned(),
        None => name.to_owned(),
    }
}

fn span(text: impl Into<Label>, tone: Tone, strong: bool) -> Span {
    Span {
        text: text.into(),
        tone,
        strong,
        background: None,
        strike: false,
    }
}

fn line(text: impl Into<Label>, tone: Tone) -> Node {
    Node::text(vec![span(text, tone, false)])
}

fn column(children: Vec<Node>) -> Node {
    stack(children, false)
}

fn stack(children: Vec<Node>, row: bool) -> Node {
    Node::Stack {
        row,
        align: None,
        children,
    }
}

fn moment(at: i64) -> Arg {
    Arg::Moment {
        at,
        style: MomentStyle::Moment,
    }
}

fn button(label: &str, action: &str, tone: Tone) -> Node {
    Node::button(label.into(), action, tone)
}

fn and_more(count: usize) -> Node {
    let text = Label::with("and {count} more", [("count", count.to_string().into())]);
    line(text, Tone::Secondary)
}

fn last_check(seats: &[Seat]) -> Node {
    let last = seats
        .iter()
        .filter_map(|seat| seat.health.last)
        .max_by_key(|last| last.at);
    let text = match last {
        Some(last) => Label::with("Last check {at}", [("at", moment(last.at))]),
        None => "Not checked yet".into(),
    };
    line(text, Tone::Secondary)
}

/// The band of a chat: what is wrong first, each on a line of its own.
pub fn band(seats: &[Seat], back: &[Back]) -> Node {
    let mut lines = Vec::new();
    for (state, key, tone) in [
        (State::Down, "down since {at}", Tone::Danger),
        (State::Slow, "slow since {at}", Tone::Warning),
    ] {
        let of = || seats.iter().filter(|seat| seat.state == state);
        for seat in of().take(MOST_LINES) {
            let text = Label::with(key, [("at", moment(seat.since().unwrap_or_default()))]);
            let name = Label::verbatim(format!("{}: ", seat.name()));
            // A client may be writing about it: it has to be seen.
            let state = Span {
                background: Some(tone),
                ..span(text, tone, false)
            };
            lines.push(Node::text(vec![span(name, Tone::Neutral, true), state]));
        }
        let more = of().count().saturating_sub(MOST_LINES);
        if more > 0 {
            lines.push(and_more(more));
        }
    }
    // One reason is often that of all of them.
    let mut unknown: Vec<(Option<Why>, Vec<&Seat>)> = Vec::new();
    for seat in seats.iter().filter(|seat| seat.state == State::NoData) {
        let why = seat.why();
        match unknown.iter_mut().find(|(other, _)| *other == why) {
            Some((_, same)) => same.push(seat),
            None => unknown.push((why, vec![seat])),
        }
    }
    for (why, same) in unknown.iter().take(MOST_LINES) {
        let services = ("services", names(same).into());
        let text = match why {
            Some(why) => Label::with(
                "{services}: no data, {why}",
                [services, ("why", reason(*why).into())],
            ),
            None => Label::with("{services}: no data", [services]),
        };
        lines.push(line(text, Tone::Neutral));
    }
    let fine: Vec<_> = seats
        .iter()
        .filter(|seat| seat.state == State::Well)
        .collect();
    if !fine.is_empty() {
        let text = Label::with("{services}: well", [("services", names(&fine).into())]);
        lines.push(line(text, Tone::Success));
    }

    let mut end = vec![last_check(seats), button("Details", DETAILS, Tone::Neutral)];
    if seats.iter().any(|seat| seat.state.is_problem()) {
        end.push(button("Tell the client", TELL, Tone::Accent));
    }
    if let [_] = lines[..] {
        end.insert(0, lines.remove(0));
    }
    lines.push(stack(end, true));

    if !back.is_empty() {
        for back in back.iter().take(MOST_LINES) {
            let args = [
                ("service", back.name.as_str().into()),
                ("at", moment(back.at)),
            ];
            let text = Label::with("{service} has been back since {at}. Tell this chat?", args);
            lines.push(line(text, Tone::Accent));
        }
        let buttons = vec![
            button("Tell it is back", TELL_BACK, Tone::Accent),
            button("Dismiss", DISMISS, Tone::Neutral),
        ];
        lines.push(stack(buttons, true));
    }
    column(lines)
}

fn names(seats: &[&Seat]) -> String {
    let names: Vec<_> = seats.iter().map(|seat| seat.name()).collect();
    names.join(", ")
}

/// The dialog of a chat: each service, since when, and its last 24 hours.
pub fn details(seats: &[Seat], now: i64, checking: bool) -> Node {
    let mut all: Vec<_> = seats.iter().map(|seat| detail(seat, now)).collect();
    all.push(check_button(checking));
    column(all)
}

fn check_button(checking: bool) -> Node {
    match checking {
        true => Node::Progress {
            label: "Checking…".into(),
        },
        false => button("Check now", CHECK, Tone::Neutral),
    }
}

fn detail(seat: &Seat, now: i64) -> Node {
    let health = &seat.health;
    let mut lines = vec![heading(seat)];
    if let Some(why) = seat.why().filter(|_| seat.state != State::Well) {
        let text = Label::with("Why: {why}", [("why", reason(why).into())]);
        lines.push(line(text, Tone::Neutral));
    }
    if seat.state == health.state()
        && let Some(since) = seat.since()
    {
        let args = [
            ("at", moment(since)),
            ("duration", duration(now - since).into()),
        ];
        let text = Label::with("Since {at}, for {duration}", args);
        lines.push(line(text, Tone::Neutral));
    }
    if let Some((state, why)) = health.doubt() {
        let text = match why.filter(|_| state != State::Well) {
            Some(why) => Label::with(
                "The last check found something else, {why}. The plugin checks again before it says so.",
                [("why", reason(why).into())],
            ),
            None => {
                "The last check found it well. The plugin checks again before it says so.".into()
            }
        };
        lines.push(line(text, Tone::Secondary));
    }
    lines.push(
        match health.last.and_then(|last| Some((last.at, last.took_ms?))) {
            Some((at, ms)) => {
                let args = [("at", moment(at)), ("ms", ms.to_string().into())];
                let text = Label::with("Last check {at}, answered in {ms} ms", args);
                line(text, Tone::Secondary)
            }
            None => last_check(std::slice::from_ref(seat)),
        },
    );
    lines.extend(last_day(health, now));
    column(lines)
}

fn heading(seat: &Seat) -> Node {
    let tone = match seat.state {
        State::Well => Tone::Success,
        State::Slow => Tone::Warning,
        State::Down => Tone::Danger,
        State::NoData => Tone::Neutral,
    };
    Node::text(vec![
        span(Label::verbatim(seat.name()), Tone::Neutral, true),
        span(Label::verbatim(": "), Tone::Neutral, true),
        span(state_name(seat.state), tone, true),
    ])
}

fn state_name(state: State) -> Label {
    match state {
        State::Well => "well",
        State::Slow => "slow",
        State::Down => "down",
        State::NoData => "no data",
    }
    .into()
}

fn last_day(health: &Health, now: i64) -> Vec<Node> {
    let shares = health.shares(now);
    let mut spans = vec![span("Last 24 hours:", Tone::Neutral, false)];
    for (key, ms) in [
        ("well {duration}", shares.well),
        ("slow {duration}", shares.slow),
        ("down {duration}", shares.down),
        ("no data {duration}", shares.no_data),
    ] {
        // Less than the texts can say.
        if ms >= MINUTE / 2 {
            let before = if spans.len() == 1 { " " } else { ", " };
            spans.push(span(Label::verbatim(before), Tone::Neutral, false));
            let text = Label::with(key, [("duration", duration(ms).into())]);
            spans.push(span(text, Tone::Neutral, false));
        }
    }
    if spans.len() == 1 {
        return Vec::new();
    }
    let incidents = health.incidents(now);
    let mut lines = vec![Node::text(spans)];
    lines.extend(incidents.iter().take(MOST_INCIDENTS).map(incident));
    if incidents.len() > MOST_INCIDENTS {
        lines.push(and_more(incidents.len() - MOST_INCIDENTS));
    }
    lines
}

fn incident(over: &Incident) -> Node {
    let key = match over.state {
        State::Slow => "Slow from {from} to {to}, {duration}: {why}",
        _ => "Down from {from} to {to}, {duration}: {why}",
    };
    let args = [
        ("from", moment(over.from)),
        ("to", moment(over.to)),
        ("duration", duration(over.to - over.from).into()),
        ("why", reason(over.why.unwrap_or(Why::Other)).into()),
    ];
    line(Label::with(key, args), Tone::Secondary)
}

/// The plugin's section in Settings, where what was typed can be tried.
pub fn settings(seats: &[Seat], on: bool, checking: bool) -> Node {
    if seats.is_empty() {
        return column(Vec::new());
    }
    if !on {
        return column(vec![line("Checks are off", Tone::Secondary)]);
    }
    let mut lines = Vec::new();
    for seat in seats {
        lines.push(heading(seat));
        if let Some(why) = seat.why().filter(|_| seat.state != State::Well) {
            let text = Label::with("Why: {why}", [("why", reason(why).into())]);
            lines.push(line(text, Tone::Secondary));
        }
    }
    lines.push(stack(vec![last_check(seats), check_button(checking)], true));
    column(lines)
}

/// The end of a sentence. Nothing of what the service itself wrote is in it.
fn reason(why: Why) -> Label {
    let text = match why {
        Why::Status(code) => {
            return Label::with(
                "it answered HTTP {code}",
                [("code", code.to_string().into())],
            );
        }
        Why::Slow(ms) => {
            return Label::with("it took {ms} ms", [("ms", ms.to_string().into())]);
        }
        Why::NoText => "the text is not in the answer",
        Why::NotJson => "the answer is not JSON",
        Why::NoField => "the field is not in the answer",
        Why::OtherValue => "the field has another value",
        Why::Partial => "the monitor reports a smaller problem",
        Why::Maintenance => "the monitor reports maintenance",
        Why::SaidDown => "the monitor reports a failure",
        Why::Unreachable => "the address cannot be reached",
        Why::TimedOut => "no answer came in time",
        Why::Broken => "the connection ended before the answer",
        Why::Offline => "there is no answer, and Parlo has no connection",
        Why::Network => "no service answers, check your own network",
        Why::NoAddress => "it has no address in Settings",
        Why::Refused => "this address is not allowed",
        Why::Unreadable => "its address could not be read",
        Why::Unfinished => "Settings do not say what is healthy",
        Why::TooLarge => "the answer is too long to look at",
        Why::TooOften => "it asked for fewer checks (HTTP 429)",
        Why::Old => "the last check is too long ago",
        Why::Other => "the check could not be made",
    };
    text.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::health::Network;
    use crate::service::Seen;

    #[test]
    fn every_reason_has_a_translation() {
        let catalog: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../i18n/pt-BR.json")).unwrap();
        for why in [
            Why::Status(500),
            Why::NoText,
            Why::NotJson,
            Why::NoField,
            Why::OtherValue,
            Why::Slow(1),
            Why::Partial,
            Why::Maintenance,
            Why::SaidDown,
            Why::Unreachable,
            Why::TimedOut,
            Why::Broken,
            Why::Offline,
            Why::Network,
            Why::NoAddress,
            Why::Refused,
            Why::Unreadable,
            Why::Unfinished,
            Why::TooLarge,
            Why::TooOften,
            Why::Old,
            Why::Other,
        ] {
            match reason(why) {
                Label::Text(key) | Label::Key { key, .. } => {
                    assert!(catalog.contains_key(&key), "{key:?}");
                }
                Label::Verbatim { .. } => panic!("{why:?} is not translated"),
            }
        }
    }

    /// Twenty services with full histories and long names fit in what the host
    /// takes of a tree that is kept in memory, and a band stays a band.
    #[test]
    fn the_largest_trees_are_small_enough() {
        let up = Network {
            online: true,
            answers: true,
        };
        let seat = |number: usize| {
            let service = Service {
                id: number.to_string(),
                name: "\u{1f6a8}".repeat(1_000),
                ..Service::default()
            };
            let mut health = Health::new(service.clone());
            let bad = Seen::Down(Why::Status(500));
            let checks = [bad, bad, Seen::Well, Seen::Well].repeat(30);
            for (seen, minute) in checks.into_iter().zip(1..) {
                health.take(seen, 1, minute * 60_000, up);
            }
            health.take(bad, 1, 121 * 60_000, up);
            health.take(bad, 1, 122 * 60_000, up);
            Seat::new(service, Some(health), 123 * 60_000, 600_000)
        };
        let seats: Vec<_> = (0..20).map(seat).collect();
        let size = |tree: &Node| serde_json::to_string(tree).unwrap().len();
        assert!(size(&details(&seats, 123 * 60_000, false)) < 512 * 1024);
        assert!(size(&settings(&seats, true, false)) < 512 * 1024);
        let band = band(&seats, &[]);
        let Node::Stack { children, .. } = &band else {
            panic!("a band is a stack");
        };
        // Four of them, how many more there are, and the buttons.
        assert_eq!(children.len(), 6);
    }
}
