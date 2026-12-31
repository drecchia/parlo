//! The band under a voice message and the two menus.

use parlo_plugin_types::{Label, Menu, MenuItem, Node, Span, Tone, When};

use crate::text;

pub const MESSAGE_BAND: &str = "message-band";
pub const MESSAGE_MENU: &str = "message-menu";
pub const CHAT_MENU: &str = "chat-menu";

/// The one action, of the menu's item and of the band's "Try again".
pub const TRANSCRIBE: &str = "transcribe";

/// Settings, as `parlo-plugin.toml` declares them.
pub const PROVIDER: &str = "provider";
pub const MODEL: &str = "model";
pub const AUTO: &str = "auto";

pub fn message_menu() -> Menu {
    Menu {
        items: vec![MenuItem::Action {
            label: text::TRANSCRIBE.into(),
            action: TRANSCRIBE.to_owned(),
            icon: Some("captions".to_owned()),
            checked: None,
            when: Some(When {
                setting: Some(PROVIDER.to_owned()),
                kinds: Some(vec!["audio".to_owned()]),
                ..When::default()
            }),
        }],
    }
}

pub fn chat_menu() -> Menu {
    Menu {
        items: vec![MenuItem::Setting {
            setting: AUTO.to_owned(),
        }],
    }
}

/// The first `shown` bytes of the transcript, or a little less, and a line
/// that says so when that is not all of it.
pub fn transcript(whole: &str, shown: usize) -> Node {
    let part = &whole[..whole.floor_char_boundary(shown)];
    let cut = part.len() < whole.len();
    let mut children = vec![Node::markup(if cut {
        format!("{}…", part.trim_end())
    } else {
        part.to_owned()
    })];
    if cut {
        children.push(line(text::CUT.into(), Tone::Neutral, false));
    }
    band(children)
}

pub fn under_way() -> Node {
    band(vec![Node::Progress {
        label: text::UNDER_WAY.into(),
    }])
}

pub fn failed(reason: Label) -> Node {
    band(vec![
        line(reason, Tone::Danger, false),
        Node::button(text::TRY_AGAIN.into(), TRANSCRIBE, Tone::Accent),
    ])
}

fn band(mut children: Vec<Node>) -> Node {
    children.insert(0, line(text::TITLE.into(), Tone::Accent, true));
    Node::Stack {
        align: None,
        row: false,
        children,
    }
}

fn line(text: Label, tone: Tone, strong: bool) -> Node {
    Node::text(vec![Span {
        text,
        tone,
        strong,
        background: None,
        strike: false,
    }])
}
