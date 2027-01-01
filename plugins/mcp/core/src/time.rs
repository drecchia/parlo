//! Moments, as an agent writes them and as it is told them.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::Deserialize;

use crate::tools::ToolError;

/// A moment as a Unix timestamp in seconds, an ISO 8601 instant, or a calendar
/// date (`2026-10-07`) in the computer's time zone.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub(crate) enum TimeBound {
    Unix(i64),
    Text(String),
}

impl TimeBound {
    /// In Unix seconds. A bare date means the start of that day, or, as the
    /// end of a range, the start of the next one, so that `2026-10-07`
    /// includes the 7th.
    pub fn seconds(&self, ends: bool, zone: &TimeZone) -> Result<i64, ToolError> {
        let text = match self {
            Self::Unix(seconds) => return Ok(*seconds),
            Self::Text(text) => text.trim(),
        };
        if let Ok(seconds) = text.parse() {
            return Ok(seconds);
        }
        if let Ok(instant) = text.parse::<Timestamp>() {
            return Ok(instant.as_second());
        }
        let date = text.parse::<Date>().ok();
        let day = if ends {
            date.and_then(|date| date.tomorrow().ok())
        } else {
            date
        };
        day.and_then(|day| day.to_zoned_datetime(zone.clone()).ok())
            .map(|start| start.timestamp().as_second())
            .ok_or_else(|| {
                ToolError::invalid(format!(
                    "Cannot read the time {text:?}. Use a Unix timestamp in seconds, an ISO 8601 \
                     instant such as 2026-10-07T12:00:00Z, or a date such as 2026-10-07."
                ))
            })
    }
}

/// The zone of this name, else UTC.
pub(crate) fn zone(name: &str) -> TimeZone {
    TimeZone::get(name).unwrap_or(TimeZone::UTC)
}

/// A Unix timestamp as an instant in UTC.
pub(crate) fn iso(seconds: i64) -> String {
    Timestamp::from_second(seconds).map_or_else(|_| String::new(), |at| at.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(text: &str, ends: bool, name: &str) -> i64 {
        let bound = TimeBound::Text(text.to_owned());
        bound.seconds(ends, &zone(name)).unwrap()
    }

    #[test]
    fn a_date_is_a_day_of_the_computers_time_zone() {
        let start = seconds("2026-10-07", false, "America/Sao_Paulo");
        assert_eq!(iso(start), "2026-10-07T03:00:00Z");
        let end = seconds("2026-10-07", true, "America/Sao_Paulo");
        assert_eq!(end - start, 24 * 3600);
        assert_eq!(
            seconds("2026-10-07", false, "Nowhere/Else"),
            start - 3 * 3600
        );
        // The day the clocks go back has an hour more.
        let day = |ends| seconds("2026-10-25", ends, "Europe/Lisbon");
        assert_eq!(day(true) - day(false), 25 * 3600);
    }
}
