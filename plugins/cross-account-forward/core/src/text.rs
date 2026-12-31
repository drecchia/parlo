//! What the user is told, as labels the host translates from `i18n/`.

use parlo_plugin_types::{Arg, Error, Label, Tone, code};

use crate::Unsupported;

/// The line under the account picked. The host fills the name in.
pub const NOTE: &str = "Sent from {account} as a new message, without the Forwarded label";
/// Why another account cannot be picked. The host fills the kinds in.
pub const BLOCKED: &str = "Can't be sent to another account: {kinds}";

/// Why a job stopped.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    /// Some messages cannot be sent anew.
    Unsupported(Vec<Unsupported>),
    /// A file could not be downloaded by the source account.
    Download(Label),
    /// None of the messages had anything to send.
    Empty,
    /// One of the two accounts is no longer linked.
    Unlinked,
    /// The user turned the plugin off meanwhile.
    TurnedOff,
    /// Parlo could not do what the job needs.
    Failed(Label),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub text: Label,
    pub tone: Tone,
}

impl Notice {
    pub fn info(text: Label) -> Self {
        let tone = Tone::Neutral;
        Self { text, tone }
    }

    pub fn error(text: Label) -> Self {
        let tone = Tone::Danger;
        Self { text, tone }
    }
}

impl Unsupported {
    pub fn label(self) -> &'static str {
        match self {
            Unsupported::Poll => "polls",
            Unsupported::Sticker => "stickers",
            Unsupported::ViewOnce => "view-once messages",
            Unsupported::LiveLocation => "live locations",
            Unsupported::Contact => "contact cards",
            Unsupported::Interactive => "interactive messages",
            Unsupported::Other => "deleted messages, calls and other kinds without a copy",
            Unsupported::Missing => "messages no longer on this device",
        }
    }
}

/// The kinds named, joined for a sentence.
fn kinds_text(kinds: &[Unsupported]) -> Label {
    let names = kinds.iter().map(|kind| Label::from(kind.label()));
    names
        .reduce(|head, tail| {
            Label::with(
                "{head}, {tail}",
                [("head", head.into()), ("tail", tail.into())],
            )
        })
        .unwrap_or_else(|| Label::from(Unsupported::Other.label()))
}

pub fn started_text(account: &str) -> Label {
    Label::with("Sending from {account}…", [("account", account.into())])
}

/// Why nothing was sent.
pub fn refusal_text(refusal: &Refusal) -> Label {
    match refusal {
        Refusal::Unsupported(kinds) => Label::with(
            "Nothing was forwarded: {kinds} can't be sent to another account",
            [("kinds", kinds_text(kinds).into())],
        ),
        Refusal::Download(error) => Label::with(
            "Nothing was forwarded: the file could not be downloaded ({error})",
            [("error", error.clone().into())],
        ),
        Refusal::Empty => "Nothing was forwarded: these messages have nothing to send".into(),
        Refusal::Unlinked => "That account is no longer linked here".into(),
        Refusal::TurnedOff => {
            nothing("Cross-account forward was turned off before the messages were sent".into())
        }
        Refusal::Failed(error) => nothing(error.clone()),
    }
}

fn nothing(error: Label) -> Label {
    Label::with("Nothing was forwarded: {error}", [("error", error.into())])
}

/// The same reason for a chat that did not get its copies, where "nothing was
/// forwarded" would be false.
pub fn stopped_text(refusal: &Refusal) -> Label {
    match refusal {
        Refusal::Unsupported(kinds) => Label::with(BLOCKED, [("kinds", kinds_text(kinds).into())]),
        Refusal::Download(error) => Label::with(
            "the file could not be downloaded ({error})",
            [("error", error.clone().into())],
        ),
        Refusal::TurnedOff => {
            "Cross-account forward was turned off before the messages were sent".into()
        }
        Refusal::Failed(error) => error.clone(),
        Refusal::Empty | Refusal::Unlinked => refusal_text(refusal),
    }
}

pub fn sent_text(chats: &[&str], account: &str) -> Label {
    match chats {
        [chat] => Label::with(
            "Sent to {chat} from {account}",
            [("chat", (*chat).into()), ("account", account.into())],
        ),
        _ => Label::with(
            "Sent to {count} chats from {account}",
            [
                ("count", chats.len().to_string().into()),
                ("account", account.into()),
            ],
        ),
    }
}

pub fn failed_text(chat: &str, error: &Label) -> Label {
    Label::with(
        "Not sent to {chat}: {error}",
        [("chat", chat.into()), ("error", error.clone().into())],
    )
}

/// A check before sending holds what goes to this chat.
pub fn parked_text(chat: &str) -> Label {
    Label::with(
        "The forward to {chat} waits for your answer in that chat",
        [("chat", chat.into())],
    )
}

fn count<const N: usize>(key: &str, count: usize, total: usize, more: [(&str, Arg); N]) -> Label {
    let mut label = Label::with(key, more);
    if let Label::Key { args, .. } = &mut label {
        args.insert("count".to_owned(), count.to_string().into());
        args.insert("total".to_owned(), total.to_string().into());
    }
    label
}

/// How many of a chat's copies did not go, and how many may not have; `None`
/// when all went.
pub fn missed_text(
    failed: usize,
    unknown: usize,
    total: usize,
    reason: Option<Label>,
) -> Option<Label> {
    let known = (failed > 0).then(|| match reason {
        Some(reason) if failed == total => reason,
        Some(reason) => count(
            "Messages not sent: {count} of {total} ({error})",
            failed,
            total,
            [("error", reason.into())],
        ),
        None => count("Messages not sent: {count} of {total}", failed, total, []),
    });
    let maybe = (unknown > 0).then(|| {
        count(
            "Messages that may not have been sent: {count} of {total}",
            unknown,
            total,
            [],
        )
    });
    match (known, maybe) {
        (Some(known), Some(maybe)) => Some(Label::with(
            "{head}; {tail}",
            [("head", known.into()), ("tail", maybe.into())],
        )),
        (known, maybe) => known.or(maybe),
    }
}

/// Why a call failed: in the app's words when it has them, else in the
/// plugin's, else as Parlo reported it.
pub fn error_text(error: &Error) -> Label {
    let reason = error
        .detail
        .as_ref()
        .and_then(|detail| detail.get("reason"));
    if let Some(reason) = reason.and_then(|reason| serde_json::from_value(reason.clone()).ok()) {
        return reason;
    }
    let known = match error.code.as_str() {
        code::OFFLINE => "Not connected to WhatsApp",
        code::BLOCKED => "Unblock this contact to send messages.",
        code::READ_ONLY | code::OUT_OF_SCOPE => "This conversation is read-only in Parlo",
        code::CHANGED => "a message was changed after you confirmed",
        code::CANCELLED => "too much time passed since you confirmed",
        code::GONE | code::MEDIA_EXPIRED => "it is no longer on this device or on the phone",
        code::TOO_LARGE => "too much is waiting to be sent already",
        _ => return Label::verbatim(&error.message),
    };
    known.into()
}
