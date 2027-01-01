//! The notes of a chat, and what is done with them. Nothing here calls Parlo.

use std::cmp::Reverse;

use parlo_plugin::types::{Content, Message};
use serde::{Deserialize, Serialize};

/// Characters of a note, which its field does not go over.
pub const LONGEST: u32 = 2_000;
/// Characters of a quote.
const QUOTED: usize = 140;
/// Notes of a chat, and bytes of them as they are sent to Parlo. A request
/// holds 64 KiB, and the notes of two chats that become one have to fit.
const MOST: usize = 200;
const ROOM: usize = 30_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: u32,
    /// What the button carried that made it: see [`Notebook::written`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
    /// When it was made, in Unix milliseconds.
    pub at: i64,
    /// May be empty only when there is a quote.
    pub text: String,
    #[serde(default)]
    pub pinned: bool,
    /// The id of the message it is about.
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub quote: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Notebook {
    /// The id of the next note. None is used twice.
    pub next: u32,
    /// How many were written in the field for a new one. Its name and its
    /// button carry this number, so that it starts empty after each and a click
    /// that comes twice is known by it and its text.
    #[serde(default)]
    pub written: u32,
    /// It has more notes, which are damaged. Never stored.
    #[serde(skip)]
    pub partly: bool,
    pub notes: Vec<Note>,
}

impl Notebook {
    /// As it is stored. Text that cannot be read is an error, never an empty
    /// notebook, which would then be written over it.
    pub fn read(stored: &str) -> serde_json::Result<Self> {
        serde_json::from_str(stored)
    }

    pub fn write(&self) -> String {
        serde_json::to_string(self).expect("a notebook is JSON")
    }

    /// Whether it may be written in place of `before`. What takes something
    /// away always may, and pins count for nothing.
    pub fn fits(&self, before: &Self) -> bool {
        let size = |book: &Self| {
            let mut book = book.clone();
            book.notes.iter_mut().for_each(|note| note.pinned = false);
            serde_json::json!(book.write()).to_string().len()
        };
        let (new, old) = (size(self), size(before));
        (self.notes.len() <= MOST || self.notes.len() <= before.notes.len())
            && (new <= ROOM || new <= old)
    }

    /// Makes a note, unless the same click made it already or there is no text.
    /// An old number with another text is a new note: the dialog was not drawn
    /// again after the first one, and the user went on typing.
    pub fn add(&mut self, number: u32, at: i64, text: &str) {
        let text = text.trim();
        let made = |note: &Note| note.number == Some(number) && note.text == text;
        if !text.is_empty() && !self.notes.iter().any(made) {
            self.written = self.written.max(number + 1);
            self.push(Note {
                number: Some(number),
                at,
                text: text.to_owned(),
                ..Note::default()
            });
        }
    }

    /// The note about a message, made if there is none.
    pub fn about(&mut self, message: &str, at: i64, quote: String) -> u32 {
        let of_it = |note: &&Note| note.message.as_deref() == Some(message);
        if let Some(note) = self.notes.iter().find(of_it) {
            return note.id;
        }
        self.push(Note {
            at,
            message: Some(message.to_owned()),
            quote: Some(quote),
            ..Note::default()
        })
    }

    /// Changes the text, and answers whether it did. A note of nothing but text
    /// cannot become empty: removing is another button.
    pub fn edit(&mut self, id: u32, text: &str) -> bool {
        let text = text.trim();
        let Some(note) = self.note(id) else {
            return false;
        };
        let may = !text.is_empty() || note.quote.is_some();
        if may {
            text.clone_into(&mut note.text);
        }
        may
    }

    pub fn pin(&mut self, id: u32, pinned: bool) {
        if let Some(note) = self.note(id) {
            note.pinned = pinned;
        }
    }

    /// The note that is no longer there, if it was.
    pub fn remove(&mut self, id: u32) -> Option<Note> {
        let at = self.notes.iter().position(|note| note.id == id)?;
        Some(self.notes.remove(at))
    }

    /// Takes in the notes of a chat that turned out to be this one. Those that
    /// are here already stay as they are, so it can be done again.
    pub fn absorb(&mut self, other: Self) {
        for note in other.notes {
            let same = |own: &Note| {
                (own.at, &own.text, &own.message) == (note.at, &note.text, &note.message)
            };
            if !self.notes.iter().any(same) {
                // The numbers of the other chat's field mean nothing here.
                self.push(Note {
                    number: None,
                    ..note
                });
            }
        }
    }

    /// Pinned ones first, then the newest.
    pub fn sorted(&self) -> Vec<&Note> {
        let mut notes: Vec<&Note> = self.notes.iter().collect();
        notes.sort_by_key(|note| Reverse((note.pinned, note.at, note.id)));
        notes
    }

    fn note(&mut self, id: u32) -> Option<&mut Note> {
        self.notes.iter_mut().find(|note| note.id == id)
    }

    fn push(&mut self, note: Note) -> u32 {
        let id = self.next;
        self.next += 1;
        self.notes.push(Note { id, ..note });
        id
    }
}

/// A chat with its name, for a search.
pub struct Named {
    pub name: String,
    pub book: Notebook,
}

/// A note a search found.
pub struct Hit<'a> {
    /// Which of the chats: two can have the same name.
    chat: usize,
    pub name: &'a str,
    pub note: &'a Note,
}

/// The notes that have `query` in them, in their quote or in the name of their
/// chat, the newest first. All of them for an empty one.
pub fn find<'a>(books: &'a [Named], query: &str) -> Vec<Hit<'a>> {
    let query = query.trim().to_lowercase();
    let has = |text: &str| text.to_lowercase().contains(&query);
    let mut found = Vec::new();
    for (chat, Named { name, book }) in books.iter().enumerate() {
        let all = has(name);
        let notes = book.notes.iter();
        let notes =
            notes.filter(|note| all || has(&note.text) || note.quote.as_deref().is_some_and(has));
        found.extend(notes.map(|note| Hit { chat, name, note }));
    }
    found.sort_by_key(|hit| Reverse(hit.note.at));
    found
}

/// What [`find`] found, as Markdown: a heading for each chat and an item for
/// each note, with its quote.
pub fn markdown(found: &[Hit<'_>]) -> String {
    let mut chats: Vec<(&str, usize)> = Vec::new();
    for hit in found {
        if !chats.contains(&(hit.name, hit.chat)) {
            chats.push((hit.name, hit.chat));
        }
    }
    chats.sort_by_key(|(name, _)| *name);
    let mut text = String::new();
    for (name, chat) in chats {
        text.push_str(&format!("# {name}\n\n"));
        for Hit { note, .. } in found.iter().filter(|hit| hit.chat == chat) {
            let quote = note.quote.iter().map(|quote| format!("> {quote}"));
            let lines = note.text.lines().map(str::to_owned).chain(quote);
            for (number, line) in lines.enumerate() {
                let margin = if number == 0 { "- " } else { "  " };
                text.push_str(format!("{margin}{line}").trim_end());
                text.push('\n');
            }
        }
        text.push('\n');
    }
    text
}

/// A short quote of a message, on one line; empty when it has no words, or is
/// to be seen only once.
pub fn quote(message: &Message) -> String {
    if message.details.view_once {
        return String::new();
    }
    let words = match &message.content {
        Content::Text { text } | Content::Interactive { text } => text,
        Content::Image { caption, .. } | Content::Video { caption, .. } => {
            caption.as_deref().unwrap_or_default()
        }
        Content::Document { caption, name, .. } => {
            let caption = caption.as_ref().filter(|caption| !caption.is_empty());
            caption.or(name.as_ref()).map_or("", String::as_str)
        }
        Content::Poll { question, .. } => question,
        Content::Contact { name, .. } => name,
        Content::Location { name, address, .. } => name
            .as_ref()
            .or(address.as_ref())
            .map_or("", String::as_str),
        _ => "",
    };
    let line = words.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(QUOTED) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use parlo_plugin::types::MessageRef;
    use serde_json::json;

    use super::*;

    fn book(texts: &[&str]) -> Notebook {
        let mut book = Notebook::default();
        for (at, text) in (1..).zip(texts) {
            book.add(book.written, at, text);
        }
        book
    }

    fn texts(book: &Notebook) -> Vec<&str> {
        book.sorted()
            .iter()
            .map(|note| note.text.as_str())
            .collect()
    }

    fn message(content: serde_json::Value, view_once: bool) -> Message {
        let message = MessageRef {
            account: "1".into(),
            chat: "a".into(),
            id: "m".into(),
        };
        serde_json::from_value(json!({
            "ref": message, "content": content, "from-me": false, "view-once": view_once,
        }))
        .unwrap()
    }

    #[test]
    fn a_click_that_comes_twice_makes_one_note() {
        let mut book = Notebook::default();
        book.add(0, 1, " Call after lunch \n");
        book.add(0, 2, "Call after lunch");
        assert_eq!(texts(&book), ["Call after lunch"]);
        book.add(1, 4, " \n ");
        assert_eq!(book.notes.len(), 1);
        // The user went on typing in the field of the first one.
        book.add(0, 4, "Call after lunch, not on Fridays");
        book.add(0, 4, "Call after lunch, not on Fridays");
        assert_eq!((book.notes.len(), book.written), (2, 1));
        book.remove(1);
        // A note about a message leaves what is being written in the field.
        book.about("m1", 5, "Hi".into());
        assert_eq!((book.written, book.next), (1, 3));
        book.add(1, 6, "Renewal");
        // No id is used again.
        book.remove(3);
        book.add(2, 7, "Renewal");
        assert_eq!(book.notes.last().unwrap().id, 4);
    }

    #[test]
    fn a_message_has_one_note() {
        let mut book = book(&["Other"]);
        let first = book.about("m1", 5, "Hi".into());
        book.edit(first, "Ask again");
        assert_eq!(book.about("m1", 6, "Hi".into()), first);
        assert_eq!(book.notes.len(), 2);
        assert_eq!(book.notes[1].text, "Ask again");
    }

    #[test]
    fn only_a_note_with_a_quote_can_be_without_text() {
        let mut book = book(&["Plain"]);
        let linked = book.about("m1", 5, String::new());
        book.edit(linked, "Something");
        assert!(book.edit(linked, ""));
        assert!(!book.edit(0, "  "));
        assert_eq!(texts(&book), ["", "Plain"]);
    }

    #[test]
    fn pinned_notes_come_first_and_then_the_newest() {
        let mut book = book(&["One", "Two", "Three"]);
        book.pin(0, true);
        book.pin(0, true);
        assert_eq!(texts(&book), ["One", "Three", "Two"]);
        book.pin(0, false);
        assert_eq!(texts(&book), ["Three", "Two", "One"]);
        // What is not there any more changes nothing.
        book.pin(9, true);
        assert!(!book.edit(9, "x"));
        assert_eq!(book.remove(9), None);
        assert_eq!(book.notes.len(), 3);
    }

    #[test]
    fn two_chats_that_become_one_lose_no_note_and_repeat_none() {
        let mut number = book(&["Renewal"]);
        let mut privacy = Notebook::default();
        privacy.add(0, 7, "Prefers mornings");
        privacy.pin(0, true);
        number.absorb(privacy.clone());
        number.absorb(privacy);
        assert_eq!(texts(&number), ["Prefers mornings", "Renewal"]);
        let ids: Vec<u32> = number.notes.iter().map(|note| note.id).collect();
        assert_eq!((ids, number.next), (vec![0, 1], 2));
    }

    #[test]
    fn a_full_notebook_takes_no_more_and_can_still_shrink() {
        let long = "á".repeat(LONGEST as usize);
        let mut full = Notebook::default();
        loop {
            let mut next = full.clone();
            next.add(next.written, 1, &long);
            if !next.fits(&full) {
                break;
            }
            full = next;
        }
        assert_eq!(full.notes.len(), 7);
        let mut many = Notebook::default();
        for _ in 0..MOST {
            many.add(many.written, 1, "a");
        }
        assert!(many.fits(&Notebook::default()));
        let mut more = many.clone();
        more.add(more.written, 1, "a");
        assert!(!more.fits(&many));

        // Two full ones become one that is over, and fits in a request.
        let mut both = full.clone();
        let mut other = Notebook::default();
        for at in 2..9 {
            other.add(other.written, at, &long);
        }
        both.absorb(other);
        assert_eq!(both.notes.len(), 14);
        assert!(json!(both.write()).to_string().len() < 62_000);
        let mut unpinned = both.clone();
        both.pin(0, true);
        unpinned.pin(0, false);
        assert!(unpinned.fits(&both) && both.fits(&unpinned));
        let mut less = both.clone();
        less.remove(0);
        assert!(less.fits(&both));
        let mut more = both.clone();
        more.add(more.written, 3, "a");
        assert!(!more.fits(&both));
    }

    #[test]
    fn what_is_stored_comes_back_and_damage_is_no_empty_notebook() {
        let mut book = book(&["Line one\n\"two\""]);
        book.about("m1", 5, "Hi".into());
        assert_eq!(Notebook::read(&book.write()).unwrap(), book);
        for damaged in ["", "{", "[]", r#"{"notes":[]}"#] {
            assert!(Notebook::read(damaged).is_err(), "{damaged:?}");
        }
        // A later version may say more.
        let later = r#"{"next":1,"notes":[{"id":0,"at":1,"text":"a","color":"red"}],"x":1}"#;
        assert_eq!(Notebook::read(later).unwrap().notes[0].text, "a");
    }

    #[test]
    fn a_search_looks_at_the_note_its_quote_and_the_chat() {
        let mut ana = book(&["Prefers MORNINGS", "Renewal in June"]);
        ana.about("m1", 9, "See you at the café".into());
        let books = [
            Named {
                name: "Ana".into(),
                book: ana,
            },
            Named {
                name: "José".into(),
                book: book(&["Renewal refused"]),
            },
        ];
        let found = |query: &str| {
            let found = find(&books, query).into_iter();
            found
                .map(|hit| format!("{}:{}", hit.name, hit.note.id))
                .collect::<Vec<_>>()
        };
        assert_eq!(found("mornings"), ["Ana:0"]);
        assert_eq!(found("CAFÉ"), ["Ana:2"]);
        assert_eq!(found(" josé "), ["José:0"]);
        assert_eq!(found("renewal"), ["Ana:1", "José:0"]);
        assert_eq!(found(""), ["Ana:2", "Ana:1", "Ana:0", "José:0"]);
        assert!(found("invoice").is_empty());
    }

    #[test]
    fn markdown_has_every_line_under_the_name_of_its_chat() {
        let mut zoe = book(&["First\n\nlast"]);
        let linked = zoe.about("m1", 5, "Hi".into());
        zoe.edit(linked, "Answer her");
        zoe.about("m2", 6, "Bye".into());
        let books = [
            Named {
                name: "Zoe".into(),
                book: zoe,
            },
            Named {
                name: "Ana".into(),
                book: book(&["Renewal"]),
            },
        ];
        assert_eq!(
            markdown(&find(&books, "")),
            "# Ana\n\n- Renewal\n\n# Zoe\n\n- > Bye\n- Answer her\n  > Hi\n- First\n\n  last\n\n"
        );
    }

    #[test]
    fn a_quote_is_short_and_on_one_line() {
        let of = |content| quote(&message(content, false));
        assert_eq!(
            of(json!({"kind": "text", "text": "Hi\n  there "})),
            "Hi there"
        );
        let long = of(json!({"kind": "text", "text": "é".repeat(QUOTED + 1)}));
        assert_eq!(long, format!("{}…", "é".repeat(QUOTED)));
        let exact = "é".repeat(QUOTED);
        assert_eq!(of(json!({"kind": "text", "text": exact})), exact);
        let file = json!({"kind": "document", "name": "offer.pdf", "caption": ""});
        assert_eq!(of(file), "offer.pdf");
        assert_eq!(of(json!({"kind": "image", "caption": "Menu"})), "Menu");
        for silent in [
            json!({"kind": "audio"}),
            json!({"kind": "revoked"}),
            json!({"kind": "hologram"}),
        ] {
            assert_eq!(of(silent), "");
        }
        let once = message(json!({"kind": "image", "caption": "Secret"}), true);
        assert_eq!(quote(&once), "");
    }
}
