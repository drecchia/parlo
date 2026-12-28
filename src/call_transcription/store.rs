//! The folder of recorded calls.
//!
//! ```text
//! <chosen folder>/
//!   account-<id>/                       one per linked account
//!     <contact>/                        the chat id, made safe for a file name
//!       <YYYY-MM-DD_HH-MM-SS>_<call id>.ogg   the audio (Ogg Opus)
//!       <YYYY-MM-DD_HH-MM-SS>_<call id>.json  what the call was, and its state
//!       <YYYY-MM-DD_HH-MM-SS>_<call id>.md    the transcript, once there is one
//! ```
//!
//! The `.json` beside each recording is the index: listing a contact's calls
//! reads that contact's folder and nothing else, so the list survives a
//! restart, a reinstall, or the archive being lost. A recording whose `.json`
//! still says `recording` or `transcribing` was cut off by a crash or a quit
//! and is picked up at the next start. Date and time are the call's start in
//! local time; nothing in a name is message content.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::State;

const VERSION: u32 = 1;

/// What a call's `.json` says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
}

/// A call's three files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallFiles {
    pub audio: PathBuf,
    pub meta: PathBuf,
    pub transcript: PathBuf,
}

impl CallFiles {
    pub fn new(account_folder: &Path, chat: &str, call_id: &str, began: i64) -> Self {
        let stem = format!("{}_{}", stamp(began), safe_name(call_id));
        Self::at(&contact_folder(account_folder, chat).join(stem))
    }

    /// The files sharing `base`'s stem.
    pub fn at(base: &Path) -> Self {
        Self {
            audio: base.with_extension("ogg"),
            meta: base.with_extension("json"),
            transcript: base.with_extension("md"),
        }
    }
}

/// The folder of one contact's (or group's) calls.
pub fn contact_folder(account_folder: &Path, chat: &str) -> PathBuf {
    account_folder.join(safe_name(chat))
}

/// A name every platform's file system takes: letters, digits, `@ . - _`;
/// anything else becomes `_`, and no name is only dots.
pub fn safe_name(text: &str) -> String {
    let name: String = text
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if name.chars().all(|c| c == '.') {
        format!("_{name}")
    } else {
        name
    }
}

/// The call's start as the file names carry it, in local time.
fn stamp(began: i64) -> String {
    jiff::Timestamp::from_second(began)
        .map(|at| {
            at.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d_%H-%M-%S")
                .to_string()
        })
        .unwrap_or_else(|_| began.to_string())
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

/// Writes the `.json`, through a temporary file so a crash never leaves half
/// of one.
pub fn write_meta(path: &Path, meta: &Meta) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create the recordings folder: {error}"))?;
    }
    let text = serde_json::to_vec_pretty(meta).map_err(|error| error.to_string())?;
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, text)
        .and_then(|()| std::fs::rename(&temporary, path))
        .map_err(|error| format!("Could not save the call's details: {error}"))
}

pub fn read_meta(path: &Path) -> Result<Meta, String> {
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    serde_json::from_slice(&bytes).map_err(|error| error.to_string())
}

/// Writes the transcript as Markdown: the contact, the date and the length,
/// then the text.
pub fn write_transcript(path: &Path, meta: &Meta, text: &str) -> Result<(), String> {
    let title = meta.contact.as_deref().unwrap_or(&meta.chat);
    let when = jiff::Timestamp::from_second(meta.began)
        .map(|at| {
            at.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default();
    let mut header = format!("# {title}\n\n{when}");
    if let Some(duration) = meta.duration {
        header.push_str(&format!(" · {}", clock(duration)));
    }
    let body = format!("{header}\n\n{}\n", text.trim());
    let temporary = path.with_extension("md.tmp");
    std::fs::write(&temporary, body)
        .and_then(|()| std::fs::rename(&temporary, path))
        .map_err(|error| format!("Could not save the transcript: {error}"))
}

/// One recorded call found in a contact's folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub meta: Meta,
    pub files: CallFiles,
    /// Whether the audio is still there.
    pub has_audio: bool,
    /// Whether the transcript is there.
    pub has_transcript: bool,
}

/// Every recorded call with `chat` in this account's folder, newest first.
pub fn list(account_folder: &Path, chat: &str) -> Vec<Listed> {
    let mut found = list_folder(&contact_folder(account_folder, chat));
    found.retain(|listed| listed.meta.chat == chat);
    found
}

fn list_folder(folder: &Path) -> Vec<Listed> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut found: Vec<Listed> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .filter_map(|path| {
            let meta = read_meta(&path).ok()?;
            let files = CallFiles::at(&path);
            Some(Listed {
                has_audio: files.audio.is_file(),
                has_transcript: files.transcript.is_file(),
                meta,
                files,
            })
        })
        .collect();
    found.sort_by(|one, other| {
        other
            .meta
            .began
            .cmp(&one.meta.began)
            .then_with(|| other.meta.call_id.cmp(&one.meta.call_id))
    });
    found
}

/// The calls of every contact in this account's folder whose work was cut
/// off: still `recording` (the app stopped during the call) or
/// `transcribing` (it stopped before the provider answered).
pub fn unfinished(account_folder: &Path) -> Vec<Listed> {
    let Ok(contacts) = std::fs::read_dir(account_folder) else {
        return Vec::new();
    };
    contacts
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .flat_map(|path| list_folder(&path))
        .filter(|listed| matches!(listed.meta.state, State::Recording | State::Transcribing))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(account: &Path, chat: &str, call_id: &str, began: i64, state: State) -> CallFiles {
        let files = CallFiles::new(account, chat, call_id, began);
        let mut meta = Meta::new(chat, call_id, began, true);
        meta.state = state;
        meta.duration = Some(65);
        write_meta(&files.meta, &meta).unwrap();
        std::fs::write(&files.audio, b"OggS").unwrap();
        files
    }

    #[test]
    fn a_contacts_calls_are_listed_newest_first_from_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let account = dir.path().join("account-1");
        let ana = "5511999990000@s.whatsapp.net";
        file(&account, ana, "AAA", 1_700_000_000, State::Done);
        let newer = file(&account, ana, "BBB", 1_700_100_000, State::Failed);
        file(
            &account,
            "5511888880000@s.whatsapp.net",
            "CCC",
            1_700_200_000,
            State::Done,
        );
        std::fs::write(&newer.transcript, "# Ana").unwrap();
        // A stray file in the folder is not a call.
        std::fs::write(contact_folder(&account, ana).join("notes.json"), "{}").unwrap();

        let listed = list(&account, ana);
        assert_eq!(
            listed
                .iter()
                .map(|listed| listed.meta.call_id.as_str())
                .collect::<Vec<_>>(),
            ["BBB", "AAA"]
        );
        assert!(listed[0].has_transcript);
        assert!(!listed[1].has_transcript);
        assert!(listed.iter().all(|listed| listed.has_audio));
        assert!(list(&account, "nobody@s.whatsapp.net").is_empty());
    }

    #[test]
    fn the_layout_is_account_contact_and_time_with_the_call_id() {
        let files = CallFiles::new(Path::new("/calls/account-1"), "123@g.us", "AB/C:D", 0);
        let parent = files.audio.parent().unwrap();
        assert_eq!(parent, Path::new("/calls/account-1/123@g.us"));
        let name = files
            .audio
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(name.ends_with("_AB_C_D.ogg"), "{name}");
        assert_eq!(files.meta, files.audio.with_extension("json"));
        assert_eq!(files.transcript, files.audio.with_extension("md"));
        assert_eq!(safe_name(".."), "_..");
        assert_eq!(safe_name("a\\b"), "a_b");
    }

    #[test]
    fn cut_off_calls_are_found_in_every_contact() {
        let dir = tempfile::tempdir().unwrap();
        let account = dir.path();
        file(account, "1@s.whatsapp.net", "A", 1, State::Recording);
        file(account, "2@s.whatsapp.net", "B", 2, State::Transcribing);
        file(account, "3@s.whatsapp.net", "C", 3, State::Done);
        let mut ids: Vec<String> = unfinished(account)
            .into_iter()
            .map(|listed| listed.meta.call_id)
            .collect();
        ids.sort();
        assert_eq!(ids, ["A", "B"]);
    }

    #[test]
    fn the_transcript_is_markdown_with_a_short_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("call.md");
        let mut meta = Meta::new("1@s.whatsapp.net", "A", 1_700_000_000, false);
        meta.contact = Some("Ana".into());
        meta.duration = Some(3_725);
        write_transcript(&path, &meta, "  Hello there.  ").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# Ana\n\n"), "{text}");
        assert!(text.contains(" · 1:02:05\n\nHello there.\n"), "{text}");
        assert_eq!(clock(59), "0:59");
        assert_eq!(clock(603), "10:03");
    }
}
