//! What the user sees, as trees, and the words of it. They are the keys of
//! `i18n/`.

use parlo_plugin_types::{Error, Label, Menu, MenuItem, Node, Span, Tone, code};

use crate::fix::{Fix, Piece};

pub const SEND_FIXED: &str = "send-fixed";
pub const SEND_ORIGINAL: &str = "send-original";
/// Followed by the place of the change.
pub const LEAVE: &str = "leave/";

/// Why a text waits, for who does not see the card.
pub const FOUND: &str = "Typing mistakes were fixed. Look before it is sent.";
/// Why a text is given back.
pub const WAITS: &str = "Send or edit the message waiting above first.";
pub const LOOKING: &str = "Looking for typing mistakes…";

/// Why a text went as it was written.
pub const TOO_LONG: &str = "The text is too long to look at (over 2000 characters)";
pub const REWORDED: &str =
    "The model changed more than typing mistakes, so its answer was not used";
pub const NO_PROVIDER: &str = "Choose a provider for Typo fix in Settings";
const UNKNOWN: &str = "This provider was removed. Choose another in Settings.";
const NO_KEY: &str = "No API key is saved for this provider. Add it in Settings > Providers.";
const KEY_ELSEWHERE: &str = "The provider's endpoint changed after its API key was saved. Enter the key again in Settings > Providers.";
const LOCKED: &str = "Could not read the OS keyring. Unlock it and try again.";
const LIMITED: &str = "The provider is limiting requests";
const HTTP: &str = "The provider answered HTTP {code}";
const UNREACHED: &str = "The provider did not answer in time, or could not be reached";
const UNREADABLE: &str = "The provider's answer was not understood";

/// Changes listed one by one; the text marks them all.
const LISTED: usize = 10;
/// Changes marked in the text at most: each costs room in the tree.
const MARKED: usize = 100;

/// The chat's own switches.
pub fn chat_menu() -> Menu {
    let setting = |key: &str| MenuItem::Setting {
        setting: key.to_owned(),
    };
    Menu {
        items: vec![setting("fix"), setting("automatic")],
    }
}

pub fn nothing() -> Node {
    stack(Vec::new())
}

/// While the model is asked.
pub fn looking() -> Node {
    let label = LOOKING.into();
    stack(vec![Node::Progress { label }, send_original()])
}

/// A text whose check was cut short, by Parlo closing for one.
pub fn unlooked() -> Node {
    let text = "Nobody looked for typing mistakes here.".into();
    stack(vec![line(text, Tone::Neutral), send_original()])
}

/// The fixed text with its changes. `mentions` says that it names people,
/// whom only Parlo's own markup shows by name.
pub fn fixed(fix: &Fix, mentions: bool) -> Node {
    let changes: Vec<_> = fix.changes().collect();
    if changes.is_empty() {
        let text = "Nothing is changed any more.".into();
        return stack(vec![line(text, Tone::Neutral), send_original()]);
    }
    let marked = !mentions && changes.len() <= MARKED;
    let mut children = vec![
        line("Fixed, not sent yet".into(), Tone::Secondary),
        // All of it in the model's and the user's words: only what was shown
        // word for word may be sent.
        if marked {
            Node::text(fix.pieces.iter().map(piece).collect())
        } else {
            Node::markup(fix.text())
        },
        row(vec![
            send_original(),
            Node::button("Send fixed".into(), SEND_FIXED, Tone::Accent),
        ]),
    ];
    for (at, from, to) in changes.iter().take(LISTED) {
        let Some(word) = fix.word(*at) else {
            children.push(line(change(from, to), Tone::Neutral));
            continue;
        };
        let leave = Label::with("Do not fix “{word}”", [("word", word.into())]);
        children.push(row(vec![
            line(change(from, to), Tone::Neutral),
            Node::button(leave, format!("{LEAVE}{at}"), Tone::Neutral),
        ]));
    }
    if let Some(more) = changes.len().checked_sub(LISTED).filter(|more| *more > 0) {
        let count = more.to_string().into();
        let more = Label::with("And {count} more", [("count", count)]);
        children.push(line(more, Tone::Secondary));
    }
    stack(children)
}

/// Under a message that was sent fixed. `ours_alone`: no other plugin changed
/// it before, so what was fixed is what the user wrote.
pub fn written(original: &str, ours_alone: bool) -> Node {
    Node::Collapsible {
        label: if ours_alone {
            "Typing fixed. See what you wrote".into()
        } else {
            "Typing fixed, after another plugin. See what you wrote".into()
        },
        children: vec![Node::markup(original)],
    }
}

/// Why the provider did not fix a text.
pub fn why(error: &Error) -> Label {
    let status = error.detail.as_ref().and_then(|detail| {
        let status = detail.get("status")?;
        status.as_u64()
    });
    match (error.code.as_str(), status) {
        (code::PROVIDER_UNKNOWN, _) => UNKNOWN.into(),
        (code::NO_KEY, _) => NO_KEY.into(),
        (code::KEY_OTHER_ORIGIN, _) => KEY_ELSEWHERE.into(),
        (code::KEYRING_UNAVAILABLE, _) => LOCKED.into(),
        (code::RATE_LIMITED, _) => LIMITED.into(),
        (_, Some(status)) => Label::with(HTTP, [("code", status.to_string().into())]),
        (code::UNAVAILABLE, _) => UNREACHED.into(),
        _ => UNREADABLE.into(),
    }
}

fn change(from: &str, to: &str) -> Label {
    Label::with(
        "“{from}” is now “{to}”",
        [("from", from.into()), ("to", to.into())],
    )
}

fn piece(piece: &Piece) -> Span {
    let (text, tone, strong) = match piece {
        Piece::Same(text) => (text, Tone::Neutral, false),
        Piece::Changed { to, .. } => (to, Tone::Accent, true),
    };
    Span {
        text: Label::verbatim(text),
        tone,
        strong,
    }
}

fn send_original() -> Node {
    Node::button("Send original".into(), SEND_ORIGINAL, Tone::Neutral)
}

fn line(text: Label, tone: Tone) -> Node {
    Node::text(vec![Span {
        text,
        tone,
        strong: false,
    }])
}

fn stack(children: Vec<Node>) -> Node {
    Node::Stack {
        row: false,
        children,
    }
}

fn row(children: Vec<Node>) -> Node {
    Node::Stack {
        row: true,
        children,
    }
}
