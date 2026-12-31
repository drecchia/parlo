//! What the bubbles, marks, rows and menus say and offer. Ported from
//! `src/ui/tool_mentions.rs` and `src/ui/external_tools.rs`; how they look is
//! the host's, which also frames a bubble with "Only you see this".

use parlo_plugin_types::{
    Accepts, Align, Badge, Destination, Destinations, Item, Label, MentionItem, Mentions, Menu,
    MenuItem, Node, Prompt, Span, Tone, Tree,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::external_tools::{MEDIA_LIMIT, PROMPT_LIMIT, Tool, ToolKind};
use crate::texts;
use crate::tool_mentions::{Note, NoteKind, QueryState, answers};

const ICON: &str = "external-link";
/// The most of an answer drawn when the whole of it does not fit, in bytes.
/// Copy and Approve still give all of it.
const CUT: usize = 24 * 1024;

/// What a button of a bubble asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Action {
    Copy,
    /// Puts the answer in the message box, to be read and sent by hand.
    Approve,
    Replace,
    Append,
    CancelApprove,
    Delete,
}

impl Action {
    /// The action of a string the host gave back; `None` for one of another
    /// version of the plugin.
    pub fn parse(action: &str) -> Option<Self> {
        serde_json::from_value(Value::String(action.to_owned())).ok()
    }

    fn button(self, text: &str) -> Node {
        let action = json!(self).as_str().unwrap_or_default().to_owned();
        Node::button(text.into(), action, Tone::Accent)
    }
}

fn span(text: Label, tone: Tone, strong: bool) -> Span {
    Span {
        text,
        tone,
        strong,
        background: None,
        strike: false,
    }
}

fn small(text: Label, tone: Tone, strong: bool, icon: Option<&str>) -> Node {
    Node::Text {
        spans: vec![span(text, tone, strong)],
        markup: None,
        tip: None,
        icon: icon.map(str::to_owned),
        small: true,
    }
}

fn stack(row: bool, align: Option<Align>, children: Vec<Node>) -> Node {
    Node::Stack {
        row,
        align,
        children,
    }
}

/// What a query's bubble says about its state.
fn state_label(state: &QueryState) -> Label {
    match state {
        QueryState::Waiting => "Waiting for the answer…".into(),
        QueryState::Answered => "Answered".into(),
        QueryState::NoAnswer => texts::NO_ANSWER.into(),
        QueryState::Failed { reason } => reason.clone(),
        QueryState::Interrupted => texts::CLOSED_IN_TIME.into(),
    }
}

/// The words of a bubble: its heading, its text, and a last line with
/// whether it tells a problem.
type Words<'a> = (Label, Option<&'a str>, Option<(Label, bool)>);

fn words(note: &Note) -> Option<Words<'_>> {
    let tool = || ("tool", note.tool.as_str().into());
    let about = |key: &str, sender: &str| Label::with(key, [tool(), ("sender", sender.into())]);
    let unanswered = |sender| about("@{tool} did not answer {sender}'s mention", sender);
    Some(match &note.kind {
        NoteKind::Query { text, state } => (
            Label::verbatim(format!("@{}", note.tool)),
            Some(text),
            Some((
                state_label(state),
                matches!(state, QueryState::Failed { .. }),
            )),
        ),
        NoteKind::Answer { text, .. } => {
            (Label::with("@{tool} answered", [tool()]), Some(text), None)
        }
        NoteKind::ForwardInterrupted => (
            Label::verbatim(format!("@{}", note.tool)),
            None,
            Some((
                "Parlo closed before the answer came. The tool may have the messages you \
                 forwarded; they were not sent again."
                    .into(),
                true,
            )),
        ),
        NoteKind::AutoFailed { sender, reason } => (
            unanswered(sender),
            None,
            Some((
                Label::with(
                    "Nothing was sent. {reason}",
                    [("reason", reason.clone().into())],
                ),
                true,
            )),
        ),
        NoteKind::AutoUnsure { sender } => (
            about("@{tool} answered {sender}'s mention", sender),
            None,
            Some((
                "The reply may not have arrived. It is not sent again.".into(),
                true,
            )),
        ),
        NoteKind::AutoLimited { sender } => (
            unanswered(sender),
            None,
            Some((
                "Nothing was sent: the tool reached its limit of automatic answers in this \
                 chat for the hour."
                    .into(),
                true,
            )),
        ),
        NoteKind::AutoSent { .. } => return None,
    })
}

/// A local bubble: our question on the right, everything from the tool on the
/// left. `approving`: the message box has text, and the user says what happens
/// to it. `cut`: only the beginning of a long text.
pub(crate) fn bubble(note: &Note, approving: bool, cut: bool) -> Option<Node> {
    let (heading, body, detail) = words(note)?;
    let mut children = vec![small(heading, Tone::Accent, true, Some(ICON))];
    if let Some(body) = body {
        let shown = if cut {
            &body[..body.floor_char_boundary(CUT)]
        } else {
            body
        };
        let text = if shown.len() < body.len() {
            format!("{shown}…")
        } else {
            shown.to_owned()
        };
        children.push(Node::text(vec![span(
            Label::verbatim(text),
            Tone::Neutral,
            false,
        )]));
    }
    if let Some((detail, problem)) = detail {
        let tone = if problem { Tone::Danger } else { Tone::Neutral };
        children.push(small(detail, tone, false, None));
    }
    let buttons = if approving {
        children.push(small(texts::BOX_IN_USE.into(), Tone::Neutral, false, None));
        vec![
            Action::Replace.button("Replace"),
            Action::Append.button("Add to the end"),
            Action::CancelApprove.button("Cancel"),
        ]
    } else if matches!(note.kind, NoteKind::Answer { .. }) {
        vec![
            Action::Copy.button("Copy"),
            Action::Approve.button("Approve"),
            Action::Delete.button("Delete"),
        ]
    } else {
        vec![Action::Delete.button("Delete")]
    };
    children.push(stack(true, None, buttons));
    let ours = matches!(note.kind, NoteKind::Query { .. });
    let align = if ours { Align::End } else { Align::Start };
    Some(stack(false, Some(align), children))
}

/// Under a message a tool sent by itself.
pub(crate) fn auto_sent_mark(tool: &str) -> Node {
    let mark = small(texts::auto_sent(tool), Tone::Neutral, false, None);
    stack(false, Some(Align::End), vec![mark])
}

/// The tools of the Forward dialog; nothing without any.
pub(crate) fn destinations(tools: &[Item<Tool>]) -> Option<Tree> {
    let row = |tool: &Item<Tool>| {
        let name = tool.fields.name();
        // A bot gets only the paths.
        let limited = tool.fields.kind == ToolKind::Webhook;
        Destination {
            id: tool.id.clone(),
            section: Some("Tools".into()),
            label: Some(Label::verbatim(name)),
            note: Some(tool.fields.kind.label().into()),
            icon: Some(ICON.to_owned()),
            prompt: Some(Prompt {
                label: "Prompt (optional)".into(),
                max: PROMPT_LIMIT as u32,
            }),
            accepts: limited.then(|| Accepts {
                max_bytes: Some(MEDIA_LIMIT),
                ..Accepts::default()
            }),
            otherwise: limited.then(|| texts::large_media(name)),
            ..Destination::default()
        }
    };
    let usable = tools.iter().filter(|tool| tool.fields.usable());
    let rows: Vec<_> = usable.map(row).collect();
    (!rows.is_empty()).then_some(Tree::Destinations(Destinations { rows }))
}

/// The tools that `@` names in a message box, and in a contact's message.
pub(crate) fn mentions(tools: &[Item<Tool>]) -> Option<Tree> {
    let usable = tools.iter().filter(|tool| tool.fields.usable());
    let items: Vec<_> = usable
        .map(|tool| MentionItem {
            id: tool.id.clone(),
            name: tool.fields.name().to_owned(),
            contacts: answers(tool),
        })
        .collect();
    (!items.is_empty()).then(|| {
        Tree::Mentions(Mentions {
            trigger: "@".to_owned(),
            section: "Tools".into(),
            note: "Asks in private".into(),
            items,
            line: "→ @{name} · Asks the tool here; nothing is sent to the chat".into(),
        })
    })
}

/// The menu of every chat: the tools its people may ask, drawn by the host
/// from the setting.
pub(crate) fn chat_menu() -> Tree {
    Tree::Menu(Menu {
        items: vec![MenuItem::Setting {
            setting: "allowed".to_owned(),
        }],
    })
}

/// The mark of a chat that may ask at least one tool.
pub(crate) fn badge() -> Tree {
    Tree::Badge(Badge {
        icon: ICON.to_owned(),
        tip: texts::ALLOWED_HINT.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::external_tools::tolerant;
    use crate::texts::tests::{dito, said};

    fn labels(node: &Node, found: &mut Vec<Label>) {
        match node {
            Node::Stack { children, .. } => children.iter().for_each(|node| labels(node, found)),
            Node::Text { spans, .. } => found.extend(spans.iter().map(|span| span.text.clone())),
            Node::Button { label, .. } => found.push(label.clone()),
            _ => panic!("another component"),
        }
    }

    fn note(kind: NoteKind) -> Note {
        Note {
            at: 1,
            tool: "Bot".into(),
            kind,
        }
    }

    #[test]
    fn every_bubble_reads_in_portuguese_and_can_be_deleted() {
        let sender = || "Ada".to_owned();
        let query = |state| NoteKind::Query {
            text: "@Bot oi".into(),
            state,
        };
        let answer = NoteKind::Answer {
            text: "olá".into(),
            query: String::new(),
        };
        let failed = |reason| NoteKind::AutoFailed {
            sender: sender(),
            reason,
        };
        for (kind, heading, last) in [
            (query(QueryState::Waiting), "@Bot", "Aguardando a resposta…"),
            (query(QueryState::Answered), "@Bot", "Respondida"),
            (query(QueryState::NoAnswer), "@Bot", "Sem resposta"),
            (
                query(QueryState::Interrupted),
                "@Bot",
                "Sem resposta: o Parlo fechou antes de ela chegar",
            ),
            (
                query(QueryState::Failed {
                    reason: texts::http_status("Bot", 500),
                }),
                "@Bot",
                "Bot respondeu com HTTP 500",
            ),
            (answer.clone(), "@Bot respondeu", "olá"),
            (
                failed(texts::NO_ANSWER.into()),
                "@Bot não respondeu à menção de Ada",
                "Nada foi enviado. Sem resposta",
            ),
        ] {
            let mut found = Vec::new();
            labels(&bubble(&note(kind), false, false).unwrap(), &mut found);
            let found: Vec<_> = found.iter().map(dito).collect();
            assert_eq!(found[0], heading);
            assert!(found.contains(&last.to_owned()), "{found:?}");
            assert_eq!(found.last().unwrap(), "Apagar");
        }
        for kind in [
            NoteKind::ForwardInterrupted,
            NoteKind::AutoUnsure { sender: sender() },
            NoteKind::AutoLimited { sender: sender() },
        ] {
            let mut found = Vec::new();
            labels(&bubble(&note(kind), false, false).unwrap(), &mut found);
            for label in &found[1..] {
                assert_ne!(dito(label), said(label));
            }
        }
        let mut found = Vec::new();
        labels(&bubble(&note(answer), true, false).unwrap(), &mut found);
        let found: Vec<_> = found.iter().skip(2).map(dito).collect();
        assert_eq!(
            found,
            [
                "A caixa de mensagem já tem texto.",
                "Substituir",
                "Acrescentar ao final",
                "Cancelar"
            ]
        );
    }

    #[test]
    fn an_answer_that_does_not_fit_is_drawn_in_part() {
        let long = note(NoteKind::Answer {
            text: "é".repeat(CUT),
            query: String::new(),
        });
        let size = |cut| json!(bubble(&long, false, cut)).to_string().len();
        assert!(size(false) > 2 * CUT);
        assert!(size(true) < CUT + 2048);
    }

    #[test]
    fn only_usable_tools_are_offered_and_only_a_webhook_limits_the_media() {
        let tools = tolerant(json!([
            {"id": "a", "name": " CRM ", "url": {"secret": "set"}, "answer": false},
            {"id": "b", "name": "Bot", "kind": "orca", "bot": "b"},
            {"id": "c", "name": "No address"},
        ]));
        let rows = json!(destinations(&tools));
        let rows = rows["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["label"], json!({"verbatim": "CRM"}));
        assert_eq!(rows[0]["accepts"], json!({"max-bytes": MEDIA_LIMIT}));
        assert_eq!(rows[1]["note"], "Orca bot");
        assert!(rows[1].get("accepts").is_none());
        let named = json!(mentions(&tools));
        assert_eq!(
            named["items"],
            json!([
                {"id": "a", "name": "CRM", "contacts": false},
                {"id": "b", "name": "Bot", "contacts": true},
            ])
        );
        assert!(destinations(&tools[2..]).is_none() && mentions(&tools[2..]).is_none());
    }

    #[test]
    fn what_a_button_carries_is_read_back() {
        for action in [Action::Copy, Action::CancelApprove, Action::Delete] {
            let Node::Button { action: text, .. } = action.button("x") else {
                panic!("a button");
            };
            assert_eq!(Action::parse(&text), Some(action));
        }
        assert_eq!(Action::parse("fly"), None);
    }
}
