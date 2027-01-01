//! What the user sees: the dialog, the mark under a message and the one of a
//! chat.

use parlo_plugin::types::{Arg, Badge, Label, MomentStyle, Node, Span, Tone};

use crate::notes::{Hit, LONGEST, Note, Notebook};

pub const UNREADABLE: &str = "The notes of this chat cannot be read, so nothing is changed here. Opening Parlo again may help.";
pub const DAMAGED: &str = "The notes of this chat are damaged. Opening Parlo again will not help, and nothing is changed here. To be rid of them, delete the chat, or remove the plugin with the notes of every chat.";

/// The most a search shows.
const SHOWN: usize = 50;
/// The name of the field of a search.
pub const SEARCH: &str = "search";

/// The names of the field of a new note and of one that is edited. Parlo keeps
/// what was typed in a field by its name, also while it is not drawn.
pub fn new_field(number: u32) -> String {
    format!("new-{number}")
}

pub fn field(id: u32) -> String {
    format!("note-{id}")
}

/// What is being done with one of the notes of a chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doing {
    Nothing,
    Editing(u32),
    /// Asks once more before it goes.
    Removing(u32),
}

/// The notes of a chat. While one is being changed the others have no buttons,
/// so a click cannot drop what is typed.
pub fn notebook(book: &Notebook, doing: Doing) -> Node {
    let mut children = vec![line(
        "Only you see these notes. They stay on this computer.",
        Tone::Secondary,
    )];
    if book.partly {
        let text = "Other notes of this chat are damaged and not shown. Opening Parlo again will not help. They stay until you delete the chat, or remove the plugin with the notes of every chat.";
        children.push(line(text, Tone::Warning));
    }
    if doing == Doing::Nothing {
        let add = format!("add:{}", book.written);
        children.extend([
            input(
                new_field(book.written),
                "New note, up to {max} characters",
                String::new(),
                &add,
            ),
            button("Add note", add, Tone::Accent, true),
            input(
                SEARCH.into(),
                "Search the notes of all chats",
                String::new(),
                SEARCH,
            ),
            button("Search", SEARCH.into(), Tone::Neutral, false),
        ]);
    }
    let notes = book.sorted().into_iter();
    children.push(Node::List {
        items: notes.map(|note| item(note, doing)).collect(),
        empty: "No notes in this chat yet".into(),
    });
    column(children)
}

fn item(note: &Note, doing: Doing) -> Node {
    let id = note.id;
    let mut children = Vec::new();
    children.extend(note.quote.as_deref().map(quoted));
    if doing == Doing::Editing(id) {
        let save = format!("save:{id}");
        children.extend([
            input(
                field(id),
                "Your note, up to {max} characters",
                note.text.clone(),
                &save,
            ),
            row(vec![
                button("Save", save, Tone::Accent, true),
                button("Back", "list".into(), Tone::Neutral, false),
            ]),
        ]);
        return column(children);
    }
    children.extend(body(note));
    let when = Label::with("{at}", [("at", moment(note.at))]);
    let when = match note.pinned {
        true => Label::with("Pinned · {at}", [("at", moment(note.at))]),
        false => when,
    };
    children.push(line(when, Tone::Secondary));
    if doing == Doing::Removing(id) {
        children.extend([
            line("Remove this note? It cannot be undone.", Tone::Danger),
            row(vec![
                button(
                    "Remove for good",
                    format!("erase:{id}"),
                    Tone::Danger,
                    false,
                ),
                button("Keep it", "list".into(), Tone::Neutral, false),
            ]),
        ]);
    } else if doing == Doing::Nothing {
        let (label, pin) = match note.pinned {
            true => ("Unpin", "unpin"),
            false => ("Pin", "pin"),
        };
        children.push(row(vec![
            button("Edit", format!("edit:{id}"), Tone::Neutral, false),
            button(label, format!("{pin}:{id}"), Tone::Neutral, false),
            button("Remove", format!("remove:{id}"), Tone::Neutral, false),
        ]));
    }
    column(children)
}

/// What a search found, each with the name of its chat. The notes of `skipped`
/// chats could not be read.
pub fn found(query: &str, notes: &[Hit<'_>], skipped: usize) -> Node {
    let mut buttons = vec![button("Search", SEARCH.into(), Tone::Accent, false)];
    if !notes.is_empty() {
        buttons.push(button(
            "Copy as Markdown",
            "copy".into(),
            Tone::Neutral,
            false,
        ));
    }
    buttons.push(button(
        "Back to this chat",
        "list".into(),
        Tone::Neutral,
        false,
    ));
    let mut children = vec![
        input(
            SEARCH.into(),
            "Search the notes of all chats",
            query.to_owned(),
            SEARCH,
        ),
        row(buttons),
    ];
    if notes.len() > SHOWN {
        let text = "Only the {shown} newest of {count} are shown. Search for more words to see the others.";
        let args = [
            ("shown", SHOWN.to_string().into()),
            ("count", notes.len().to_string().into()),
        ];
        children.push(line(Label::with(text, args), Tone::Warning));
    }
    if skipped > 0 {
        let text = "Chats with notes that cannot be read: {count}";
        let text = Label::with(text, [("count", skipped.to_string().into())]);
        children.push(line(text, Tone::Warning));
    }
    let items = notes.iter().take(SHOWN).map(|Hit { name, note, .. }| {
        let head = Label::with(
            "{chat} · {at}",
            [("chat", (*name).into()), ("at", moment(note.at))],
        );
        let mut children = vec![line(head, Tone::Secondary)];
        children.extend(note.quote.as_deref().map(quoted));
        children.extend(body(note));
        column(children)
    });
    children.push(Node::List {
        items: items.collect(),
        empty: "No notes found".into(),
    });
    column(children)
}

/// In place of the notes of a chat that cannot be read.
pub fn unreadable(why: &str) -> Node {
    line(why, Tone::Warning)
}

/// Under a message that has a note.
pub fn mark() -> Node {
    Node::Text {
        spans: vec![span("In your notes", Tone::Secondary)],
        markup: None,
        tip: None,
        icon: Some("assets/notebook-pen.svg".to_owned()),
        small: true,
    }
}

/// On a chat that has notes. Only Parlo's own icons can stand there.
pub fn badge() -> Badge {
    Badge {
        icon: "pen".to_owned(),
        tip: "You have notes about this chat".into(),
    }
}

/// The user's words, as they are. Not marked up: a tree takes only so many
/// links.
fn body(note: &Note) -> Option<Node> {
    (!note.text.is_empty()).then(|| line(Label::verbatim(&note.text), Tone::Neutral))
}

fn quoted(quote: &str) -> Node {
    let text = match quote {
        "" => "About a message without text".into(),
        quote => Label::with("About “{quote}”", [("quote", quote.into())]),
    };
    line(text, Tone::Secondary)
}

fn moment(at: i64) -> Arg {
    Arg::Moment {
        at,
        style: MomentStyle::Moment,
    }
}

fn span(text: impl Into<Label>, tone: Tone) -> Span {
    Span {
        text: text.into(),
        tone,
        strong: false,
        background: None,
        strike: false,
    }
}

fn line(text: impl Into<Label>, tone: Tone) -> Node {
    Node::text(vec![span(text, tone)])
}

fn input(name: String, label: &str, value: String, submit: &str) -> Node {
    let is_note = name != SEARCH;
    // Parlo cuts what goes over it without a word.
    let label = match is_note {
        true => Label::with(label, [("max", LONGEST.to_string().into())]),
        false => label.into(),
    };
    Node::Input {
        name,
        label,
        value,
        lines: is_note.then_some(3),
        max: Some(if is_note { LONGEST } else { 100 }),
        placeholder: (!is_note).then(|| "Empty shows all of them".into()),
        submit: Some(submit.to_owned()),
    }
}

fn button(label: &str, action: String, tone: Tone, if_changed: bool) -> Node {
    Node::Button {
        label: label.into(),
        action,
        tone,
        tip: None,
        icon: None,
        if_changed,
        menu_only: false,
    }
}

fn row(children: Vec<Node>) -> Node {
    stack(children, true)
}

fn column(children: Vec<Node>) -> Node {
    stack(children, false)
}

fn stack(children: Vec<Node>, row: bool) -> Node {
    Node::Stack {
        row,
        align: None,
        children,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::notes::{Named, find};

    /// Parlo's limits for a dialog.
    const NODES: usize = 5_000;
    const BYTES: usize = 512 * 1024;

    fn nodes(node: &Node) -> usize {
        1 + match node {
            Node::Stack { children, .. }
            | Node::List {
                items: children, ..
            } => children.iter().map(nodes).sum(),
            _ => 0,
        }
    }

    fn actions(node: &Node) -> Vec<String> {
        match node {
            Node::Stack { children, .. }
            | Node::List {
                items: children, ..
            } => children.iter().flat_map(actions).collect(),
            Node::Button { action, .. } => vec![action.clone()],
            _ => Vec::new(),
        }
    }

    fn book(notes: usize, text: &str) -> Notebook {
        let notes = (0..notes as u32).map(|id| Note {
            id,
            number: Some(id),
            at: 1_800_000_000_000,
            text: text.to_owned(),
            pinned: true,
            message: Some("3EB0123456789ABCDEF0".to_owned()),
            quote: Some("Hi".to_owned()),
        });
        let notes: Vec<Note> = notes.collect();
        Notebook {
            next: notes.len() as u32,
            written: 0,
            partly: false,
            notes,
        }
    }

    #[test]
    fn the_fullest_dialogs_are_within_parlos_limits() {
        // Two full chats that became one: the most notes, and the longest.
        for book in [book(400, "a"), book(30, &"😀".repeat(LONGEST as usize))] {
            let tree = notebook(&book, Doing::Nothing);
            assert!(nodes(&tree) <= NODES, "{}", nodes(&tree));
            let bytes = serde_json::to_string(&tree).unwrap().len();
            assert!(bytes <= BYTES, "{bytes}");
        }
        let book = book(500, &"😀".repeat(LONGEST as usize));
        let named = [Named {
            name: "Ana".into(),
            book,
        }];
        let bytes = serde_json::to_string(&found("a", &find(&named, ""), 1))
            .unwrap()
            .len();
        assert!(bytes <= BYTES, "{bytes}");
    }

    #[test]
    fn while_a_note_is_changed_the_others_have_no_buttons() {
        let book = book(3, "a");
        let ways = |doing| actions(&notebook(&book, doing));
        assert_eq!(ways(Doing::Editing(1)), ["save:1", "list"]);
        assert_eq!(ways(Doing::Removing(1)), ["erase:1", "list"]);
        assert_eq!(ways(Doing::Nothing).len(), 2 + 3 * 3);
    }

    #[test]
    fn every_text_has_a_translation() {
        fn collect(value: &Value, texts: &mut Vec<String>) {
            match value {
                Value::Object(fields) => {
                    for (name, value) in fields {
                        let is_text = ["label", "text", "key", "empty", "placeholder", "tip"]
                            .contains(&name.as_str());
                        match value {
                            Value::String(text) if is_text => texts.push(text.clone()),
                            value => collect(value, texts),
                        }
                    }
                }
                Value::Array(items) => items.iter().for_each(|item| collect(item, texts)),
                _ => {}
            }
        }
        let mut pinned = book(60, "a");
        pinned.notes[0].pinned = false;
        pinned.notes[0].quote = Some(String::new());
        let named = [Named {
            name: "Ana".into(),
            book: pinned.clone(),
        }];
        let empty = Notebook::default();
        let partly = Notebook {
            partly: true,
            ..Notebook::default()
        };
        let trees = [
            notebook(&pinned, Doing::Nothing),
            notebook(&pinned, Doing::Editing(1)),
            notebook(&pinned, Doing::Removing(1)),
            notebook(&empty, Doing::Nothing),
            found("a", &find(&named, ""), 1),
            found("a", &[], 0),
            notebook(&partly, Doing::Nothing),
            unreadable(UNREADABLE),
            unreadable(DAMAGED),
            mark(),
        ];
        let mut texts = crate::TEXTS.map(str::to_owned).to_vec();
        collect(&serde_json::to_value(trees).unwrap(), &mut texts);
        collect(&serde_json::to_value(badge()).unwrap(), &mut texts);
        let known: Value = serde_json::from_str(include_str!("../i18n/pt-BR.json")).unwrap();
        for text in texts {
            assert!(known[&text].is_string(), "{text:?} has no translation");
        }
    }
}
