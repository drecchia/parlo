//! What the bands and menus say and offer. Ported from
//! `src/ui/conversation/translation.rs` and `src/ui/settings/translation.rs`;
//! how they look is the host's.

use parlo_plugin_types::{Label, Menu, MenuItem, Node, Span, Tone, When};
use serde::{Deserialize, Serialize};

use super::i18n::{error_label, label};
use super::window::{Band, Outgoing, Status};
use super::{Answer, ChatLanguages, Usage, same_language};

pub(crate) const MESSAGE_BAND: &str = "message-band";
pub(crate) const MESSAGE_MENU: &str = "message-menu";
pub(crate) const CHAT_MENU: &str = "chat-menu";

/// The names of the menus' fields for any other language.
pub(crate) const TARGET: &str = "target";
pub(crate) const CONTACT: &str = "contact";
pub(crate) const MINE: &str = "mine";

const ICON: &str = "assets/languages.svg";

/// What a control asks for, as its opaque string carries it. A language that
/// is empty was typed in the menu's field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    /// Translates a message into `target`; `asked` in its menu.
    Translate { target: String, asked: bool },
    /// Hides a message's band until Parlo closes.
    Hide,
    /// Turns a chat's automatic translation on, with the contact's language.
    Contact { language: String },
    /// Our language in this chat.
    Mine { language: String },
    /// Turns a chat's automatic translation off.
    TurnOff,
    /// Sends the translation of the text waiting to go out.
    SendTranslated,
    /// Sends the text waiting to go out as it was typed.
    SendOriginal,
    /// Translates the text waiting to go out again.
    Retry,
    /// Asks both models a word.
    Test,
    /// Zeroes the usage counters.
    ResetUsage,
}

impl Action {
    /// The action of a string the host gave back; `None` for one of another
    /// version of the plugin.
    pub fn parse(action: &str) -> Option<Self> {
        serde_json::from_str(action).ok()
    }

    fn text(&self) -> String {
        serde_json::json!(self).to_string()
    }

    fn button(&self, text: &str, tone: Tone) -> Node {
        Node::Button {
            label: text.into(),
            action: self.text(),
            tone,
            tip: None,
            icon: None,
            if_changed: false,
            menu_only: false,
        }
    }

    fn item(&self, label: Label) -> MenuItem {
        MenuItem::Action {
            label,
            action: self.text(),
            icon: None,
            when: None,
            checked: None,
        }
    }
}

fn text(spans: Vec<Span>, icon: bool) -> Node {
    Node::Text {
        spans,
        markup: None,
        tip: None,
        icon: icon.then(|| ICON.to_owned()),
    }
}

/// A line in one tone, with the feature's icon when it heads what follows.
fn line(said: Label, tone: Tone, heads: bool) -> Node {
    let span = Span {
        text: said,
        tone,
        strong: heads,
    };
    text(vec![span], heads)
}

fn markup(text: &str) -> Node {
    Node::Text {
        spans: Vec::new(),
        markup: Some(text.to_owned()),
        tip: None,
        icon: None,
    }
}

fn stack(row: bool, children: Vec<Node>) -> Node {
    Node::Stack { row, children }
}

/// Draws nothing, over whatever was there.
pub fn nothing() -> Node {
    stack(false, Vec::new())
}

/// The band under a message, or `None` when it shows none: a text already
/// in our language, unless its translation was asked for.
pub fn band(band: &Band) -> Option<Node> {
    let title = |key| label(key, [("language", band.target.as_str().into())]);
    let mut children = match &band.status {
        Status::Pending => vec![Node::Progress {
            label: title("Translating to {language}…"),
        }],
        Status::Done(Answer::Text(translated)) => vec![
            line(title("Translated to {language}"), Tone::Neutral, true),
            markup(translated),
        ],
        Status::Done(Answer::Same) if band.asked => {
            vec![line(title("Already in {language}"), Tone::Neutral, true)]
        }
        Status::Done(Answer::Same) => return None,
        Status::Failed(error) => vec![
            line("Translation failed".into(), Tone::Danger, true),
            line(error_label(error), Tone::Danger, false),
            Action::Translate {
                target: band.target.clone(),
                asked: band.asked,
            }
            .button("Try again", Tone::Accent),
        ],
    };
    let mut hide = Action::Hide.button("Hide translation", Tone::Neutral);
    if let Node::Button { menu_only, .. } = &mut hide {
        *menu_only = true;
    }
    children.push(hide);
    Some(stack(false, children))
}

/// What stands with the text waiting to go out, in a line.
pub(crate) fn title(outgoing: &Outgoing) -> Label {
    let key = match &outgoing.status {
        Status::Pending => "Translating to {language}…",
        Status::Done(Answer::Text(_)) => "Translation to {language}, not sent yet",
        Status::Done(Answer::Same) => "Already in {language}, not sent yet",
        Status::Failed(_) => return "Translation failed, nothing was sent".into(),
    };
    label(key, [("language", outgoing.target.as_str().into())])
}

/// The text waiting to go out: while its translation is made, shown for
/// approval, or failed. Editing and deleting it are the card's.
///
/// The buttons keep their order and places in every state, in the last row: a
/// second click on one must never reach another that came in its place. One
/// that has nothing to do yet cannot be used, but holds its place.
pub fn composer_strip(outgoing: &Outgoing) -> Node {
    let said = |tone| line(title(outgoing), tone, true);
    let mut children = match &outgoing.status {
        Status::Pending => vec![Node::Progress {
            label: title(outgoing),
        }],
        Status::Done(Answer::Text(translated)) => vec![said(Tone::Accent), markup(translated)],
        Status::Done(Answer::Same) => vec![said(Tone::Accent)],
        Status::Failed(error) => vec![
            said(Tone::Danger),
            line(error_label(error), Tone::Neutral, false),
        ],
    };
    let mut translation = Action::SendTranslated.button("Send translation", Tone::Accent);
    if let Node::Button { if_changed, .. } = &mut translation {
        // There is no field to change, so this is never.
        *if_changed = !matches!(outgoing.status, Status::Done(Answer::Text(_)));
    }
    let mut buttons = vec![
        Action::SendOriginal.button("Send original", Tone::Neutral),
        translation,
    ];
    if matches!(outgoing.status, Status::Failed(_)) {
        buttons.push(Action::Retry.button("Try again", Tone::Accent));
    }
    children.push(stack(true, buttons));
    stack(false, children)
}

/// Above the message box of a chat that translates.
pub fn chat_line(languages: &ChatLanguages) -> Node {
    let said = label(
        "Automatic translation: you write in {mine}, they read {contact}",
        [
            ("mine", languages.mine.as_str().into()),
            ("contact", languages.contact.as_str().into()),
        ],
    );
    above_the_box(said, Tone::Neutral)
}

/// The same place, in a chat where it is on and cannot translate.
pub fn chat_problem(why: &str) -> Node {
    above_the_box(why.into(), Tone::Warning)
}

fn above_the_box(said: Label, tone: Tone) -> Node {
    let span = Span {
        text: said,
        tone,
        strong: false,
    };
    stack(
        true,
        vec![
            text(vec![span], true),
            Action::TurnOff.button("Turn off automatic translation", Tone::Neutral),
        ],
    )
}

/// In the dialog that makes a poll, in a chat that translates.
pub fn poll_note() -> Node {
    let said = "Polls are sent as written: automatic translation does not translate them.";
    let span = Span {
        text: said.into(),
        tone: Tone::Neutral,
        strong: false,
    };
    text(vec![span], true)
}

/// Under the plugin's settings.
pub fn usage(usage: Usage) -> Node {
    let said = label(
        "{calls} requests and {tokens} tokens so far.",
        [
            ("calls", usage.calls.to_string().into()),
            ("tokens", usage.tokens.to_string().into()),
        ],
    );
    stack(
        false,
        vec![
            line(said, Tone::Neutral, false),
            stack(
                true,
                vec![
                    Action::Test.button("Test connection", Tone::Accent),
                    Action::ResetUsage.button("Reset", Tone::Neutral),
                ],
            ),
        ],
    )
}

/// Language choices, then a field for any other. With `current`, a check
/// beside that one.
fn language_rows(
    choices: &[String],
    current: Option<&str>,
    field: &str,
    action: impl Fn(String) -> Action,
) -> Vec<MenuItem> {
    let mut rows: Vec<MenuItem> = choices
        .iter()
        .map(|language| {
            let mut row = action(language.clone()).item(Label::verbatim(language));
            if let MenuItem::Action { checked, .. } = &mut row {
                *checked = current.map(|current| same_language(current, language));
            }
            row
        })
        .collect();
    rows.push(MenuItem::Input {
        input: field.to_owned(),
        label: "Other language…".into(),
        action: action(String::new()).text(),
    });
    rows
}

fn submenu(label: Label, items: Vec<MenuItem>, when: Option<When>) -> MenuItem {
    MenuItem::Submenu {
        label,
        items,
        icon: Some(ICON.to_owned()),
        when,
    }
}

fn enabled() -> When {
    When {
        setting: Some("enabled".to_owned()),
        ..When::default()
    }
}

/// "Translate", to our language first or any other.
pub fn message_menu(choices: &[String]) -> Menu {
    let when = When {
        has_text: Some(true),
        ..enabled()
    };
    let rows = language_rows(choices, None, TARGET, |target| Action::Translate {
        target,
        asked: true,
    });
    Menu {
        items: vec![submenu("Translate".into(), rows, Some(when))],
    }
}

/// "Automatic translation": the contact's language turns it on; once on, our
/// language (`mine`) and a way to turn it off.
pub fn chat_menu(choices: &[String], current: &ChatLanguages, mine: &str) -> Menu {
    let mut items = Vec::new();
    if current.on {
        items.push(Action::TurnOff.item("Turn off".into()));
        items.push(submenu(
            label("My language: {language}", [("language", mine.into())]),
            language_rows(choices, Some(mine), MINE, |language| Action::Mine {
                language,
            }),
            None,
        ));
    }
    items.push(MenuItem::Heading {
        heading: "The contact writes in".into(),
    });
    let contact = if current.on { &current.contact } else { "" };
    items.extend(language_rows(choices, Some(contact), CONTACT, |language| {
        Action::Contact { language }
    }));
    Menu {
        items: vec![submenu(
            "Automatic translation".into(),
            items,
            Some(enabled()),
        )],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::tests::shown;

    /// A tree as a reader of Portuguese sees it: its lines, then its
    /// buttons with what each asks for.
    fn read(node: &Node) -> (Vec<String>, Vec<(String, Action)>) {
        let (mut lines, mut buttons) = (Vec::new(), Vec::new());
        match node {
            Node::Stack { children, .. } => {
                for (more, controls) in children.iter().map(read) {
                    lines.extend(more);
                    buttons.extend(controls);
                }
            }
            Node::Text { spans, markup, .. } => {
                let spans = spans.iter().map(|span| shown(&span.text));
                lines.push(spans.chain(markup.clone()).collect());
            }
            Node::Progress { label } => lines.push(format!("({})", shown(label))),
            // Not in the band, only in the message's menu.
            Node::Button {
                menu_only: true, ..
            } => {}
            Node::Button { label, action, .. } => {
                buttons.push((shown(label), Action::parse(action).expect("its own")));
            }
            other => panic!("not drawn by this plugin: {other:?}"),
        }
        (lines, buttons)
    }

    fn band_of(status: Status, asked: bool) -> Option<Node> {
        band(&Band {
            target: "English".into(),
            source: String::new(),
            status,
            asked,
        })
    }

    #[test]
    fn a_band_says_where_the_translation_stands() {
        let lines = |status, asked| band_of(status, asked).map(|node| read(&node).0);
        assert_eq!(
            lines(Status::Pending, false),
            Some(vec!["(Traduzindo para English…)".into()])
        );
        assert_eq!(
            lines(Status::Done(Answer::Text("*hi* {x}".into())), false),
            Some(vec!["Traduzido para English".into(), "*hi* {x}".into()])
        );
        // Nothing to show under a message already in our language, unless
        // its translation was asked for.
        assert_eq!(lines(Status::Done(Answer::Same), false), None);
        assert_eq!(
            lines(Status::Done(Answer::Same), true),
            Some(vec!["Já está em English".into()])
        );
    }

    #[test]
    fn a_failed_band_says_why_and_tries_again_the_same_way() {
        for asked in [true, false] {
            let node = band_of(Status::Failed(crate::provider::NO_KEY.into()), asked);
            let (lines, buttons) = read(&node.expect("shown"));
            assert_eq!(
                lines,
                [
                    "A tradução falhou",
                    "Nenhuma chave de API salva para este provedor. \
                     Adicione-a em Configurações > Provedores."
                ]
            );
            assert_eq!(
                buttons,
                [(
                    "Tentar de novo".into(),
                    Action::Translate {
                        target: "English".into(),
                        asked
                    }
                )]
            );
        }
    }

    /// The strip's lines, then its buttons in their places, those that can be
    /// used in brackets.
    fn strip(status: Status) -> (Vec<String>, Vec<String>) {
        let node = composer_strip(&Outgoing {
            ticket: "t".into(),
            serial: 1,
            original: "olá".into(),
            mentions: Vec::new(),
            target: "English".into(),
            status,
        });
        let Node::Stack { children, .. } = &node else {
            panic!("a stack")
        };
        let Some(Node::Stack {
            row: true,
            children: buttons,
        }) = children.last()
        else {
            panic!("the buttons are the last row")
        };
        let places = buttons.iter().map(|button| match button {
            Node::Button {
                label,
                if_changed: true,
                ..
            } => shown(label),
            Node::Button { label, .. } => format!("[{}]", shown(label)),
            other => panic!("not a button: {other:?}"),
        });
        (read(&node).0, places.collect())
    }

    #[test]
    fn text_waiting_to_go_out_offers_what_can_be_done_with_it() {
        let (lines, buttons) = strip(Status::Pending);
        assert_eq!(lines, ["(Traduzindo para English…)"]);
        assert_eq!(buttons, ["[Enviar original]", "Enviar tradução"]);

        let (lines, buttons) = strip(Status::Done(Answer::Text("hello".into())));
        assert_eq!(lines, ["Tradução para English, ainda não enviada", "hello"]);
        assert_eq!(buttons, ["[Enviar original]", "[Enviar tradução]"]);

        let (lines, buttons) = strip(Status::Done(Answer::Same));
        assert_eq!(lines, ["Já está em English, ainda não enviado"]);
        assert_eq!(buttons, ["[Enviar original]", "Enviar tradução"]);

        let (lines, buttons) = strip(Status::Failed(crate::RATE_LIMITED.into()));
        assert_eq!(
            lines,
            [
                "A tradução falhou, nada foi enviado",
                "O provedor está limitando os pedidos (HTTP 429). Tente de novo mais tarde."
            ]
        );
        assert_eq!(
            buttons,
            ["[Enviar original]", "Enviar tradução", "[Tentar de novo]"]
        );
    }

    #[test]
    fn no_button_of_a_held_text_comes_in_the_place_of_another() {
        let mut places: Vec<String> = Vec::new();
        for status in [
            Status::Failed("down".into()),
            Status::Pending,
            Status::Done(Answer::Same),
            Status::Done(Answer::Text("hello".into())),
        ] {
            for (place, button) in strip(status).1.into_iter().enumerate() {
                let button = button.trim_matches(['[', ']']).to_owned();
                match places.get(place) {
                    Some(there) => assert_eq!(*there, button, "place {place}"),
                    None => places.push(button),
                }
            }
        }
        assert_eq!(places.len(), 3);
    }

    #[test]
    fn the_lines_of_the_feature_read_in_portuguese() {
        let languages = ChatLanguages {
            on: true,
            contact: "English".into(),
            mine: "Portuguese".into(),
        };
        let (lines, buttons) = read(&chat_line(&languages));
        assert_eq!(
            lines,
            ["Tradução automática: você escreve em Portuguese, o contato lê em English"]
        );
        assert_eq!(buttons[0].1, Action::TurnOff);
        assert!(read(&poll_note()).0[0].starts_with("Enquetes são enviadas"));
        let (lines, _) = read(&usage(Usage {
            calls: 128,
            tokens: 41_920,
        }));
        assert_eq!(lines, ["128 pedidos e 41920 tokens até agora."]);
    }

    /// A menu's rows, those inside a submenu after its name.
    fn rows(items: &[MenuItem]) -> Vec<String> {
        let mut rows = Vec::new();
        for item in items {
            match item {
                MenuItem::Submenu { label, items, .. } => {
                    rows.push(format!("{} >", shown(label)));
                    rows.extend(self::rows(items));
                }
                MenuItem::Action { label, checked, .. } => {
                    let mark = if *checked == Some(true) { "* " } else { "" };
                    rows.push(format!("{mark}{}", shown(label)));
                }
                MenuItem::Input { label, .. } => rows.push(format!("[{}]", shown(label))),
                MenuItem::Heading { heading } => rows.push(format!("# {}", shown(heading))),
                MenuItem::Setting { .. } => panic!("no settings here"),
            }
        }
        rows
    }

    #[test]
    fn a_chats_menu_marks_its_languages_once_it_translates() {
        let choices = ["Portuguese".to_owned(), "English".to_owned()];
        let mut chat = ChatLanguages {
            on: false,
            contact: "english".into(),
            mine: String::new(),
        };
        let menu = |chat: &ChatLanguages| rows(&chat_menu(&choices, chat, "Portuguese").items);
        assert_eq!(
            menu(&chat),
            [
                "Tradução automática >",
                "# O contato escreve em",
                "Portuguese",
                "English",
                "[Outro idioma…]"
            ]
        );
        chat.on = true;
        assert_eq!(
            menu(&chat),
            [
                "Tradução automática >",
                "Desligar",
                "Meu idioma: Portuguese >",
                "* Portuguese",
                "English",
                "[Outro idioma…]",
                "# O contato escreve em",
                "Portuguese",
                "* English",
                "[Outro idioma…]"
            ]
        );
    }

    #[test]
    fn an_action_of_another_version_is_ignored() {
        for action in ["", "retry", "{\"dance\":1}"] {
            assert_eq!(Action::parse(action), None, "{action:?}");
        }
    }
}
