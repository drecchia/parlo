//! The words and numbers of the pacing page and of a batch's review, as plain
//! functions: the window only draws them.

use send_pacing::{Days, Hours};

use super::ledger::Stopped;
use super::line;
use super::settings::{Ask, EVERY_DAY, Fault, Limit, Settings, Zone};
use crate::plugins::outbox::Caps;
use crate::plugins::types::{Arg, Label, MomentStyle};

/// How many people the page works its example out for.
const EXAMPLE: usize = 50;

/// All the page shows. Nothing here says that a value is without risk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    /// WhatsApp's refusal, while it holds the sends; the page offers to start
    /// them again.
    pub stopped: Vec<Label>,
    /// What pacing does not do.
    pub about: Label,
    pub rows: Vec<Row>,
    pub hours: Vec<HoursRow>,
    /// Beside the switch of the breaks.
    pub breaks: Option<Label>,
    /// The values kept from the HTTP API that are riskier than recommended.
    pub finer: Vec<Label>,
    /// How long a batch takes. None while nothing would go.
    pub example: Option<Label>,
    /// Why it cannot be saved.
    pub faults: Vec<Label>,
    /// What Save asks first.
    pub confirmation: Option<Confirmation>,
    /// Whether Save does something.
    pub can_save: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub limit: Limit,
    pub name: Label,
    pub value: Label,
    pub zone: Zone,
    pub note: Option<Label>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoursRow {
    pub days: Days,
    pub name: Label,
    pub value: Label,
    pub note: Option<Label>,
}

/// One question for everything that needs it. [`super::save`] takes `asks` once
/// the user said yes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirmation {
    pub title: Label,
    pub lines: Vec<Label>,
    pub accept: Label,
    pub asks: Vec<Ask>,
}

fn text(source: &str) -> Label {
    Label::Text(source.to_owned())
}

fn moment(at: i64) -> Arg {
    Arg::Moment {
        at,
        style: MomentStyle::Moment,
    }
}

impl Limit {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Minute => "Messages a minute",
            Self::Hour => "Messages an hour",
            Self::Day => "Messages a day",
            Self::Interval => "Time between two messages",
            Self::BatchShare => "Share of these limits that a batch may use",
            Self::NewPeople => "People a day who never had a message from you",
        }
    }

    fn value(self, value: u64) -> Label {
        match self {
            Self::Interval => {
                let (whole, rest) = (value / 1000, value % 1000);
                let seconds = if rest == 0 {
                    whole.to_string()
                } else {
                    format!("{whole}.{rest:03}")
                        .trim_end_matches('0')
                        .to_owned()
                };
                Label::with("{seconds} s", [("seconds", seconds.into())])
            }
            Self::BatchShare => Label::verbatim(format!("{}%", (value + 5) / 10)),
            _ => Label::verbatim(value.to_string()),
        }
    }

    fn note(self, value: u64) -> Option<Label> {
        let marks = self.marks();
        let args = |by: u64| {
            [
                ("value", self.value(value).into()),
                ("difference", self.value(by).into()),
                ("recommended", self.value(marks.recommended).into()),
            ]
        };
        match self.zone(value) {
            Zone::Recommended => None,
            Zone::Over => Some(Label::with(
                "{value} was set for the HTTP API and is past the limit of {ceiling}. From here it can only get closer to it.",
                [
                    ("value", self.value(value).into()),
                    ("ceiling", self.value(marks.ceiling).into()),
                ],
            )),
            _ if self == Self::Interval => Some(Label::with(
                "{difference} less than the recommended {recommended}. The less it is, the higher the risk of losing the number.",
                args(marks.recommended.saturating_sub(value)),
            )),
            _ => Some(Label::with(
                "{difference} more than the recommended {recommended}. The more it is, the higher the risk of losing the number.",
                args(value.saturating_sub(marks.recommended)),
            )),
        }
    }
}

fn days_name(days: Days) -> &'static str {
    match days {
        Days::Weekdays => "Monday to Friday",
        Days::Saturday => "Saturday",
        Days::Sunday => "Sunday",
    }
}

fn hours_value(hours: Hours) -> Label {
    match hours {
        Hours::Closed => text("Closed"),
        Hours::AllDay => text("All day"),
        Hours::Between { from, to } => Label::with(
            "{from} to {to}",
            [
                ("from", from.to_string().into()),
                ("to", to.to_string().into()),
            ],
        ),
    }
}

/// A length, rounded up: to five minutes, to half an hour from an hour on, and
/// to days past the first.
fn length(ms: i64) -> Label {
    let minutes = ms.unsigned_abs().div_ceil(60_000);
    let number = |value: u64| Arg::from(value.to_string());
    if minutes <= 55 {
        let minutes = minutes.div_ceil(5).max(1) * 5;
        return Label::with("{minutes} min", [("minutes", number(minutes))]);
    }
    let halves = minutes.div_ceil(30);
    if halves > 48 {
        return Label::with("{days} days", [("days", number(halves.div_ceil(48)))]);
    }
    let key = if halves.is_multiple_of(2) {
        "{hours} h"
    } else {
        "{hours} h 30"
    };
    Label::with(key, [("hours", number(halves / 2))])
}

/// The page over the settings in force, with the user's draft in its fields.
/// `number` is the account's, as the user reads it.
pub fn page(saved: &Settings, draft: &Settings, stopped: Option<&Stopped>, number: &str) -> Page {
    let review = saved.review(draft);
    let next = saved.with(draft);
    let rows = Limit::ALL
        .map(|limit| {
            let value = limit.of(&next);
            Row {
                limit,
                name: text(limit.name()),
                value: limit.value(value),
                zone: limit.zone(value),
                note: limit.note(value),
            }
        })
        .into();
    let risky = next.risky_days();
    let hours = EVERY_DAY
        .map(|days| {
            let hours = next.pace.hours(days);
            let note = if hours == Hours::AllDay {
                Some(text(
                    "No hour is left without sending. That raises the risk of losing the number.",
                ))
            } else {
                risky.contains(&days).then(|| {
                    text(
                        "Less than 6 hours of a night are left without sending. That raises the risk of losing the number.",
                    )
                })
            };
            HoursRow {
                days,
                name: text(days_name(days)),
                value: hours_value(hours),
                note,
            }
        })
        .into();
    let mut finer = Vec::new();
    for value in next.risky_finer() {
        let label = text(value.label);
        if !finer.contains(&label) {
            finer.push(label);
        }
    }
    let example = review
        .faults
        .is_empty()
        .then(|| line::takes(&next, EXAMPLE))
        .flatten()
        .map(|ms| {
            Label::with(
                "{people} people take about {time}.",
                [
                    ("people", EXAMPLE.to_string().into()),
                    ("time", length(ms).into()),
                ],
            )
        });
    Page {
        stopped: stopped.map(refusal).unwrap_or_default(),
        about: text(
            "The recommended values are Parlo's guess: WhatsApp publishes none. Pacing lowers the rate. It does not prevent a ban.",
        ),
        rows,
        hours,
        breaks: (!next.pace.rest).then(|| {
            text("An account that never pauses looks less like a person. That raises the risk of losing the number.")
        }),
        finer,
        example,
        faults: review.faults.iter().map(fault).collect(),
        can_save: review.faults.is_empty() && next != *saved,
        confirmation: (!review.asks.is_empty()).then(|| confirmation(review.asks, number)),
    }
}

fn refusal(stopped: &Stopped) -> Vec<Label> {
    let mut lines = vec![Label::with(
        "WhatsApp refused a message for sending too much, on {when}. Nothing more is sent here until you start it again. What you type yourself still goes.",
        [("when", moment(stopped.at))],
    )];
    lines.extend(stopped.back.limits.iter().map(|(limit, from)| {
        Label::with(
            "{name}: from {value} back to {recommended}",
            [
                ("name", text(limit.name()).into()),
                ("value", limit.value(*from).into()),
                ("recommended", limit.value(limit.marks().recommended).into()),
            ],
        )
    }));
    if stopped.back.api {
        lines.push(text("The pace is on again for the HTTP API's messages"));
    }
    lines.extend(stopped.back.others.iter().map(|name| {
        Label::with(
            "{name}: back to what is recommended",
            [("name", text(name).into())],
        )
    }));
    lines
}

fn fault(fault: &Fault) -> Label {
    let of = |key: &str, limit: Limit, value: u64| {
        Label::with(
            key,
            [
                ("name", text(limit.name()).into()),
                ("value", limit.value(value).into()),
            ],
        )
    };
    match fault {
        // The interval is the one that is too long here, and too short below.
        Fault::TooLittle(limit @ Limit::Interval) => {
            of("{name}: at most {value}", *limit, limit.mildest())
        }
        Fault::TooLittle(limit) => of("{name}: at least {value}", *limit, limit.mildest()),
        Fault::TooMuch(limit @ Limit::Interval, most) => {
            of("{name}: at least {value}", *limit, *most)
        }
        Fault::TooMuch(limit, most) => of("{name}: at most {value}", *limit, *most),
        Fault::Contradiction(less, more) => Label::with(
            "“{name}” is higher than “{other}”",
            [
                ("name", text(less.name()).into()),
                ("other", text(more.name()).into()),
            ],
        ),
        Fault::NoDay => text("Every day is closed, so nothing would ever be sent"),
        Fault::NoHours(days) => Label::with(
            "{days}: write the hours from 00:00 to 23:59",
            [("days", text(days_name(*days)).into())],
        ),
    }
}

fn confirmation(asks: Vec<Ask>, number: &str) -> Confirmation {
    let lines = asks
        .iter()
        .map(|ask| match ask {
            Ask::Limit(limit, value) => Label::with(
                "{name}: {value}, and {recommended} is recommended",
                [
                    ("name", text(limit.name()).into()),
                    ("value", limit.value(*value).into()),
                    ("recommended", limit.value(limit.marks().recommended).into()),
                ],
            ),
            Ask::AllDay(days) => Label::with(
                "{days}: all day, with no hour without sending",
                [("days", text(days_name(*days)).into())],
            ),
            Ask::ShortNight(days) => Label::with(
                "{days}: less than 6 hours without sending in the night after",
                [("days", text(days_name(*days)).into())],
            ),
            Ask::ApiUnpaced => text("The HTTP API sends without the pace"),
        })
        .collect();
    Confirmation {
        title: Label::with(
            "WhatsApp can ban {number} for sending too much. Save this all the same?",
            [("number", Label::verbatim(number).into())],
        ),
        lines,
        accept: text("Save all the same"),
        asks,
    }
}

/// "Control the pace" on the HTTP API's page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiPace {
    pub switch: Label,
    pub about: Label,
    /// The numbers nothing leaves from, and why. Nothing else is said of them.
    pub stops: Vec<Label>,
    /// For as long as it is off: one line for each number it is off for.
    pub warnings: Vec<Label>,
    /// What still holds with it off, right beside the switch, for each account.
    pub ceilings: Vec<Label>,
    /// What turning it off asks first.
    pub confirmation: Confirmation,
}

/// An account the HTTP API sends from.
#[derive(Clone, Copy, Debug)]
pub struct ApiAccount<'a> {
    /// As the user reads it.
    pub number: &'a str,
    pub unpaced: bool,
    /// The account's limits a day, which are not the pace's.
    pub caps: Caps,
    pub stop: Option<Stop>,
}

/// Of a number whose pace and limits cannot be read.
pub const UNREAD: &str =
    "The settings of this number could not be read. Nothing plugins send leaves until they can.";

/// Why nothing plugins send leaves a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// What decides it cannot be read.
    Unread,
    /// The user's "Stop everything plugins send from this number".
    User,
    /// A limit a day that lets nothing through.
    Limit,
    /// WhatsApp refused a message for sending too much.
    Refused,
}

impl Stop {
    /// In the order of what holds a send: the next one is left when one is over.
    pub fn of(caps: Caps, stopped: Option<&Stopped>) -> Option<Self> {
        match stopped {
            _ if caps.paused => Some(Self::User),
            _ if caps.sends == 0 || caps.sends_to_chat == 0 => Some(Self::Limit),
            Some(_) => Some(Self::Refused),
            None => None,
        }
    }
}

impl ApiAccount<'_> {
    fn stopped(&self) -> Option<Label> {
        let number = || Label::verbatim(self.number).into();
        let why = match self.stop? {
            Stop::Unread => {
                return Some(Label::with(
                    "{number}: {what}",
                    [("number", number()), ("what", text(UNREAD).into())],
                ));
            }
            Stop::Limit => {
                "{number}: sending is stopped, because a limit of messages a day is 0. Messages wait in the queue until you raise it."
            }
            Stop::User => {
                "{number}: sending is stopped, because you turned on “Stop everything plugins send from this number”. Messages wait in the queue until you turn it off."
            }
            Stop::Refused => {
                "{number}: sending is stopped, because WhatsApp refused a message for sending too much. Messages wait in the queue until you start sending again."
            }
        };
        Some(Label::with(why, [("number", number())]))
    }

    fn ceiling(&self) -> Label {
        Label::with(
            "{number}: still at most {sends} messages a day from each plugin, {to-chat} to one chat, and {cold} chats a day where nobody wrote in the last 24 hours, all plugins together",
            [
                ("number", Label::verbatim(self.number).into()),
                ("sends", self.caps.sends.to_string().into()),
                ("to-chat", self.caps.sends_to_chat.to_string().into()),
                ("cold", self.caps.cold_chats.to_string().into()),
            ],
        )
    }
}

pub fn api_pace(accounts: &[ApiAccount]) -> ApiPace {
    let sends = || accounts.iter().filter(|account| account.stop.is_none());
    ApiPace {
        switch: text("Control the pace"),
        about: text(
            "Off, the HTTP API's messages wait for none of the pace's intervals, limits, hours and breaks. The limits a day stay, and batches and automatic answers keep their pace.",
        ),
        stops: accounts.iter().filter_map(ApiAccount::stopped).collect(),
        warnings: sends()
            .filter(|account| account.unpaced)
            .map(|account| {
                Label::with(
                    "The pace is off: messages leave {number} one right after the other, up to its limits a day. WhatsApp can ban this number for it.",
                    [("number", Label::verbatim(account.number).into())],
                )
            })
            .collect(),
        confirmation: Confirmation {
            title: text(match sends().next() {
                Some(_) => {
                    "Messages from the HTTP API will leave one right after the other. WhatsApp can ban these numbers for it:"
                }
                None => {
                    "Once you allow sending again, messages from the HTTP API will leave one right after the other. WhatsApp can ban these numbers for it:"
                }
            }),
            lines: accounts
                .iter()
                .map(|account| account.stopped().unwrap_or_else(|| account.ceiling()))
                .collect(),
            accept: text("Turn the pace off"),
            asks: vec![Ask::ApiUnpaced],
        },
        ceilings: sends().map(ApiAccount::ceiling).collect(),
    }
}

/// What the review of a batch says about its pace.
#[derive(Clone, Copy, Debug)]
pub struct BatchReview<'a> {
    /// [`super::forecast`]'s answer for its lines.
    pub leaves: &'a [Option<i64>],
    pub paced: bool,
    /// Its deadline: the user's, or [`super::default_deadline`]. A paced batch
    /// without one has none to go in today.
    pub until: Option<i64>,
    /// The account's, as the user reads it.
    pub number: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notes {
    pub lines: Vec<Label>,
    /// The button that sends.
    pub send: Label,
    /// Whether any line would leave.
    pub can_send: bool,
}

impl BatchReview<'_> {
    pub fn notes(&self) -> Notes {
        let total = self.leaves.len();
        let count = |value: usize| Arg::from(value.to_string());
        let number = || Arg::from(Label::verbatim(self.number));
        if !self.paced {
            return Notes {
                lines: vec![Label::with(
                    "{count} messages will leave one right after the other from {number}. WhatsApp can ban this number for it.",
                    [("count", count(total)), ("number", number())],
                )],
                send: Label::with(
                    "Send {count} without the pace. {number} can be banned",
                    [("count", count(total)), ("number", number())],
                ),
                can_send: total > 0,
            };
        }
        let send = Label::with("Send {count}", [("count", count(total))]);
        let Some(until) = self.until else {
            return Notes {
                lines: vec![text(
                    "Nothing more is sent today: these are not sending hours. Pick a later deadline.",
                )],
                send,
                can_send: false,
            };
        };
        let mut lines = Vec::new();
        if let Some(last) = self.leaves.iter().flatten().max() {
            lines.push(Label::with(
                "The last one should leave on {when}.",
                [("when", moment(*last))],
            ));
        }
        let left = self.leaves.iter().filter(|at| at.is_none()).count();
        if left > 0 {
            lines.push(Label::with(
                "{left} of {count} will not leave before {until}. They wait for you, and are not sent later by themselves.",
                [
                    ("left", count(left)),
                    ("count", count(total)),
                    ("until", moment(until)),
                ],
            ));
        }
        Notes {
            lines,
            send,
            can_send: left < total,
        }
    }
}
