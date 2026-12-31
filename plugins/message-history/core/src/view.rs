//! The menu, the band and the dialog with every version. Labels are
//! translated by the host; what people wrote never is.

use parlo_plugin_types::{
    Arg, Content, Files, Label, Menu, MenuItem, MomentStyle, Node, Span, Tone,
};

use crate::content::media_size;
use crate::{Piece, Revision, RevisionKind, text_of, word_diff};

pub const SHOW: &str = "show";
pub const HIDE: &str = "hide";
pub const VERSIONS: &str = "versions";

/// A kept version with the files its record holds.
#[derive(Clone, Debug)]
pub struct Version {
    pub key: String,
    pub revision: Revision,
    pub blobs: Files,
}

/// How much a tree says. The host refuses one that is too large, and the next
/// of these is tried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    Diff,
    /// The texts, without what changed in them.
    Texts,
    /// Those texts, each cut at this many bytes.
    Cut(usize),
}

impl Fit {
    /// Under the host's 512 KiB for a tree, with room for the escapes of JSON
    /// and what surrounds each text.
    const ROOM: usize = 200 * 1024;

    /// What to try for a tree of this many texts, in order.
    pub fn each(texts: usize) -> [Self; 3] {
        [
            Self::Diff,
            Self::Texts,
            Self::Cut(Self::ROOM / texts.max(1)),
        ]
    }

    fn text(self, text: &str) -> String {
        match self {
            Self::Cut(most) if text.len() > most => {
                format!("{}…", &text[..text.floor_char_boundary(most)])
            }
            _ => text.to_owned(),
        }
    }
}

fn with(key: &str, name: &str, value: impl Into<Arg>) -> Label {
    Label::with(key, [(name, value.into())])
}

fn moment(at: i64) -> Arg {
    Arg::Moment {
        at: at.saturating_mul(1_000),
        style: MomentStyle::Moment,
    }
}

/// The menu entry of a message with a kept version.
pub fn menu(shown: bool) -> Menu {
    let (label, action, icon) = if shown {
        ("Hide original message", HIDE, "eye-off")
    } else {
        ("Show original message", SHOW, "eye")
    };
    Menu {
        items: vec![MenuItem::Action {
            label: label.into(),
            action: action.to_owned(),
            icon: Some(icon.to_owned()),
            when: None,
            checked: None,
        }],
    }
}

/// The band under a message: its last version, and the way to the others.
/// `now` is the message as it is.
pub fn band(versions: &[Version], now: &Content, fit: Fit) -> Node {
    let mut children = Vec::new();
    if let Some(last) = versions.last() {
        children.push(small(vec![Span {
            strong: true,
            ..span(heading(&last.revision))
        }]));
        match last.revision.kind {
            RevisionKind::Deleted => original(&mut children, last, fit),
            RevisionKind::Edited => {
                let before = text_of(&last.revision.content).unwrap_or_default();
                let now = text_of(now).unwrap_or_default();
                match fit {
                    Fit::Diff => children.extend(diff(&word_diff(before, now))),
                    _ => children.extend(plain(before, fit)),
                }
            }
        }
    }
    if versions.len() > 1 {
        children.push(Node::button(
            "See all versions".into(),
            VERSIONS,
            Tone::Neutral,
        ));
    }
    stack(children)
}

/// The dialog's title.
pub fn title() -> Label {
    "Message versions".into()
}

/// Every kept version, oldest first, each with its diff from the one before,
/// then the message as it is now, unless it was deleted.
pub fn versions(versions: &[Version], now: &Content, fit: Fit) -> Node {
    let mut items = Vec::new();
    let mut before: Option<&str> = None;
    for Version { revision, .. } in versions {
        let text = text_of(&revision.content).unwrap_or_default();
        let mut entry = vec![Node::text(vec![Span {
            strong: true,
            ..span(version_title(revision.number))
        }])];
        match before {
            Some(before) if fit == Fit::Diff => entry.extend(diff(&word_diff(before, text))),
            None if text.is_empty() => entry.push(small(vec![span(summary(&revision.content))])),
            _ => entry.extend(plain(text, fit)),
        }
        entry.push(small(vec![Span {
            tone: Tone::Secondary,
            ..span(change_label(revision))
        }]));
        items.push(stack(entry));
        before = Some(text);
    }
    if *now != Content::Revoked {
        let text = text_of(now).unwrap_or_default();
        let mut entry = vec![Node::text(vec![Span {
            strong: true,
            tone: Tone::Accent,
            ..span("Current version".into())
        }])];
        match fit {
            Fit::Diff => entry.extend(diff(&word_diff(before.unwrap_or_default(), text))),
            _ => entry.extend(plain(text, fit)),
        }
        items.push(stack(entry));
    }
    Node::List {
        items,
        empty: Label::verbatim(""),
    }
}

/// A deleted message's original: its text, or its media as a bubble draws it
/// when the file is here, else what the media was. A caption comes after.
fn original(children: &mut Vec<Node>, version: &Version, fit: Fit) {
    let content = &version.revision.content;
    let caption = text_of(content).filter(|text| !text.is_empty());
    if version.blobs.file.is_some() && media_size(content).is_some() {
        children.push(Node::MessagePreview {
            content: content.clone(),
            blobs: version.blobs.clone(),
            caption: false,
        });
    } else if let Some(parts) = not_downloaded(content) {
        let mut spans = Vec::new();
        for part in parts {
            if !spans.is_empty() {
                spans.push(span(Label::verbatim(" · ")));
            }
            spans.push(span(part));
        }
        children.push(small(spans));
    } else if caption.is_none() {
        children.push(small(vec![span(summary(content))]));
    }
    if let Some(caption) = caption {
        children.push(match fit {
            // Markup would have links, which are counted too.
            Fit::Cut(_) => small(vec![span(Label::verbatim(fit.text(caption)))]),
            _ => Node::Text {
                spans: Vec::new(),
                markup: Some(caption.to_owned()),
                tip: None,
                icon: None,
                small: true,
            },
        });
    }
}

/// What left struck through in red, what came in green. Nothing for two empty
/// texts.
fn diff(pieces: &[Piece]) -> Option<Node> {
    let spans: Vec<_> = pieces
        .iter()
        .map(|piece| {
            let (text, tone, strike) = match piece {
                Piece::Same(text) => return span(Label::verbatim(text)),
                Piece::Removed(text) => (text, Tone::Danger, true),
                Piece::Added(text) => (text, Tone::Success, false),
            };
            Span {
                tone,
                background: Some(tone),
                strike,
                ..span(Label::verbatim(text))
            }
        })
        .collect();
    (!spans.is_empty()).then(|| small(spans))
}

fn plain(text: &str, fit: Fit) -> Option<Node> {
    (!text.is_empty()).then(|| small(vec![span(Label::verbatim(fit.text(text)))]))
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

/// "Original · Yesterday at 10:32".
fn heading(revision: &Revision) -> Label {
    let what = match revision.kind {
        RevisionKind::Deleted => "Original",
        RevisionKind::Edited => "Previous version",
    };
    Label::with(
        "{what} · {time}",
        [
            ("what", Label::from(what).into()),
            ("time", moment(revision.at)),
        ],
    )
}

fn version_title(number: u32) -> Label {
    let key = if number == 1 {
        "Version {number} (first kept)"
    } else {
        "Version {number}"
    };
    with(key, "number", number.to_string())
}

/// When a version was set aside.
fn change_label(revision: &Revision) -> Label {
    let key = match revision.kind {
        RevisionKind::Edited => "Edited {time}",
        RevisionKind::Deleted => "Deleted {time}",
    };
    with(key, "time", moment(revision.at))
}

/// "3:05".
fn duration(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// "1.2 MB".
fn bytes(size: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = size as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{size} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// What a version without text of its own was. A caption is not in it: it is
/// shown beside it.
fn summary(content: &Content) -> Label {
    match content {
        Content::Text { text } | Content::Interactive { text } => {
            Label::verbatim(text.lines().next().unwrap_or_default())
        }
        Content::Image { .. } => "Photo".into(),
        Content::Video { gif: true, .. } => "GIF".into(),
        Content::Video { note: true, .. } => "Video message".into(),
        Content::Video { .. } => "Video".into(),
        Content::Audio { voice, seconds, .. } => match (voice, seconds) {
            (true, Some(seconds)) => {
                with("Voice message ({duration})", "duration", duration(*seconds))
            }
            (true, None) => "Voice message".into(),
            (false, Some(seconds)) => with("Audio ({duration})", "duration", duration(*seconds)),
            (false, None) => "Audio".into(),
        },
        Content::Document { .. } => "Document".into(),
        Content::Sticker { .. } => "Sticker".into(),
        Content::StickerPack { name, .. } => with("Sticker pack: {name}", "name", name.as_str()),
        Content::Location {
            name: Some(name), ..
        } => with("Location: {name}", "name", name.as_str()),
        Content::Location { name: None, .. } => "Location".into(),
        Content::LiveLocation { ended: true, .. } => "Live location ended".into(),
        Content::LiveLocation { ended: false, .. } => "Live location".into(),
        Content::Contact { name, .. } => with("Contact: {name}", "name", name.as_str()),
        Content::Poll { question, .. } => with("Poll: {question}", "question", question.as_str()),
        Content::GroupInvitation { name, .. } => name
            .as_deref()
            .and_then(|name| name.lines().next())
            .map_or_else(|| "Invited".into(), Label::verbatim),
        // Never kept (`content::is_version`).
        _ => Label::verbatim(""),
    }
}

/// What stands for a message's media whose file was not kept: what it was, its
/// name and its size. `None` when it had no media.
fn not_downloaded(content: &Content) -> Option<Vec<Label>> {
    let size = media_size(content)?;
    let mut parts = vec![summary(content), "Media was not downloaded".into()];
    if let Content::Document {
        name: Some(name), ..
    } = content
        && !name.is_empty()
    {
        parts.push(Label::verbatim(name));
    }
    if let Some(size) = size.filter(|size| *size > 0) {
        parts.push(Label::verbatim(bytes(size)));
    }
    Some(parts)
}

#[cfg(test)]
mod tests;
