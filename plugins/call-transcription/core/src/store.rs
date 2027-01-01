//! The folder of recorded calls.
//!
//! ```text
//! <chosen folder>/
//!   account-<id>/                       one per linked account
//!     <contact>/                        the chat id, made safe for a file name
//!       <YYYY-MM-DD_HH-MM-SS>_<call id>.ogg    the audio (Ogg Opus)
//!       <YYYY-MM-DD_HH-MM-SS>_<call id>.2.ogg  its second file, when the
//!                                              plugin failed during the call
//!       <YYYY-MM-DD_HH-MM-SS>_<call id>.json   what the call was, and its state
//!       <YYYY-MM-DD_HH-MM-SS>_<call id>.md     the transcript, once there is one
//! ```
//!
//! The same as before this was a plugin, but for the second file, so either
//! reads what the other wrote. The `.json` is the index: a contact's calls are
//! listed from that contact's folder alone, and so outlive the archive. Date
//! and time are the call's start in local time; nothing in a name is message
//! content. Paths are relative to the chosen folder, with `/`.

use std::collections::BTreeMap;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::State;

const VERSION: u32 = 1;

/// What a call's `.json` says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub version: u32,
    pub chat: String,
    pub call_id: String,
    /// When the call began, Unix seconds.
    pub began: i64,
    pub from_me: bool,
    #[serde(default)]
    pub video: bool,
    #[serde(default)]
    pub group: bool,
    /// Seconds recorded; `None` while recording.
    #[serde(default)]
    pub duration: Option<u64>,
    pub state: State,
    #[serde(default)]
    pub error: Option<String>,
    /// The chat's name when the call was filed, for the transcript's title.
    #[serde(default)]
    pub contact: Option<String>,
}

impl Meta {
    pub fn new(chat: &str, call_id: &str, began: i64, from_me: bool) -> Self {
        Self {
            version: VERSION,
            chat: chat.to_owned(),
            call_id: call_id.to_owned(),
            began,
            from_me,
            video: false,
            group: false,
            duration: None,
            state: State::Recording,
            error: None,
            contact: None,
        }
    }

    pub fn read(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }

    pub fn write(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

/// One account's folder, so two linked accounts never mix their calls.
pub fn account_folder(account: &str) -> String {
    let safe: String = account
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    format!("account-{safe}")
}

/// The folder of one contact's (or group's) calls.
pub fn contact_folder(account: &str, chat: &str) -> String {
    format!("{}/{}", account_folder(account), safe_name(chat))
}

/// Where a call's files go: what their paths have in common.
pub fn stem(account: &str, chat: &str, call: &str, began: i64, zone: &TimeZone) -> String {
    // A dot would hide where the ending begins.
    let call = safe_name(call).replace('.', "_");
    let folder = contact_folder(account, chat);
    format!("{folder}/{}_{call}", stamp(began, zone))
}

pub fn meta_path(stem: &str) -> String {
    format!("{stem}.json")
}

pub fn transcript_path(stem: &str) -> String {
    format!("{stem}.md")
}

/// The path of a call's recording, counted from 1.
pub fn audio_path(stem: &str, number: usize) -> String {
    match number {
        0 | 1 => format!("{stem}.ogg"),
        number => format!("{stem}.{number}.ogg"),
    }
}

/// The last part of a path.
pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// A name every platform's file system takes: letters, digits, `@ . - _`;
/// anything else becomes `_`, and no name is only dots.
pub fn safe_name(text: &str) -> String {
    let name: String = text
        .chars()
        .map(|c| match c {
            '@' | '.' | '-' | '_' => c,
            c if c.is_ascii_alphanumeric() => c,
            _ => '_',
        })
        .collect();
    if name.chars().all(|c| c == '.') {
        format!("_{name}")
    } else {
        name
    }
}

/// The time zone of this name; UTC for one that is not known.
pub fn zone(name: &str) -> TimeZone {
    TimeZone::get(name).unwrap_or(TimeZone::UTC)
}

fn local(began: i64, zone: &TimeZone, format: &str) -> Option<String> {
    let at = Timestamp::from_second(began).ok()?;
    Some(
        at.to_zoned_datetime(zone.clone())
            .strftime(format)
            .to_string(),
    )
}

/// The call's start as the file names carry it.
fn stamp(began: i64, zone: &TimeZone) -> String {
    local(began, zone, "%Y-%m-%d_%H-%M-%S").unwrap_or_else(|| began.to_string())
}

/// `12:03`, or `1:02:03` past an hour.
pub fn clock(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// The transcript as Markdown: the contact, the date and the length, then the
/// text.
pub fn transcript(meta: &Meta, text: &str, zone: &TimeZone) -> String {
    let title = meta.contact.as_deref().unwrap_or(&meta.chat);
    let when = local(meta.began, zone, "%Y-%m-%d %H:%M").unwrap_or_default();
    let mut header = format!("# {title}\n\n{when}");
    if let Some(duration) = meta.duration {
        header.push_str(&format!(" · {}", clock(duration)));
    }
    format!("{header}\n\n{}\n", text.trim())
}

/// A call's files, as its folder lists them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Files {
    /// Whether the `.json` is there: without it these are no call's.
    pub meta: bool,
    /// The recordings that are there, in order.
    pub audio: Vec<String>,
    pub transcript: bool,
}

/// The calls among a folder's files, by their stems.
pub fn calls<'a>(paths: impl IntoIterator<Item = &'a str>) -> BTreeMap<String, Files> {
    let mut stems: BTreeMap<String, Files> = BTreeMap::new();
    let mut numbered = Vec::new();
    for path in paths {
        let Some((stem, ending)) = path.rsplit_once('.') else {
            continue;
        };
        match ending {
            "json" => stems.entry(stem.to_owned()).or_default().meta = true,
            "md" => stems.entry(stem.to_owned()).or_default().transcript = true,
            "ogg" => numbered.push(match second(stem) {
                Some((stem, number)) => (stem, number, path),
                None => (stem, 1, path),
            }),
            _ => {}
        }
    }
    // By number: `.10.ogg` comes before `.2.ogg` in the folder.
    numbered.sort_unstable_by_key(|(_, number, _)| *number);
    for (stem, _, path) in numbered {
        let files = stems.entry(stem.to_owned()).or_default();
        files.audio.push(path.to_owned());
    }
    stems.retain(|_, files| files.meta);
    stems
}

/// `<stem>.2` into its two halves.
fn second(stem: &str) -> Option<(&str, usize)> {
    let (stem, number) = stem.rsplit_once('.')?;
    let number = number.parse().ok().filter(|number| *number > 1)?;
    Some((stem, number))
}

/// One recorded call found in a contact's folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub root: String,
    pub stem: String,
    pub meta: Meta,
    pub files: Files,
}

/// Newest first.
pub fn sort(calls: &mut [Listed]) {
    calls.sort_by(|one, other| {
        let key = |call: &Listed| (call.meta.began, call.meta.call_id.clone());
        key(other).cmp(&key(one))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANA: &str = "5511999990000@s.whatsapp.net";

    #[test]
    fn the_layout_is_account_contact_and_time_with_the_call_id() {
        let zone = zone("America/Sao_Paulo");
        let of = |call| stem("1", "123@g.us", call, 1_700_000_000, &zone);
        let stem = of("AB/C:D");
        assert_eq!(stem, "account-1/123@g.us/2023-11-14_19-13-20_AB_C_D");
        assert_eq!(audio_path(&stem, 1), format!("{stem}.ogg"));
        assert_eq!(audio_path(&stem, 2), format!("{stem}.2.ogg"));
        assert_eq!(file_name(&meta_path("a/b/c")), "c.json");
        assert!(of("A.B").ends_with("_A_B"));
        assert_eq!(safe_name(".."), "_..");
        assert_eq!(safe_name("a\\b"), "a_b");
        // An id never escapes the chosen folder.
        assert_eq!(account_folder("../x"), "account-x");
    }

    #[test]
    fn an_unknown_time_zone_is_utc() {
        let at = stem("1", "a", "B", 1_700_000_000, &zone("Mars/Olympus"));
        assert_eq!(at, "account-1/a/2023-11-14_22-13-20_B");
    }

    #[test]
    fn a_folder_is_read_by_call() {
        let found = calls([
            "f/a.10.ogg",
            "f/a.2.ogg",
            "f/a.json",
            "f/a.md",
            "f/a.ogg",
            "f/a.part-01.ogg",
            "f/b.json",
            "f/c.ogg",
            "f/notes",
        ]);
        let stems: Vec<_> = found.keys().map(String::as_str).collect();
        assert_eq!(stems, ["f/a", "f/b"], "without a .json it is no call");
        let a = &found["f/a"];
        assert_eq!(a.audio, ["f/a.ogg", "f/a.2.ogg", "f/a.10.ogg"]);
        assert!(a.transcript);
        assert_eq!(
            found["f/b"],
            Files {
                meta: true,
                ..Files::default()
            }
        );
    }

    /// Written by Parlo while this was a part of it.
    #[test]
    fn the_details_of_an_older_call_are_read_and_written_back() {
        let old = r#"{
  "version": 1,
  "chat": "5511999990000@s.whatsapp.net",
  "call_id": "9F31",
  "began": 1700000000,
  "from_me": true,
  "video": false,
  "group": false,
  "duration": 65,
  "state": "done",
  "error": null,
  "contact": "Ana"
}"#;
        let meta = Meta::read(old.as_bytes()).unwrap();
        assert_eq!((meta.chat.as_str(), meta.duration), (ANA, Some(65)));
        assert_eq!(meta.write(), old);
        let first = r#"{"version":1,"chat":"a","call_id":"b","began":1,"from_me":false,"state":"recording"}"#;
        assert_eq!(
            Meta::read(first.as_bytes()),
            Some(Meta::new("a", "b", 1, false))
        );
        for state in ["recording", "recorded", "transcribing", "done", "failed"] {
            let state: State = serde_json::from_value(state.into()).unwrap();
            assert_eq!(
                state.is_unfinished(),
                state == State::Recording || state == State::Transcribing
            );
        }
        assert_eq!(Meta::read(b"{}"), None);
    }

    #[test]
    fn the_transcript_is_markdown_with_a_short_header() {
        let mut meta = Meta::new(ANA, "A", 1_700_000_000, false);
        let zone = zone("America/Sao_Paulo");
        let text = transcript(&meta, "x", &zone);
        assert_eq!(text, format!("# {ANA}\n\n2023-11-14 19:13\n\nx\n"));
        meta.contact = Some("Ana".into());
        meta.duration = Some(3_725);
        let text = transcript(&meta, "  Hello there.  ", &zone);
        assert_eq!(
            text,
            "# Ana\n\n2023-11-14 19:13 · 1:02:05\n\nHello there.\n"
        );
        assert_eq!(clock(59), "0:59");
        assert_eq!(clock(603), "10:03");
    }

    #[test]
    fn the_newest_call_comes_first() {
        let call = |call_id: &str, began| Listed {
            root: "r".into(),
            stem: call_id.into(),
            meta: Meta::new(ANA, call_id, began, true),
            files: Files::default(),
        };
        let mut calls = [call("A", 1), call("C", 2), call("B", 2)];
        sort(&mut calls);
        let ids = calls.each_ref().map(|call| call.stem.as_str());
        assert_eq!(ids, ["C", "B", "A"]);
    }
}
