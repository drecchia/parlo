//! The trees: the held send's part of the card, the line above the message
//! box, the menu, the plugin's part of Settings, and the scenario editor.

use parlo_plugin_types::{
    Arg, ChatKind, Label, Menu, MenuItem, MomentStyle, Node, Span, Tone, When,
};

use crate::i18n::error_text;
use crate::records::Held;
use crate::report::{self, Report};
use crate::scenario::Failure;
use crate::{ChatScenario, EMPTY_SCENARIO, MAX_SCENARIO_CHARS, Mode, Settings, decisions};

pub(crate) const CHAT_MENU: &str = "chat-menu";

pub(crate) const EDIT_SCENARIO: &str = "edit-scenario";
pub(crate) const ASK_REMOVE: &str = "ask-remove";
pub(crate) const REMOVE: &str = "remove";
pub(crate) const SAVE: &str = "save";
pub(crate) const START_FROM_GLOBAL: &str = "start-from-global";
pub(crate) const CLOSE: &str = "close";
pub(crate) const KEEP_THRESHOLD: &str = "keep-threshold";
pub(crate) const REWRITE: &str = "rewrite";
pub(crate) const USE: &str = "use";
pub(crate) const DISCARD: &str = "discard";

/// The input with a scenario, in the dialog and in Settings.
pub(crate) const SCENARIO: &str = "scenario";
/// The setting that turns one chat on.
pub(crate) const GUARDED: &str = "guarded";

const SHIELD: &str = "shield";
const SHIELD_OFF: &str = "shield-off";
const ALERT: &str = "circle-alert";
const EXAMPLE: &str = "Formal, always friendly, no swearing";
/// A tree holds 32 KiB. Questions this long are far from what models write.
const MAX_SHOWN: usize = 16 * 1024;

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

fn span(text: Label, tone: Tone, strong: bool) -> Span {
    Span { text, tone, strong }
}

fn line(text: Label, tone: Tone) -> Node {
    Node::text(vec![span(text, tone, false)])
}

fn with_icon(node: Node, name: &str) -> Node {
    match node {
        Node::Text {
            spans, markup, tip, ..
        } => Node::Text {
            spans,
            markup,
            tip,
            icon: Some(name.to_owned()),
        },
        Node::Button {
            label,
            action,
            tone,
            tip,
            if_changed,
            menu_only,
            ..
        } => Node::Button {
            label,
            action,
            tone,
            tip,
            icon: Some(name.to_owned()),
            if_changed,
            menu_only,
        },
        other => other,
    }
}

fn with_tip(node: Node, text: Label) -> Node {
    match node {
        Node::Text {
            spans,
            markup,
            icon,
            ..
        } => Node::Text {
            spans,
            markup,
            tip: Some(text),
            icon,
        },
        Node::Button {
            label,
            action,
            tone,
            icon,
            if_changed,
            menu_only,
            ..
        } => Node::Button {
            label,
            action,
            tone,
            tip: Some(text),
            icon,
            if_changed,
            menu_only,
        },
        other => other,
    }
}

/// "context: cause".
fn because(context: &str, cause: Label) -> Label {
    Label::with(
        "{context}: {cause}",
        [
            ("context", Label::from(context).into()),
            ("cause", cause.into()),
        ],
    )
}

/// A blocked text's rewrite.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Rewrite {
    None,
    Asking,
    Ready(String),
    Failed(String),
}

/// Why a send is held, and what can be done about it here. Edit, Delete and
/// Send anyway are the host's.
pub(crate) fn ticket(held: &Held, rewrite: &Rewrite, mode: Mode) -> Node {
    let mut children = Vec::new();
    match (&held.error, &held.reason) {
        (Some(error), _) => {
            children.push(line(
                because("Not checked", error_text(error)),
                Tone::Neutral,
            ));
        }
        (None, Some(reason)) => match Report::parse(reason) {
            Some(report) => {
                failed_questions(&mut children, held, &report);
                children.push(judged_by(held));
            }
            // An earlier build's words, already in the reader's language.
            None => children.push(line(Label::verbatim(reason.as_str()), Tone::Neutral)),
        },
        (None, None) => {}
    }
    match rewrite {
        Rewrite::Asking => {
            children.push(Node::Progress {
                label: "Rewriting…".into(),
            });
            return stack(children);
        }
        Rewrite::Ready(text) => {
            children.push(Node::text(vec![span(
                "Suggestion".into(),
                Tone::Neutral,
                true,
            )]));
            children.push(line(Label::verbatim(text.as_str()), Tone::Neutral));
            children.push(row(vec![
                with_tip(
                    Node::button("Use suggestion".into(), USE, Tone::Accent),
                    "Puts it in the message box for you to send; it is checked again.".into(),
                ),
                Node::button("Discard".into(), DISCARD, Tone::Neutral),
            ]));
            return stack(children);
        }
        Rewrite::Failed(error) => {
            children.push(line(
                because("Could not rewrite", error_text(error)),
                Tone::Danger,
            ));
        }
        Rewrite::None => {}
    }
    if mode == Mode::BlockAndRewrite {
        children.push(Node::button("Rewrite".into(), REWRITE, Tone::Accent));
    }
    stack(children)
}

fn failed_questions(children: &mut Vec<Node>, held: &Held, report: &Report) {
    let lines = report::lines(report);
    if let Some(blocked_by) = lines.blocked_by {
        children.push(Node::text(vec![span(blocked_by, Tone::Danger, true)]));
    }
    for (check, (question, parts)) in report.failed().zip(lines.failed) {
        let mut spans = vec![span(question, Tone::Danger, true)];
        for (at, part) in parts.into_iter().enumerate() {
            let between = if at == 0 { ": " } else { " · " };
            spans.push(span(Label::verbatim(between), Tone::Neutral, false));
            spans.push(span(part, Tone::Neutral, false));
        }
        let node = with_icon(Node::text(spans), "circle-x");
        let asks = held
            .questions
            .as_ref()
            .and_then(|set| set.instructions(&check.question));
        children.push(match asks {
            Some(asks) => with_tip(node, Label::verbatim(asks)),
            None => node,
        });
    }
    if let Some(passed) = lines.passed {
        children.push(with_icon(line(passed, Tone::Neutral), "circle-check"));
    }
    if let Some(rule) = lines.rule {
        children.push(line(rule, Tone::Neutral));
    }
}

/// Which scenario judged it. It opens the chat's editor.
fn judged_by(held: &Held) -> Node {
    let button = |label: &str| Node::button(label.into(), EDIT_SCENARIO, Tone::Neutral);
    match &held.scenario {
        Some(own) => with_tip(
            button("Checked against this chat's scenario"),
            Label::verbatim(own.as_str()),
        ),
        None => button("Checked against the global scenario"),
    }
}

/// What a scenario's compilation is at.
#[derive(Clone, Copy, Debug)]
pub(crate) struct State<'a> {
    pub running: bool,
    /// The last one failed, for the scenario and classifier in force.
    pub failed: Option<&'a Failure>,
}

/// The line above the message box of a guarded chat, under the plugin's name.
/// It opens the editor.
pub(crate) fn composer(settings: &Settings, own: Option<&ChatScenario>, state: State<'_>) -> Node {
    let (text, tone, icon, tip): (&str, _, _, Label) = match own {
        None if settings.compiled.is_none() && settings.scenario.trim().is_empty() => {
            // On, and checking nothing: not left to Settings to say.
            const INACTIVE: &str = "Not compiled: the guard is inactive until you save a scenario.";
            (INACTIVE, Tone::Warning, SHIELD_OFF, INACTIVE.into())
        }
        None => (
            "Global scenario",
            Tone::Neutral,
            SHIELD,
            "The texts you send here are checked against the global scenario before they go out. Captions, files and voice messages are not checked. Click to give this chat a scenario of its own.".into(),
        ),
        Some(_) if state.running => (
            "Compiling this chat's scenario…",
            Tone::Neutral,
            SHIELD,
            "The texts you send here wait until this chat's scenario is compiled.".into(),
        ),
        Some(own) => match state.failed {
            Some(failed) => (
                "This chat's scenario did not compile",
                Tone::Danger,
                ALERT,
                because("Could not compile this chat's scenario", error_text(&failed.error)),
            ),
            None => (
                "This chat's scenario",
                Tone::Neutral,
                SHIELD,
                Label::with(
                    "{about}\n\n{scenario}",
                    [
                        (
                            "about",
                            Label::from("The texts you send here are checked against this chat's own scenario, not the global one. Captions, files and voice messages are not checked. Click to edit it.").into(),
                        ),
                        ("scenario", own.text.as_str().into()),
                    ],
                ),
            ),
        },
    };
    let button = Node::button(text.into(), EDIT_SCENARIO, tone);
    with_tip(with_icon(button, icon), tip)
}

pub(crate) fn chat_menu(own: bool) -> Menu {
    let item = |label: &str, action: &str, icon: &str| MenuItem::Action {
        label: label.into(),
        action: action.to_owned(),
        icon: Some(icon.to_owned()),
        when: None,
        checked: None,
    };
    let mut items = vec![MenuItem::Setting {
        setting: GUARDED.to_owned(),
    }];
    if own {
        items.push(item("Edit scenario…", EDIT_SCENARIO, "pencil"));
        items.push(item("Remove scenario…", ASK_REMOVE, "eraser"));
    } else {
        items.push(item("Set scenario…", EDIT_SCENARIO, "pencil"));
    }
    Menu {
        items: vec![MenuItem::Submenu {
            label: "Tone guard".into(),
            items,
            icon: Some(SHIELD.to_owned()),
            when: Some(When {
                setting: Some("enabled".to_owned()),
                chat_kinds: Some(vec![ChatKind::Direct, ChatKind::Group, ChatKind::Broadcast]),
                ..When::default()
            }),
        }],
    }
}

fn compiled_at(key: &str, seconds: i64) -> Label {
    let when = Arg::Moment {
        at: seconds.saturating_mul(1000),
        style: MomentStyle::Moment,
    };
    Label::with(key, [("when", when)])
}

fn input(value: &str, label: &str, placeholder: Label, lines: u32) -> Node {
    Node::Input {
        name: SCENARIO.to_owned(),
        label: label.into(),
        value: value.to_owned(),
        lines: Some(lines),
        max: Some(MAX_SCENARIO_CHARS as u32),
        placeholder: Some(placeholder),
        submit: Some(SAVE.to_owned()),
    }
}

/// `always`: an unchanged scenario saves too, to try again.
fn save_button(always: bool) -> Node {
    Node::Button {
        label: "Save".into(),
        action: SAVE.to_owned(),
        tone: Tone::Accent,
        tip: None,
        icon: None,
        if_changed: !always,
        menu_only: false,
    }
}

/// The plugin's part of Settings, under its declared settings.
pub(crate) fn settings(settings: &Settings, state: State<'_>) -> Node {
    let again = !state.running && !settings.up_to_date();
    let mut children = vec![
        input(
            &settings.scenario,
            "Communication scenario",
            EXAMPLE.into(),
            3,
        ),
        line(
            "How your messages must sound, in your own words, for example: formal, always friendly, no swearing. Saving turns it into the classifier's questions.".into(),
            Tone::Neutral,
        ),
        save_button(again && !settings.scenario.trim().is_empty()),
    ];
    children.extend(global_status(settings, state));
    if let Some(compiled) = &settings.compiled {
        children.push(questions(&compiled.questions));
    }
    if settings.threshold_stale() {
        children.push(line(
            "The classification model changed since this threshold was chosen: review it.".into(),
            Tone::Danger,
        ));
        children.push(Node::button(
            "Keep this threshold".into(),
            KEEP_THRESHOLD,
            Tone::Neutral,
        ));
    }
    stack(children)
}

fn questions(set: &decisions::Set) -> Node {
    let mut json = set.pretty();
    if json.len() > MAX_SHOWN {
        json.truncate(json.floor_char_boundary(MAX_SHOWN));
        json.push('…');
    }
    Node::Collapsible {
        label: "Show the compiled questions".into(),
        children: vec![
            line(
                "The questions the classifier answers for each message, and the answers that let it through. Read only.".into(),
                Tone::Neutral,
            ),
            line(Label::verbatim(json), Tone::Neutral),
        ],
    }
}

fn compiling() -> Node {
    Node::Progress {
        label: "Compiling…".into(),
    }
}

/// Why it failed, and what that means until it does not.
fn did_not_compile(error: &str, meanwhile: &str) -> Vec<Node> {
    vec![
        line(
            because("Compilation failed", error_text(error)),
            Tone::Danger,
        ),
        line(meanwhile.into(), Tone::Danger),
    ]
}

fn global_status(settings: &Settings, state: State<'_>) -> Vec<Node> {
    if state.running {
        return vec![compiling()];
    }
    let empty = settings.scenario.trim().is_empty();
    let error = match (state.failed, &settings.compiled) {
        (Some(failed), _) => Some(failed.error.as_str()),
        (None, Some(_)) if empty => Some(EMPTY_SCENARIO),
        _ => None,
    };
    if let Some(error) = error {
        let next = if settings.compiled.is_some() {
            "The previous questions stay in use."
        } else {
            "Texts sent in guarded chats are blocked until it compiles, or sent unchecked if they may be sent when the check fails. Save to try again."
        };
        return did_not_compile(error, next);
    }
    let text = match &settings.compiled {
        Some(compiled) if settings.up_to_date() => compiled_at("Compiled {when}", compiled.at),
        Some(compiled) => compiled_at(
            "Compiled {when} for an earlier scenario or model; save to compile again.",
            compiled.at,
        ),
        None if empty => "Not compiled: the guard is inactive until you save a scenario.".into(),
        None => "Not compiled yet: texts sent in guarded chats are held until it compiles. Save to compile now.".into(),
    };
    vec![line(text, Tone::Neutral)]
}

/// The editor of a chat's own scenario. `value` is what its field starts
/// with.
pub(crate) fn editor(
    name: &str,
    settings: &Settings,
    own: Option<&ChatScenario>,
    state: State<'_>,
    value: &str,
) -> Node {
    let global = settings.scenario.trim();
    let mut children = vec![
        Node::text(vec![span(Label::verbatim(name), Tone::Neutral, true)]),
        line(
            "How your messages to this chat should sound, in your own words. For this chat it replaces the global scenario in Settings.".into(),
            Tone::Neutral,
        ),
    ];
    if !(settings.enabled && settings.guarded) {
        children.push(with_icon(
            line(
                "The tone guard is off for this chat: the scenario applies once you turn it on."
                    .into(),
                Tone::Neutral,
            ),
            SHIELD_OFF,
        ));
        children.push(Node::Setting {
            key: GUARDED.to_owned(),
        });
    }
    children.push(input(
        value,
        "Tone guard scenario",
        if global.is_empty() {
            EXAMPLE.into()
        } else {
            Label::verbatim(global)
        },
        5,
    ));
    let mut buttons = Vec::new();
    match own {
        None if global.is_empty() => children.push(line(
            "Without one, this chat uses the global scenario.".into(),
            Tone::Neutral,
        )),
        None => {
            children.push(line(
                "Without one, this chat uses the global scenario, shown greyed out above.".into(),
                Tone::Neutral,
            ));
            if value.is_empty() {
                children.push(Node::button(
                    "Start from the global scenario".into(),
                    START_FROM_GLOBAL,
                    Tone::Neutral,
                ));
            }
        }
        Some(own) => {
            children.extend(chat_status(own, state));
            buttons.push(Node::button(
                "Remove scenario…".into(),
                ASK_REMOVE,
                Tone::Neutral,
            ));
        }
    }
    buttons.push(Node::button("Cancel".into(), CLOSE, Tone::Neutral));
    // A text taken from the global scenario is new here, though the field
    // starts with it.
    let retry = match own {
        Some(own) => !state.running && !own.up_to_date(settings),
        None => !value.is_empty(),
    };
    buttons.push(save_button(retry));
    children.push(row(buttons));
    stack(children)
}

fn chat_status(own: &ChatScenario, state: State<'_>) -> Vec<Node> {
    if state.running {
        return vec![compiling()];
    }
    if let Some(failed) = state.failed {
        return did_not_compile(
            &failed.error,
            "Until it compiles, the texts you send here are blocked, or sent unchecked if Settings says so. Save to try again.",
        );
    }
    let text = match &own.compiled {
        Some(compiled) => compiled_at("Compiled {when}", compiled.at),
        None => "Not compiled yet: the texts you send here wait for it.".into(),
    };
    vec![line(text, Tone::Neutral)]
}

/// Asks before a chat's scenario goes, showing it, since only the chat holds
/// the text.
pub(crate) fn confirm_remove(own: &str) -> Node {
    stack(vec![
        line(
            "This chat will use the global scenario again.".into(),
            Tone::Neutral,
        ),
        line(Label::verbatim(own), Tone::Neutral),
        row(vec![
            Node::button("Cancel".into(), CLOSE, Tone::Neutral),
            Node::button("Remove scenario".into(), REMOVE, Tone::Danger),
        ]),
    ])
}
