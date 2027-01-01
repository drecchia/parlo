//! Texts the plugin writes itself: the host translates what it draws, but not
//! what goes into the message box.

use std::collections::BTreeMap;

use crate::health::{DAY, MINUTE, Moment};

const PORTUGUESE: &str = include_str!("../../i18n/pt-BR.json");

// They go to a client: for one service or several, whoever writes.
pub const PROBLEM: &str = "Hi! We found a problem with {service}. It started {duration} ago and we are already working on it. I will let you know as soon as everything is back to normal.";
pub const BACK: &str =
    "The problem with {service} is over. It lasted {duration}. Thank you for your patience!";

/// The same when nobody knows how long.
pub const PROBLEM_ALONE: &str = "Hi! We found a problem with {service} and we are already working on it. I will let you know as soon as everything is back to normal.";
pub const BACK_ALONE: &str = "The problem with {service} is over. Thank you for your patience!";
/// In a text of the user's.
pub const UNKNOWN: &str = "an unknown time";

/// `A`, `A and B`, `A, B and C`.
pub fn joined(names: &[&str], locale: &str) -> String {
    match names {
        [] => String::new(),
        [name] => (*name).to_owned(),
        [first @ .., last] => {
            let and = translated("and", locale);
            format!("{} {and} {last}", first.join(", "))
        }
    }
}

/// How long something lasted, as far as checks can tell: never more than they
/// know, since a client reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Length {
    least: i64,
    most: Option<i64>,
}

impl Length {
    /// From a beginning to now. None: the clock was changed since.
    pub fn until(now: i64, began: Option<Moment>) -> Self {
        let Some(began) = began else {
            return Self::default();
        };
        let least = now - began.at;
        let most = began.is_seen().then_some(least);
        Self { least, most }
    }

    /// Of a problem that is over.
    pub fn between(began: Option<Moment>, over: Moment) -> Self {
        let Some(began) = began else {
            return Self::default();
        };
        let lasted = over.at - began.at;
        match (began.is_seen(), over.is_seen()) {
            (true, true) => Self {
                least: lasted,
                most: Some(lasted),
            },
            // To the last check that still found it.
            (false, true) => Self {
                least: over.after.map_or(0, |after| after - began.at),
                most: None,
            },
            (true, false) => Self {
                least: 0,
                most: began.after.map(|after| over.at - after),
            },
            (false, false) => Self::default(),
        }
    }

    /// The longer of two: what is not known of one is not known of both.
    pub fn longer(self, other: Self) -> Self {
        Self {
            least: self.least.max(other.least),
            most: self.most.zip(other.most).map(|(one, two)| one.max(two)),
        }
    }

    /// None when there is nothing true to say.
    pub fn said(self, locale: &str) -> Option<String> {
        let (limit, lasted) = match self.most {
            Some(most) if most == self.least => return Some(duration(most)),
            Some(most) => ("at most {duration}", duration(rounded_up(most))),
            None if self.least >= MINUTE => ("at least {duration}", duration(self.least)),
            None => return None,
        };
        Some(filled(&translated(limit, locale), "", &lasted))
    }
}

/// To the next whole unit that [`duration`] says: a limit must not fall short.
fn rounded_up(ms: i64) -> i64 {
    let unit = if ms > DAY - MINUTE {
        60 * MINUTE
    } else {
        MINUTE
    };
    (ms + unit - 1) / unit * unit
}

/// The text in the language of Parlo's window, where the plugin has it.
pub fn translated(source: &str, locale: &str) -> String {
    let words = locale.split(['-', '_']).next() == Some("pt");
    let catalog: BTreeMap<String, String> = match words {
        true => serde_json::from_str(PORTUGUESE).unwrap_or_default(),
        false => BTreeMap::new(),
    };
    let found = catalog.get(source).map(String::as_str);
    found.unwrap_or(source).to_owned()
}

/// Puts the names and the time in. A name that looks like a part of the
/// template is left as it is.
pub fn filled(template: &str, service: &str, duration: &str) -> String {
    let mut out = String::with_capacity(template.len() + service.len());
    let mut rest = template;
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let parts = [("{service}", service), ("{duration}", duration)];
        match parts.iter().find(|(part, _)| rest.starts_with(part)) {
            Some((part, value)) => {
                out.push_str(value);
                rest = &rest[part.len()..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// `12 min`, `2 h 5 min`, `3 d 4 h`: the units read the same in every language
/// the plugin has. Never less than a minute, which is as exact as checks are.
pub fn duration(ms: i64) -> String {
    let minutes = (ms / 60_000).max(1);
    let (days, hours, minutes) = (minutes / 1_440, minutes / 60 % 24, minutes % 60);
    let parts = match (days, hours) {
        (0, 0) => [(minutes, "min"), (0, "")],
        (0, _) => [(hours, "h"), (minutes, "min")],
        _ => [(days, "d"), (hours, "h")],
    };
    let parts = parts.iter().filter(|(count, _)| *count > 0);
    let parts: Vec<_> = parts
        .map(|(count, unit)| format!("{count} {unit}"))
        .collect();
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_duration_has_its_two_largest_units() {
        let minutes = |minutes: i64| duration(minutes * 60_000);
        let said = [0, 1, 59, 60, 125, 1_440, 1_440 * 3 + 245].map(minutes);
        let wanted = [
            "1 min",
            "1 min",
            "59 min",
            "1 h",
            "2 h 5 min",
            "1 d",
            "3 d 4 h",
        ];
        assert_eq!(said, wanted);
    }

    #[test]
    fn a_template_is_filled_once() {
        assert_eq!(
            filled("{service} {x} {duration} {", "{duration}", "5 min"),
            "{duration} {x} 5 min {"
        );
    }

    #[test]
    fn names_are_joined_as_they_are_said() {
        assert_eq!(joined(&["A"], "en"), "A");
        assert_eq!(joined(&["A", "B"], "en"), "A and B");
        assert_eq!(joined(&["A", "B", "C"], "pt-BR"), "A, B e C");
    }

    #[test]
    fn what_was_not_seen_is_a_limit() {
        let hour = 60 * MINUTE;
        let seen = |at| Moment {
            at,
            after: Some(at - 2 * MINUTE),
        };
        let found = |at| Moment {
            at,
            after: Some(at - hour),
        };
        let between = |began, over| Length::between(Some(began), over);
        let said = |length: Length| length.said("en").unwrap_or_default();
        assert_eq!(said(between(seen(0), seen(hour))), "1 h");
        // The last check that found the problem, and the last before it.
        assert_eq!(said(between(found(0), seen(hour))), "at least 58 min");
        assert_eq!(said(between(seen(0), found(hour))), "at most 1 h 2 min");
        assert_eq!(said(between(found(0), found(hour))), "");
        assert_eq!(said(Length::between(None, seen(hour))), "");
        assert_eq!(said(Length::until(hour, Some(seen(0)))), "1 h");
        assert_eq!(said(Length::until(hour, Some(found(0)))), "at least 1 h");
        assert_eq!(said(Length::until(MINUTE / 2, Some(found(0)))), "");
        // A limit from above is not rounded down.
        let long = between(seen(0), found(30 * hour + MINUTE));
        assert_eq!(said(long), "at most 1 d 7 h");
    }

    #[test]
    fn of_several_lengths_only_what_holds_for_all_is_said() {
        let length = |least, most: Option<i64>| Length {
            least: least * MINUTE,
            most: most.map(|most| most * MINUTE),
        };
        let exact = length(10, Some(10));
        let said = |other| exact.longer(other).said("en").unwrap();
        assert_eq!(said(length(5, Some(5))), "10 min");
        assert_eq!(said(length(5, None)), "at least 10 min");
        assert_eq!(said(length(0, None)), "at least 10 min");
        assert_eq!(said(length(0, Some(20))), "at most 20 min");
    }

    #[test]
    fn the_message_is_in_the_language_of_the_window() {
        for source in [PROBLEM, BACK, PROBLEM_ALONE, BACK_ALONE] {
            let text = translated(source, "pt-BR");
            assert_ne!(text, source);
            assert!(text.contains("{service}"));
            assert_eq!(text.contains("{duration}"), source.contains("{duration}"));
            assert_eq!(translated(source, "de"), source);
        }
    }
}
