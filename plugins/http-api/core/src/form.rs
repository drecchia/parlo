//! What a request may ask to send, in JSON or in a form.

use serde::{Deserialize, Serialize};

use crate::multipart::Head;

/// Longest text or caption, in bytes.
pub(crate) const TEXT_LIMIT: usize = 65_536;
const KEY_LIMIT: usize = 200;
/// The rest of a field is not kept: this is enough to say that it is too long.
const FIELD_KEPT: usize = TEXT_LIMIT + 4;

/// What a queued message is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Text,
    Image,
    Video,
    /// An audio file, sent as one.
    Audio,
    /// A voice message (push to talk), from an OGG/Opus file.
    Voice,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Voice => "voice",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "text" => Self::Text,
            "image" => Self::Image,
            "video" => Self::Video,
            "audio" => Self::Audio,
            "voice" => Self::Voice,
            _ => return None,
        })
    }

    /// Whether such a message can carry a file of this type: those WhatsApp
    /// takes as media rather than as documents.
    pub(crate) fn takes(self, mime: &str) -> bool {
        match self {
            Self::Text => false,
            Self::Image => matches!(
                mime,
                "image/jpeg" | "image/png" | "image/webp" | "image/bmp" | "image/tiff"
            ),
            Self::Video => mime == "video/mp4",
            Self::Audio => matches!(
                mime,
                "audio/mpeg"
                    | "audio/mp3"
                    | "audio/mp4"
                    | "audio/m4a"
                    | "audio/x-m4a"
                    | "audio/aac"
                    | "audio/amr"
                    | "audio/ogg"
            ),
            Self::Voice => matches!(mime, "audio/ogg" | "audio/opus" | "application/ogg"),
        }
    }
}

/// An uploaded file, which the host keeps.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Upload {
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub blob: String,
}

impl Upload {
    /// The name and the type of a file, before its bytes. A specific type from
    /// the client wins over the file's name.
    pub fn named(head: Head) -> (String, String) {
        let name = head.file_name.unwrap_or_else(|| "file".to_owned());
        let mime = head
            .content_type
            .map(|mime| {
                let kind = mime.split(';').next().unwrap_or_default();
                kind.trim().to_ascii_lowercase()
            })
            .filter(|mime| !mime.is_empty() && mime != "application/octet-stream")
            .unwrap_or_else(|| {
                mime_guess2::from_path(&name)
                    .first_or_octet_stream()
                    .to_string()
            });
        (name, mime)
    }
}

/// The body of a JSON `POST /v1/messages`, which only sends text.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Posted {
    account: Option<String>,
    to: String,
    #[serde(rename = "type", default = "text_kind")]
    kind: Kind,
    text: Option<String>,
    caption: Option<String>,
    idempotency_key: Option<String>,
}

fn text_kind() -> Kind {
    Kind::Text
}

/// What a client sent, before it is checked.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Form {
    pub account: Option<String>,
    pub to: Option<String>,
    pub kind: Option<String>,
    pub text: Option<String>,
    pub caption: Option<String>,
    pub idempotency_key: Option<String>,
    pub file: Option<Upload>,
}

impl Form {
    pub fn of_json(body: &[u8]) -> Result<Self, String> {
        let posted: Posted = serde_json::from_slice(body)
            .map_err(|problem| format!("The JSON body is invalid: {problem}"))?;
        Ok(Self {
            account: posted.account,
            to: Some(posted.to),
            kind: Some(posted.kind.as_str().to_owned()),
            text: posted.text,
            caption: posted.caption,
            idempotency_key: posted.idempotency_key,
            file: None,
        })
    }

    /// Where the value of a field of this name goes.
    pub fn slot(&mut self, name: &str) -> Result<&mut Option<String>, String> {
        Ok(match name {
            "account" => &mut self.account,
            "to" => &mut self.to,
            "type" => &mut self.kind,
            "text" => &mut self.text,
            "caption" => &mut self.caption,
            "idempotency_key" => &mut self.idempotency_key,
            other => return Err(format!("Unknown field `{other}`.")),
        })
    }
}

/// The value of a field, as it comes.
#[derive(Debug, Default)]
pub(crate) struct Value {
    kept: Vec<u8>,
    cut: bool,
}

impl Value {
    pub fn push(&mut self, bytes: &[u8]) {
        let room = FIELD_KEPT - self.kept.len();
        self.cut |= bytes.len() > room;
        self.kept.extend_from_slice(&bytes[..bytes.len().min(room)]);
    }

    /// None when it is not UTF-8.
    pub fn text(self) -> Option<String> {
        match String::from_utf8(self.kept) {
            Ok(text) => Some(text),
            Err(error) => {
                let whole = error.utf8_error();
                // Cut inside a character.
                let mut kept = error.into_bytes();
                if !self.cut || whole.error_len().is_some() {
                    return None;
                }
                kept.truncate(whole.valid_up_to());
                String::from_utf8(kept).ok()
            }
        }
    }
}

/// A message a client asked to send, checked for shape but not yet for its
/// destination or file type.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NewMessage {
    /// A WhatsApp JID or a phone number in E.164.
    pub to: String,
    pub kind: Kind,
    /// The text of a text message, or a photo's or video's caption.
    pub text: Option<String>,
    pub file: Option<Upload>,
    pub key: Option<String>,
}

/// Checks a request's shape, and gives the account it names.
pub(crate) fn check(form: Form) -> Result<(Option<String>, NewMessage), String> {
    let to = form
        .to
        .map(|to| to.trim().to_owned())
        .filter(|to| !to.is_empty())
        .ok_or("`to` is required.")?;
    let kind = match form.kind.as_deref().map(str::trim) {
        None | Some("") => Kind::Text,
        Some(kind) => Kind::parse(kind).ok_or_else(|| {
            format!("`type` must be text, image, video, audio or voice, not `{kind}`.")
        })?,
    };
    let blank = |text: &Option<String>| text.as_deref().is_none_or(|text| text.trim().is_empty());
    let text = match kind {
        Kind::Text => {
            if form.file.is_some() || form.caption.is_some() {
                return Err("A text message takes `text`, without a file or caption.".into());
            }
            if blank(&form.text) {
                return Err("`text` is required.".into());
            }
            form.text
        }
        Kind::Image | Kind::Video => {
            if form.text.is_some() {
                return Err("Photos and videos take `caption`, not `text`.".into());
            }
            form.caption.filter(|caption| !caption.trim().is_empty())
        }
        Kind::Audio | Kind::Voice => {
            if form.text.is_some() || form.caption.is_some() {
                return Err("Audio takes no text or caption.".into());
            }
            None
        }
    };
    if text.as_ref().is_some_and(|text| text.len() > TEXT_LIMIT) {
        return Err(format!("The text is over {TEXT_LIMIT} bytes."));
    }
    if kind != Kind::Text && form.file.as_ref().is_none_or(|file| file.size == 0) {
        return Err(format!(
            "A {} message needs a non-empty `file`.",
            kind.as_str()
        ));
    }
    let key = form.idempotency_key.filter(|key| !key.is_empty());
    if key.as_ref().is_some_and(|key| key.len() > KEY_LIMIT) {
        return Err(format!("`idempotency_key` is over {KEY_LIMIT} bytes."));
    }
    Ok((
        form.account.filter(|account| !account.is_empty()),
        NewMessage {
            to,
            kind,
            text,
            file: form.file,
            key,
        },
    ))
}

/// What `chats.lookup-phone` is asked for a destination, if it can be one: the
/// digits of a number, or the id of a person or a group.
pub(crate) fn destination(to: &str) -> Option<&str> {
    /// Far more than any id has.
    const ID: usize = 128;
    if let Some((_, server)) = to.split_once('@') {
        return (is_chat(server) && to.len() <= ID).then_some(to);
    }
    let digits = to.strip_prefix('+').unwrap_or(to);
    let number =
        (7..=15).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit());
    number.then_some(digits)
}

fn is_chat(server: &str) -> bool {
    matches!(server, "s.whatsapp.net" | "lid" | "g.us")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_over_its_limit_is_refused_for_that_and_not_kept() {
        for (char, times) in [("a", 70_000), ("é", 40_000), ("👋", 20_000)] {
            let mut value = Value::default();
            for piece in char.repeat(times).as_bytes().chunks(1000) {
                value.push(piece);
            }
            assert!(value.kept.len() <= FIELD_KEPT);
            let text = value.text().expect("cut between two characters");
            let form = Form {
                to: Some("+5511999990000".into()),
                text: Some(text),
                ..Form::default()
            };
            assert_eq!(
                check(form).unwrap_err(),
                "The text is over 65536 bytes.",
                "{char}"
            );
        }
    }

    #[test]
    fn what_is_not_utf_8_is_told_also_in_a_field_that_was_cut() {
        for length in [0, 3, 70_000] {
            let mut value = Value::default();
            value.push(b"a\xffb");
            value.push(&vec![b'a'; length]);
            assert_eq!(value.text(), None);
        }
        let mut value = Value::default();
        value.push(b"a\xc3");
        assert_eq!(value.text(), None, "it ends inside a character");
    }

    #[test]
    fn numbers_and_ids_of_people_and_groups_are_destinations() {
        assert_eq!(destination("+5511999990000"), Some("5511999990000"));
        assert_eq!(destination("5511999990000"), Some("5511999990000"));
        for id in ["5511999990000@s.whatsapp.net", "9988@lid", "1203-1@g.us"] {
            assert_eq!(destination(id), Some(id));
        }
        for not in [
            "",
            "+",
            "123456",
            "1234567890123456",
            "+55 11 99999",
            "5511@broadcast",
            "5511@newsletter",
            "@",
        ] {
            assert_eq!(destination(not), None, "{not}");
        }
        assert_eq!(destination(&format!("{}@g.us", "1".repeat(200))), None);
    }
}
