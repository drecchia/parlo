//! The band under a call, the one on its screen, the menu and the list of a
//! chat's calls. Labels are translated by the host; what people said or wrote
//! never is.

use parlo_plugin_types::{Arg, Label, Menu, MenuItem, MomentStyle, Node, Sound, Span, Tone, When};

use crate::store::{Listed, transcript_path};
use crate::{Record, State, texts};

pub const RETRY: &str = "retry";
pub const OPEN: &str = "open";
pub const PAUSE: &str = "pause";
pub const RESUME: &str = "resume";
pub const RECORDED: &str = "recorded";
/// These two are followed by `/<root>/<path>`.
pub const SAVE_FILE: &str = "save";
pub const OPEN_FILE: &str = "open-file";

/// How much of a transcript a band has.
const PREVIEW: usize = 140;

/// The band under a call's entry and its row on the Calls page, once nothing
/// goes on. A recording alone has none while recordings are not transcribed:
/// only the list of recorded calls has it.
pub fn band(record: &Record, transcribes: bool) -> Option<Node> {
    let again = |label: &str| transcribes.then(|| button(label, RETRY, None));
    let mut children = vec![title()];
    match record.state {
        State::Recording | State::Transcribing => return None,
        State::Recorded if !transcribes => return None,
        State::Recorded => {
            children.push(said(texts::NOT_TRANSCRIBED.into(), Tone::Secondary));
            children.extend(again(texts::TRANSCRIBE));
        }
        State::Done => {
            let text = preview(record.text.as_deref().unwrap_or_default(), PREVIEW);
            let shown = if text.is_empty() {
                texts::NOBODY.into()
            } else {
                Label::verbatim(text)
            };
            children.push(said(shown, Tone::Neutral));
            children.push(button(texts::OPEN, OPEN, Some("file-text")));
        }
        State::Failed => {
            let reason = record.error.clone();
            let reason = reason.unwrap_or_else(|| texts::FAILED.into());
            children.push(said(reason, Tone::Danger));
            children.extend(again(texts::TRY_AGAIN));
        }
    }
    Some(stack(children))
}

/// The same band while the provider has the recording.
pub fn under_way() -> Node {
    let label = texts::UNDER_WAY.into();
    stack(vec![title(), Node::Progress { label }])
}

/// On the call's screen, while it is recorded.
pub fn recording(paused: bool) -> Node {
    let (label, tone, action, does, icon) = if paused {
        let tone = Tone::Secondary;
        (texts::PAUSED, tone, texts::RESUME, RESUME, "play")
    } else {
        let tone = Tone::Danger;
        (texts::RECORDING, tone, texts::PAUSE, PAUSE, "pause")
    };
    let dot = Span {
        tone,
        ..span(Label::verbatim("● "))
    };
    Node::Stack {
        row: true,
        align: None,
        children: vec![
            Node::text(vec![dot, span(label.into())]),
            button(action, does, Some(icon)),
        ],
    }
}

/// The chat menu's way to the list: of every chat while calls are recorded,
/// and of one with recorded calls always.
pub fn menu(always: bool) -> Menu {
    let setting = (!always).then(|| "enabled".to_owned());
    Menu {
        items: vec![MenuItem::Action {
            label: texts::RECORDED.into(),
            action: RECORDED.to_owned(),
            icon: Some("mic".to_owned()),
            when: setting.map(|setting| When {
                setting: Some(setting),
                ..When::default()
            }),
            checked: None,
        }],
    }
}

/// The list before the folder was read.
pub fn loading() -> Node {
    Node::Progress {
        label: texts::LOADING.into(),
    }
}

/// A chat's recorded calls, newest first, of which `all` are in the folder.
pub fn recorded(chat: &str, calls: &[Listed], all: usize) -> Node {
    let mut children = vec![said(Label::verbatim(chat), Tone::Secondary)];
    if calls.len() < all {
        let count = [("count", calls.len().to_string().into())];
        children.push(said(Label::with(texts::NEWEST, count), Tone::Secondary));
    }
    children.push(Node::List {
        items: calls.iter().map(row).collect(),
        empty: texts::NONE_YET.into(),
    });
    stack(children)
}

fn row(call: &Listed) -> Node {
    let Listed {
        root,
        stem,
        meta,
        files,
    } = call;
    let when = Label::with(
        "{time}",
        [(
            "time",
            Arg::Moment {
                at: meta.began.saturating_mul(1_000),
                style: MomentStyle::Moment,
            },
        )],
    );
    let icon = if meta.from_me {
        "phone-outgoing"
    } else {
        "phone-incoming"
    };
    let mut children = vec![Node::Text {
        spans: vec![Span {
            strong: true,
            ..span(when)
        }],
        markup: None,
        tip: None,
        icon: Some(icon.to_owned()),
        small: false,
    }];
    let state = match meta.state {
        State::Done if files.transcript => None,
        State::Done | State::Recorded => Some(texts::NO_TRANSCRIPT),
        State::Recording => Some(texts::STILL_RECORDING),
        State::Transcribing => Some(texts::UNDER_WAY),
        State::Failed => Some(texts::FAILED),
    };
    let mut detail = Vec::new();
    if let Some(seconds) = meta.duration {
        let length = [("length", Arg::Length { seconds })];
        detail.push(Label::with("{length}", length));
    }
    if let Some(state) = state {
        if !detail.is_empty() {
            detail.push(Label::verbatim(" · "));
        }
        detail.push(state.into());
    }
    if !detail.is_empty() {
        let secondary = |text| Span {
            tone: Tone::Secondary,
            ..span(text)
        };
        children.push(small(detail.into_iter().map(secondary).collect()));
    }
    let sound = |path: &String| Sound::File {
        root: root.clone(),
        path: path.clone(),
    };
    if !files.audio.is_empty() {
        children.push(Node::AudioPlayer {
            sources: files.audio.iter().map(sound).collect(),
            seconds: meta.duration,
        });
    }
    let mut buttons = Vec::new();
    for (index, path) in files.audio.iter().enumerate() {
        let label = if files.audio.len() == 1 {
            texts::SAVE.into()
        } else {
            let number = [("number", (index + 1).to_string().into())];
            Label::with(texts::SAVE_PART, number)
        };
        buttons.push(button(
            label,
            of_file(SAVE_FILE, root, path),
            Some("download"),
        ));
    }
    if files.transcript {
        let action = of_file(OPEN_FILE, root, &transcript_path(stem));
        buttons.push(button(texts::OPEN, action, Some("file-text")));
    }
    if !buttons.is_empty() {
        children.push(Node::Stack {
            row: true,
            align: None,
            children: buttons,
        });
    }
    stack(children)
}

fn of_file(action: &str, root: &str, path: &str) -> String {
    format!("{action}/{root}/{path}")
}

/// The first lines of a transcript, cut at a word.
pub fn preview(text: &str, limit: usize) -> String {
    let mut words = text.split_whitespace();
    let mut shown = words.next().unwrap_or_default().to_owned();
    let mut length = shown.chars().count();
    if length > limit {
        shown = shown.chars().take(limit).collect();
        return shown + "…";
    }
    for word in words {
        length += 1 + word.chars().count();
        if length > limit {
            return shown + "…";
        }
        shown.push(' ');
        shown.push_str(word);
    }
    shown
}

fn title() -> Node {
    small(vec![Span {
        strong: true,
        tone: Tone::Accent,
        ..span(texts::TITLE.into())
    }])
}

fn said(text: Label, tone: Tone) -> Node {
    small(vec![Span { tone, ..span(text) }])
}

fn button(label: impl Into<Label>, action: impl Into<String>, icon: Option<&str>) -> Node {
    Node::Button {
        label: label.into(),
        action: action.into(),
        tone: Tone::Neutral,
        tip: None,
        icon: icon.map(str::to_owned),
        if_changed: false,
        menu_only: false,
    }
}

fn stack(children: Vec<Node>) -> Node {
    Node::Stack {
        row: false,
        align: None,
        children,
    }
}

fn small(spans: Vec<Span>) -> Node {
    Node::Text {
        spans,
        markup: None,
        tip: None,
        icon: None,
        small: true,
    }
}

fn span(text: Label) -> Span {
    Span {
        text,
        tone: Tone::Neutral,
        strong: false,
        background: None,
        strike: false,
    }
}

#[cfg(test)]
mod tests;
