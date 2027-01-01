//! A service the user listed: what to ask, and what its answer means.

use std::collections::BTreeMap;

use parlo_plugin_types::{Address, Error, Fetch, Fetched, Secret, SecretState, code};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The setting that lists them.
pub const SERVICES: &str = "services";

/// Bytes read of an answer.
pub const MOST_BYTES: u64 = 256 * 1024;
const LEAST_TIMEOUT_MS: u64 = 10_000;
/// Waited beyond what counts as slow, so that slow and silent differ.
const BEYOND_SLOW_MS: u64 = 5_000;

/// An item of the list. The address is not in it: the host alone reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct Service {
    pub id: String,
    pub name: String,
    pub url: Option<Secret>,
    pub check: Check,
    pub status: String,
    pub text: String,
    pub field: String,
    pub value: String,
    /// In milliseconds.
    #[serde(default = "three_seconds")]
    pub slow_after: u64,
}

fn three_seconds() -> u64 {
    3_000
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Check {
    #[default]
    Status,
    Text,
    Json,
    Statuspage,
    UptimeKuma,
}

/// Why a service is not well, or why nothing is known. It holds nothing of the
/// answer's own words: those are a stranger's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Why {
    Status(u16),
    NoText,
    NotJson,
    NoField,
    OtherValue,
    /// It took this many milliseconds.
    Slow(u64),
    /// What a status page or a monitor said.
    Partial,
    Maintenance,
    SaidDown,
    Unreachable,
    TimedOut,
    Broken,
    /// Parlo itself has no connection.
    Offline,
    /// Nothing answers at all.
    Network,
    NoAddress,
    Refused,
    Unreadable,
    /// The settings do not say what is healthy.
    Unfinished,
    TooLarge,
    TooOften,
    /// The last check is long ago.
    Old,
    Other,
}

/// What one check saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    Well,
    Slow(Why),
    Down(Why),
    /// No answer came. Whether that is the service or this computer's network
    /// takes more than this check to tell.
    Silent(Why),
    /// It says nothing about the service.
    Unknown(Why),
}

impl Service {
    /// Whether `other` is checked the same way. The name makes no difference,
    /// and neither does whether the address could be read: a keyring that fails
    /// once does not make it another service.
    pub fn is_checked_as(&self, other: &Self) -> bool {
        let Self {
            id,
            name: _,
            url: _,
            check,
            status,
            text,
            field,
            value,
            slow_after,
        } = self;
        *id == other.id
            && *check == other.check
            && *status == other.status
            && *text == other.text
            && *field == other.field
            && *value == other.value
            && *slow_after == other.slow_after
    }

    /// What a client reads, if it has a name.
    pub fn told_as(&self) -> Option<&str> {
        Some(self.name.trim()).filter(|name| !name.is_empty())
    }

    /// Why it cannot be asked yet.
    pub fn unfinished(&self) -> Option<Why> {
        match self.url.map(|url| url.secret) {
            Some(SecretState::Set) => {}
            Some(SecretState::Unreadable) => return Some(Why::Unreadable),
            Some(SecretState::NotSet) | None => return Some(Why::NoAddress),
        }
        let empty = match self.check {
            Check::Text => self.text.trim().is_empty(),
            Check::Json => self.field.trim().is_empty(),
            Check::Status | Check::Statuspage | Check::UptimeKuma => false,
        };
        (empty || codes(&self.status).is_none()).then_some(Why::Unfinished)
    }

    /// The only request the plugin makes: it names the item, never an address.
    pub fn request(&self) -> Fetch {
        Fetch {
            url: Address {
                setting: SERVICES.to_owned(),
                item: Some(self.id.clone()),
                field: Some("url".to_owned()),
            },
            method: "GET".to_owned(),
            // What a cache on the way remembers says nothing about now.
            headers: BTreeMap::from([("cache-control".to_owned(), "no-cache".to_owned())]),
            body: None,
            timeout_ms: Some(LEAST_TIMEOUT_MS.max(self.slow_after + BEYOND_SLOW_MS)),
            // For the status code alone, a page is neither waited for nor paid
            // for.
            max_bytes: Some(match self.check {
                Check::Status => 0,
                _ => MOST_BYTES,
            }),
            cause: None,
        }
    }

    pub fn judge(&self, result: &Result<Fetched, Error>, took_ms: u64) -> Seen {
        let answer = match result {
            Ok(answer) => answer,
            Err(error) => return failure(error),
        };
        let Some(codes) = codes(&self.status) else {
            return Seen::Unknown(Why::Unfinished);
        };
        if !codes
            .iter()
            .any(|(from, to)| (*from..=*to).contains(&answer.status))
        {
            return match answer.status {
                429 => Seen::Unknown(Why::TooOften),
                status => Seen::Down(Why::Status(status)),
            };
        }
        let seen = self.read(&answer.body);
        if seen == Seen::Well && took_ms > self.slow_after {
            return Seen::Slow(Why::Slow(took_ms));
        }
        seen
    }

    fn read(&self, body: &str) -> Seen {
        let cut = body.len() as u64 >= MOST_BYTES;
        let or_cut = |seen| match cut {
            true => Seen::Unknown(Why::TooLarge),
            false => seen,
        };
        if self.check == Check::Status {
            return Seen::Well;
        }
        if self.check == Check::Text {
            return match body.contains(self.text.trim()) {
                true => Seen::Well,
                false => or_cut(Seen::Down(Why::NoText)),
            };
        }
        let Ok(json) = serde_json::from_str::<Value>(body) else {
            return or_cut(Seen::Down(Why::NotJson));
        };
        match self.check {
            Check::Statuspage => statuspage(&json),
            Check::UptimeKuma => uptime_kuma(&json),
            _ => match at(&json, &self.field) {
                None | Some(Value::Null) => Seen::Down(Why::NoField),
                Some(found) if is_value(found, &self.value) => Seen::Well,
                Some(_) => Seen::Down(Why::OtherValue),
            },
        }
    }
}

fn failure(error: &Error) -> Seen {
    match error.code.as_str() {
        code::UNREACHABLE => Seen::Silent(Why::Unreachable),
        code::TIMED_OUT => Seen::Silent(Why::TimedOut),
        code::FAILED => Seen::Silent(Why::Broken),
        code::NO_KEY => Seen::Unknown(Why::NoAddress),
        code::REFUSED => Seen::Unknown(Why::Refused),
        code::KEYRING_UNAVAILABLE => Seen::Unknown(Why::Unreadable),
        _ => Seen::Unknown(Why::Other),
    }
}

/// `200`, `200, 204`, `200-299` and `2xx`, as ranges. None when one of them is
/// no status code.
fn codes(text: &str) -> Option<Vec<(u16, u16)>> {
    let code = |text: &str| {
        let code = text.trim().parse().ok()?;
        (100..=599).contains(&code).then_some(code)
    };
    text.split(',')
        .map(|part| {
            let part = part.trim().to_ascii_lowercase();
            if let Some(hundreds) = part.strip_suffix("xx") {
                let from = code(&format!("{hundreds}00"))?;
                return Some((from, from + 99));
            }
            match part.split_once('-') {
                Some((from, to)) => Some((code(from)?, code(to)?)),
                None => code(&part).map(|code| (code, code)),
            }
        })
        .collect()
}

/// The field a path such as `data.items.0.state` leads to.
fn at<'a>(json: &'a Value, path: &str) -> Option<&'a Value> {
    path.trim()
        .split('.')
        .try_fold(json, |value, name| match value {
            Value::Object(fields) => fields.get(name),
            Value::Array(items) => items.get(name.parse::<usize>().ok()?),
            _ => None,
        })
}

fn is_value(found: &Value, wanted: &str) -> bool {
    let wanted = wanted.trim();
    let is = |text: &str| text.trim().eq_ignore_ascii_case(wanted);
    wanted.is_empty()
        || match found {
            Value::String(text) => is(text),
            Value::Bool(_) | Value::Number(_) => is(&found.to_string()),
            _ => false,
        }
}

/// `{ "status": { "indicator": "none" } }`
fn statuspage(json: &Value) -> Seen {
    match at(json, "status.indicator").and_then(Value::as_str) {
        Some("none") => Seen::Well,
        Some("minor") => Seen::Slow(Why::Partial),
        Some("maintenance") => Seen::Slow(Why::Maintenance),
        Some("major" | "critical") => Seen::Down(Why::SaidDown),
        Some(_) => Seen::Unknown(Why::Other),
        None => Seen::Down(Why::NoField),
    }
}

/// `{ "heartbeatList": { "1": [{ "status": 1 }] } }`, the newest beat last:
/// 0 is down, 1 up, 2 being tried again and 3 in maintenance. The worst of the
/// page's monitors counts.
fn uptime_kuma(json: &Value) -> Seen {
    let Some(monitors) = json.get("heartbeatList").and_then(Value::as_object) else {
        return Seen::Down(Why::NoField);
    };
    let now: Vec<_> = monitors
        .values()
        .filter_map(|beats| beats.as_array()?.last()?.get("status")?.as_u64())
        .collect();
    if now.is_empty() {
        Seen::Unknown(Why::Other)
    } else if now.contains(&0) {
        Seen::Down(Why::SaidDown)
    } else if now.contains(&2) {
        Seen::Slow(Why::Partial)
    } else if now.contains(&3) {
        Seen::Slow(Why::Maintenance)
    } else {
        Seen::Well
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn service(check: Check) -> Service {
        Service {
            id: "api".into(),
            name: "API".into(),
            url: Some(Secret {
                secret: SecretState::Set,
            }),
            check,
            status: "200".into(),
            slow_after: 3_000,
            ..Service::default()
        }
    }

    fn said(status: u16, body: impl ToString) -> Result<Fetched, Error> {
        Ok(Fetched {
            status,
            content_type: None,
            body: body.to_string(),
        })
    }

    #[test]
    fn a_status_code_can_be_one_several_or_a_range() {
        let takes = |text: &str, status| {
            let service = Service {
                status: text.into(),
                ..service(Check::Status)
            };
            service.judge(&said(status, ""), 1) == Seen::Well
        };
        for (text, status, well) in [
            ("200", 200, true),
            ("200", 204, false),
            (" 200 , 204 ", 204, true),
            ("2xx", 299, true),
            ("2XX", 300, false),
            ("200-204", 203, true),
            ("401", 401, true),
        ] {
            assert_eq!(takes(text, status), well, "{text} {status}");
        }
        for bad in ["", "ok", "20", "200,", "9xx", "200-"] {
            let service = Service {
                status: bad.into(),
                ..service(Check::Status)
            };
            assert_eq!(service.unfinished(), Some(Why::Unfinished), "{bad}");
        }
    }

    #[test]
    fn slow_is_not_down_and_a_bad_answer_is_not_slow() {
        let api = service(Check::Status);
        assert_eq!(api.judge(&said(200, ""), 3_000), Seen::Well);
        let slow = Seen::Slow(Why::Slow(3_001));
        assert_eq!(api.judge(&said(200, ""), 3_001), slow);
        let down = Seen::Down(Why::Status(500));
        assert_eq!(api.judge(&said(500, ""), 9_000), down);
        // There is time to see that it is slow.
        let patient = Service {
            slow_after: 30_000,
            ..api
        };
        assert_eq!(patient.request().timeout_ms, Some(35_000));
        assert_eq!(patient.request().max_bytes, Some(0), "nobody reads it");
        assert_eq!(service(Check::Text).request().max_bytes, Some(MOST_BYTES));
    }

    #[test]
    fn a_text_has_to_be_in_the_answer() {
        let page = Service {
            text: "All good".into(),
            ..service(Check::Text)
        };
        assert_eq!(page.judge(&said(200, "<p>All good</p>"), 1), Seen::Well);
        let missing = Seen::Down(Why::NoText);
        assert_eq!(page.judge(&said(200, "Sorry"), 1), missing);
        // It may stand in the part that was not read.
        let long = "x".repeat(MOST_BYTES as usize);
        assert_eq!(
            page.judge(&said(200, long), 1),
            Seen::Unknown(Why::TooLarge)
        );
        assert_eq!(
            service(Check::Text).unfinished(),
            Some(Why::Unfinished),
            "every answer has an empty text"
        );
    }

    #[test]
    fn a_json_field_has_to_have_the_value() {
        let health = |field: &str, value: &str| Service {
            field: field.into(),
            value: value.into(),
            ..service(Check::Json)
        };
        let body = json!({ "ok": true, "gone": null, "parts": [{ "state": "UP", "load": 3 }] });
        for (field, value, seen) in [
            ("parts.0.state", "up", Seen::Well),
            ("parts.0.load", "3", Seen::Well),
            ("ok", "true", Seen::Well),
            ("ok", "", Seen::Well),
            ("ok", "yes", Seen::Down(Why::OtherValue)),
            ("parts", "up", Seen::Down(Why::OtherValue)),
            ("parts.1.state", "up", Seen::Down(Why::NoField)),
            ("gone", "", Seen::Down(Why::NoField)),
            ("ok.more", "", Seen::Down(Why::NoField)),
        ] {
            let judged = health(field, value).judge(&said(200, &body), 1);
            assert_eq!(judged, seen, "{field} {value}");
        }
        let page = said(200, "<html>");
        assert_eq!(health("ok", "").judge(&page, 1), Seen::Down(Why::NotJson));
    }

    #[test]
    fn a_monitor_says_it_in_its_own_words() {
        let page = service(Check::Statuspage);
        for (indicator, seen) in [
            ("none", Seen::Well),
            ("minor", Seen::Slow(Why::Partial)),
            ("critical", Seen::Down(Why::SaidDown)),
            ("purple", Seen::Unknown(Why::Other)),
        ] {
            let body = json!({ "status": { "indicator": indicator } });
            assert_eq!(page.judge(&said(200, body), 1), seen, "{indicator}");
        }
        let kuma = service(Check::UptimeKuma);
        for (beats, seen) in [
            (
                json!({ "1": [{ "status": 0 }, { "status": 1 }] }),
                Seen::Well,
            ),
            (
                json!({ "1": [{ "status": 1 }], "2": [{ "status": 1 }, { "status": 0 }] }),
                Seen::Down(Why::SaidDown),
            ),
            (json!({ "1": [{ "status": 2 }] }), Seen::Slow(Why::Partial)),
            (json!({ "1": [] }), Seen::Unknown(Why::Other)),
        ] {
            let body = json!({ "heartbeatList": beats });
            assert_eq!(kuma.judge(&said(200, &body), 1), seen, "{body}");
        }
    }

    #[test]
    fn what_is_wrong_here_is_not_the_service() {
        let api = service(Check::Status);
        let failed = |code| api.judge(&Err(Error::new(code, "")), 1);
        assert_eq!(failed(code::UNREACHABLE), Seen::Silent(Why::Unreachable));
        assert_eq!(failed(code::TIMED_OUT), Seen::Silent(Why::TimedOut));
        assert_eq!(failed(code::REFUSED), Seen::Unknown(Why::Refused));
        assert_eq!(failed(code::CANCELLED), Seen::Unknown(Why::Other));
        let often = Seen::Unknown(Why::TooOften);
        assert_eq!(api.judge(&said(429, ""), 1), often);
    }
}
