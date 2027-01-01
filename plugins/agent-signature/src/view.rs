//! What stands above the message box.

use parlo_plugin::types::{Label, Node, Span, Tone};

use crate::line::{Person, current};

/// Actions of the buttons.
pub const ANSWERS: &str = "answers:";
pub const SKIP: &str = "skip";
pub const KEEP: &str = "keep";

/// The same in every chat: who is answering, as the contact reads it.
pub fn who(people: &[Person], chosen: Option<&str>, format: &str) -> Node {
    if people.is_empty() {
        return text("No name is shown: add who answers in Settings.");
    }
    let line = current(people, chosen).and_then(|one| one.line(format));
    let buttons = people.iter().map(|one| {
        let action = format!("{ANSWERS}{}", one.id);
        Node::button(Label::verbatim(one.name.trim()), action, Tone::Neutral)
    });
    let Some(line) = line else {
        return column(vec![
            text("No name is shown: who is answering?"),
            row(buttons.collect()),
        ]);
    };
    let mut lines = vec![row(vec![
        text("Answering as"),
        Node::markup(line.text),
        Node::button("Next message without the name".into(), SKIP, Tone::Neutral),
    ])];
    if people.len() > 1 {
        lines.push(Node::Collapsible {
            label: "Someone else".into(),
            children: vec![row(buttons.collect())],
        });
    }
    column(lines)
}

/// In a Parlo that does not say who wrote a message, nor when.
pub fn unable() -> Node {
    text("No name is shown: this Parlo cannot tell who wrote a message. Update Parlo.")
}

/// In the chat where the next message goes without the name.
pub fn skipping() -> Node {
    row(vec![
        text("The next message goes without the name."),
        Node::button("Put the name back".into(), KEEP, Tone::Neutral),
    ])
}

fn text(text: &str) -> Node {
    Node::text(vec![Span {
        text: text.into(),
        tone: Tone::Secondary,
        strong: false,
        background: None,
        strike: false,
    }])
}

fn row(children: Vec<Node>) -> Node {
    Node::Stack {
        row: true,
        align: None,
        children,
    }
}

fn column(children: Vec<Node>) -> Node {
    Node::Stack {
        row: false,
        align: None,
        children,
    }
}
