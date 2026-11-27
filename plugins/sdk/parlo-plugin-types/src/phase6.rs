//! The drafts of phase 6: `docs/specs/phase-5-6.md`, steps C, G and H.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Chat, ChatRef, Label, Message};

/// A call of one account, whatever row of the chat stands for it now.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CallRef {
    pub account: String,
    pub chat: String,
    pub call: String,
}

/// The payload of the event `call.changed`. It comes again after any `ready`,
/// for a call that is up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct CallChanged {
    pub call: String,
    /// None for a call by link.
    #[serde(default)]
    pub chat: Option<ChatRef>,
    pub phase: CallPhase,
    /// How it went, once it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<CallOutcome>,
    /// Unix milliseconds.
    pub began_at: i64,
    #[serde(default)]
    pub from_me: bool,
    #[serde(default)]
    pub video: bool,
    #[serde(default)]
    pub group: bool,
    #[serde(default)]
    pub link: bool,
    /// It was set up with the tap, so `calls.audio` has its sound.
    #[serde(default)]
    pub audio: bool,
}

impl CallChanged {
    /// What owns the records of this call and keys its trees; none for one by
    /// link, which has no chat.
    pub fn at(&self) -> Option<CallRef> {
        let chat = self.chat.clone()?;
        Some(CallRef {
            account: chat.account,
            chat: chat.chat,
            call: self.call.clone(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CallPhase {
    Active,
    /// After the stream of its sound closed and the call was filed.
    Ended,
    #[serde(other)]
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CallOutcome {
    Answered,
    AnsweredElsewhere,
    Missed,
    Declined,
    DeclinedElsewhere,
    Busy,
    Failed,
    NoAnswer,
    ConnectionLost,
    #[serde(other)]
    Unsupported,
}

/// The request of `calls.audio`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallAudio {
    pub account: String,
    pub call: String,
}

/// The request of `calls.pause`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PauseCall {
    pub account: String,
    pub call: String,
    pub paused: bool,
}

/// Whose sound a [`Frame`] holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Our microphone; silence while the user is muted.
    Ours,
    /// What the call plays.
    Theirs,
}

/// A piece of a call's sound, as the stream of `calls.audio` carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub side: Side,
    /// The first of its side after a pause.
    pub after_pause: bool,
    /// Per side. One that is missing was lost; those of a pause have none.
    pub number: u32,
    /// When it ended, in microseconds on the guest's monotonic clock.
    pub ended_us: u64,
    /// 16 kHz, mono.
    pub samples: Vec<i16>,
}

impl Frame {
    /// Bytes of the header, all of them little endian.
    pub const HEADER: usize = 20;
    /// Samples a second.
    pub const RATE: u32 = 16_000;

    /// Writes it after what `out` holds.
    pub fn write(&self, out: &mut Vec<u8>) {
        let samples = u32::try_from(self.samples.len()).unwrap_or(u32::MAX);
        out.reserve(Self::HEADER + self.samples.len() * 2);
        out.extend((Self::HEADER as u16).to_le_bytes());
        out.push((self.side == Side::Theirs).into());
        out.push(self.after_pause.into());
        out.extend(self.number.to_le_bytes());
        out.extend(self.ended_us.to_le_bytes());
        out.extend(samples.to_le_bytes());
        out.extend(self.samples.iter().flat_map(|sample| sample.to_le_bytes()));
    }
}

/// Finds the frames in the stream of `calls.audio`, however it is cut.
#[derive(Debug, Default)]
pub struct Frames {
    bytes: Vec<u8>,
    read: usize,
}

impl Frames {
    pub fn push(&mut self, bytes: &[u8]) {
        self.bytes.drain(..self.read);
        self.read = 0;
        self.bytes.extend_from_slice(bytes);
    }
}

impl Iterator for Frames {
    type Item = Frame;

    /// None until the rest of the next one is pushed.
    fn next(&mut self) -> Option<Frame> {
        let bytes = &self.bytes[self.read..];
        let field = |at: usize, length: usize| bytes.get(at..at + length);
        let header = u16::from_le_bytes(field(0, 2)?.try_into().ok()?).into();
        let number = u32::from_le_bytes(field(4, 4)?.try_into().ok()?);
        let ended_us = u64::from_le_bytes(field(8, 8)?.try_into().ok()?);
        let samples = u32::from_le_bytes(field(16, 4)?.try_into().ok()?);
        let samples = field(header, samples as usize * 2)?;
        let frame = Frame {
            side: if bytes[2] == 0 {
                Side::Ours
            } else {
                Side::Theirs
            },
            after_pause: bytes[3] & 1 != 0,
            number,
            ended_us,
            samples: samples
                .as_chunks()
                .0
                .iter()
                .map(|sample| i16::from_le_bytes(*sample))
                .collect(),
        };
        self.read += header + samples.len();
        Some(frame)
    }
}

/// The request of `media.create`, beside the bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewBlob {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
}

/// The answer of `media.create`. The blob goes with the instance, unless a
/// record, a send or a tree takes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Created {
    pub blob: String,
    pub size: u64,
}

/// The request of `media.open`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenBlob {
    pub blob: String,
    /// Bytes to leave out at the start.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<u64>,
    /// Bytes to read at most.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
}

/// One folder of a `folder@1` setting, whose value is a list of them. The
/// first is the one in use; the others were in use before, or were added.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    /// What `files.*` calls it.
    pub root: String,
    pub name: String,
    #[serde(default)]
    pub writable: bool,
}

/// The request of `files.list`: one level of a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListFiles {
    pub root: String,
    /// Relative to the root, with `/`; without one, the root itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// What the page before answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    pub limit: usize,
}

/// The answer of `files.list`, ordered by path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileList {
    pub entries: Vec<FileEntry>,
    /// Present while there may be more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct FileEntry {
    /// Relative to the root, as the other functions take it.
    pub path: String,
    pub folder: bool,
    pub size: u64,
    /// Unix milliseconds.
    pub modified_at: i64,
}

/// The request of `files.open`. Without a root, `path` is a whole path the
/// user gave, and lies in one of the folders all the same.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    pub path: String,
}

/// The answer of `files.open`. The file is read in place.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenedFile {
    pub blob: String,
    pub size: u64,
    /// By its content or its name.
    pub mime: String,
    pub name: String,
}

/// The request of `files.create`, beside the bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateFile {
    pub root: String,
    pub path: String,
}

/// The answer of `files.create`, once the stream ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Written {
    pub size: u64,
}

/// The request of `files.write-atomic`: the whole text, over what is there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteFile {
    pub root: String,
    pub path: String,
    pub text: String,
}

/// The request of `files.save-as`. `cause` is the `id` of the `ui.action` this
/// answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveFile {
    pub root: String,
    pub path: String,
    /// The one the dialog proposes.
    pub name: String,
    pub cause: String,
}

/// The answer of `files.save-as`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    /// False when the user closed the dialog.
    pub saved: bool,
}

/// The request of `files.open-external`. `cause` is the `id` of the
/// `ui.action` this answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenOutside {
    pub root: String,
    pub path: String,
    pub cause: String,
}

/// One of the files an `AudioPlayer@1` plays as one sound.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Sound {
    File { root: String, path: String },
    Blob { blob: String },
}

/// The request of `chats.list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListChats {
    pub account: String,
    pub limit: usize,
    /// What the page before answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// The answer of `chats.list`, in the order of the chat list, archived chats
/// too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatPage {
    pub chats: Vec<Chat>,
    /// Present while there may be more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// The request of `chats.contact`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetContact {
    pub account: String,
    pub id: String,
}

/// The answer of `chats.contact`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Contact {
    pub id: String,
    /// In the user's address book.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_name: Option<String>,
    /// The one they gave themselves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_name: Option<String>,
}

/// The request of `chats.lookup-phone`: a number of 7 to 15 digits, or the id
/// of a person or a group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LookupPhone {
    pub account: String,
    pub to: String,
    /// Asks WhatsApp; needs `contacts:lookup`.
    #[serde(default)]
    pub ask: bool,
}

/// The answer of `chats.lookup-phone`. A chat the plugin may not see answers
/// as a number with no chat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct LookedUp {
    /// Its canonical id, also of a chat that does not exist yet.
    pub chat: Option<String>,
    /// None when nobody was asked.
    pub on_whatsapp: Option<bool>,
}

/// The request of `messages.query`. What it narrows holds before `limit`,
/// which is at most 200.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QueryMessages {
    pub account: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat: Option<String>,
    /// Finds what the search of the window does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The kinds of [`Content`](crate::Content).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kinds: Option<Vec<String>>,
    /// Unix milliseconds, with that moment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// Unix milliseconds, without that moment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
    pub limit: usize,
    /// What the page before answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// The answer of `messages.query`, newest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessagePage {
    pub messages: Vec<Message>,
    /// Present only while more follow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// The request of `manage.mark-read`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkRead {
    pub account: String,
    pub chat: String,
    /// Whether the others may see that it was read, where the user lets them.
    #[serde(default)]
    pub receipts: bool,
}

/// The answer of `manage.mark-read`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkedRead {
    pub unread: u32,
}

/// The payload of an `http` delivery: a request that passed the host's own
/// checks. The body is [`Serve`]'s, and the token is not among the headers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpRequest {
    /// The `id` the manifest gives the listener.
    pub listener: String,
    pub method: String,
    /// Without the query, and as it was sent.
    pub path: String,
    /// Without its `?`; empty when there is none.
    #[serde(default)]
    pub query: String,
    /// Names in lower case.
    #[serde(default)]
    pub headers: Vec<(String, String)>,
}

impl HttpRequest {
    /// The first header of this name, in lower case.
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut headers = self.headers.iter();
        let (_, value) = headers.find(|(header, _)| header == name)?;
        Some(value)
    }
}

/// What an `http` handler answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpResponse {
    pub status: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub body: String,
}

/// The payload of a `cli` delivery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliRun {
    /// The `id` the manifest gives the entry.
    pub entry: String,
    /// The values of each argument that was given, by its name; none for a
    /// flag.
    #[serde(default)]
    pub args: BTreeMap<String, Vec<String>>,
}

/// What a `cli` handler answers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliEnd {
    pub exit: u8,
    /// For standard error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Label>,
}

/// The request of `serve.input` and `serve.respond`: the `id` of an `http` or
/// a `cli` delivery that is still open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Serve {
    pub cause: String,
}

/// That a plugin makes the send a hook looks at. Which one is not said: the
/// hook's plugin does not learn here what else the user has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookSender {
    /// The user let it go themselves: they confirmed it in the Forward dialog,
    /// or clicked Send on its card, as every proposal needs.
    pub confirmed: bool,
}

#[cfg(test)]
mod tests;
