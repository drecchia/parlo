//! What the user sees, as trees, and the words of it. They are the keys of
//! `i18n/`. The model's own words are `verbatim`: never translated, and never
//! read as markup.

use parlo_plugin::types::{Error, Label, Menu, MenuItem, Node, Span, Tone, When, code};

use crate::answer::Explanation;
use crate::ask::Level;

/// Followed by `/` and the level, as [`COPY`] is.
pub const EXPLAIN: &str = "explain";
/// Followed by `/`, the level, `/` and the turn of the answer it was drawn for.
pub const AGAIN: &str = "again";
pub const COPY: &str = "copy";
pub const HIDE: &str = "hide";
/// Takes a failure away, and nothing under it.
pub const DISMISS: &str = "dismiss";

/// Why there is no explanation.
pub const NO_TEXT: &str = "This message has no text to explain.";
pub const NO_TRANSCRIPT: &str = "This audio has no transcription to explain. Transcribe it first, with the plugin Transcription for example.";
pub const TOO_LONG: &str = "The message is too long to explain (over 12000 characters).";
pub const CHANGED: &str = "The message changed while it was being explained.";
pub const NO_PROVIDER: &str = "Choose a provider for Explain in Settings.";
pub const UNREADABLE: &str = "The provider's answer was not understood.";
const UNKNOWN: &str = "This provider was removed. Choose another in Settings.";
const NO_KEY: &str = "No API key is saved for this provider. Add it in Settings > Providers.";
const KEY_ELSEWHERE: &str = "The provider's endpoint changed after its API key was saved. Enter the key again in Settings > Providers.";
const LOCKED: &str = "Could not read the OS keyring. Unlock it and try again.";
const LIMITED: &str = "The provider is limiting requests. Try again later.";
const HTTP: &str = "The provider answered HTTP {code}.";
const UNREACHED: &str = "The provider did not answer in time, or could not be reached.";
const OTHER: &str = "Something went wrong in Parlo.";

/// The level used last comes first. An audio has a menu that says what it
/// needs, since Parlo cannot tell there whether it has a transcription.
pub fn menu(first: Level) -> Menu {
    let others = Level::ALL.into_iter().filter(|level| *level != first);
    let levels: Vec<_> = std::iter::once(first)
        .chain(others)
        .map(|level| MenuItem::action(pick(level).into(), with_level(EXPLAIN, level)))
        .collect();
    let mut voice = vec![MenuItem::Heading {
        heading: "Only once the audio is transcribed".into(),
    }];
    voice.extend(levels.iter().cloned());
    let submenu = |items, when| MenuItem::Submenu {
        label: "Explain".into(),
        items,
        icon: None,
        when: Some(when),
    };
    Menu {
        items: vec![
            submenu(
                levels,
                When {
                    has_text: Some(true),
                    ..When::default()
                },
            ),
            submenu(
                voice,
                When {
                    kinds: Some(vec!["audio".to_owned()]),
                    ..When::default()
                },
            ),
        ],
    }
}

pub fn explaining() -> Node {
    Node::Progress {
        label: "Explaining…".into(),
    }
}

/// `again` is the turn of the answer that was to be replaced, if any.
pub fn failed(level: Level, again: Option<u32>, why: Label) -> Node {
    let again = match again {
        Some(turn) => another(level, turn),
        None => with_level(EXPLAIN, level),
    };
    stack(vec![
        line(why, Tone::Warning),
        row(vec![
            Node::button("Try again".into(), again, Tone::Accent),
            Node::button("Hide".into(), DISMISS, Tone::Neutral),
        ]),
    ])
}

pub fn explained(level: Level, found: &Explanation) -> Node {
    let mut children = vec![
        line(title(level).into(), Tone::Secondary),
        line(Label::verbatim(&found.text), Tone::Neutral),
    ];
    if !found.terms.is_empty() {
        children.push(line("Difficult words".into(), Tone::Secondary));
    }
    for term in &found.terms {
        children.push(Node::text(vec![
            span(Label::verbatim(&term.term), Tone::Neutral, true),
            span(
                Label::verbatim(format!(": {}", term.meaning)),
                Tone::Neutral,
                false,
            ),
        ]));
    }
    // What the reader should know before they trust it, the worst first.
    if !found.missing.is_empty() {
        let numbers = found.missing.join(", ").into();
        let text = Label::with(
            "These numbers of the message were not found in the explanation: {numbers}. Others may be wrong too: check all of them in the message itself.",
            [("numbers", numbers)],
        );
        children.push(line(text, Tone::Warning));
    }
    if found.cut {
        let text = "The explanation was too long, and its end is not shown.";
        children.push(line(text.into(), Tone::Warning));
    }
    let added = match found.added {
        Some(true) => {
            Some("Something here is not in the message: it was added to help you understand.")
        }
        Some(false) => None,
        None => {
            Some("The model did not say whether it added something that is not in the message.")
        }
    };
    // Always there: a message can talk the model into another subject.
    let professional = if found.sensitive {
        "This does not replace the advice of a professional."
    } else {
        "On health, law or money, this does not replace the advice of a professional."
    };
    let remarks = added.into_iter().chain([professional]);
    children.extend(remarks.map(|remark| line(remark.into(), Tone::Secondary)));
    children.push(row(vec![
        Node::button(
            "Copy explanation".into(),
            with_level(COPY, level),
            Tone::Neutral,
        ),
        explain_again(level, found.turn),
        hide(),
    ]));
    stack(children)
}

/// What to tell of an error, whose own message is for the log.
pub fn why(error: &Error) -> Label {
    let detail = error.detail.as_ref();
    let status = detail.and_then(|detail| detail.get("status")?.as_u64());
    match (error.code.as_str(), status) {
        (code::PROVIDER_UNKNOWN, _) => UNKNOWN.into(),
        (code::NO_KEY, _) => NO_KEY.into(),
        (code::KEY_OTHER_ORIGIN, _) => KEY_ELSEWHERE.into(),
        (code::KEYRING_UNAVAILABLE, _) => LOCKED.into(),
        (code::RATE_LIMITED, _) => LIMITED.into(),
        (_, Some(status)) => Label::with(HTTP, [("code", status.to_string().into())]),
        (code::UNAVAILABLE, _) => UNREACHED.into(),
        (code::FAILED, _) => UNREADABLE.into(),
        _ => OTHER.into(),
    }
}

fn pick(level: Level) -> &'static str {
    match level {
        Level::Child => "For a child",
        Level::Adult => "For an adult new to the subject",
        Level::Expert => "Short summary for someone who knows the subject",
    }
}

fn title(level: Level) -> &'static str {
    match level {
        Level::Child => "Explained for a child",
        Level::Adult => "Explained for an adult new to the subject",
        Level::Expert => "Summarized for someone who knows the subject",
    }
}

fn with_level(action: &str, level: Level) -> String {
    format!("{action}/{}", level.name())
}

fn another(level: Level, turn: u32) -> String {
    format!("{}/{turn}", with_level(AGAIN, level))
}

/// What costs again, unlike the menu.
fn explain_again(level: Level, turn: u32) -> Node {
    Node::Button {
        label: "Explain again (new request)".into(),
        action: another(level, turn),
        tone: Tone::Neutral,
        tip: Some(
            "Asks the provider once more, which may charge for it, and replaces this explanation."
                .into(),
        ),
        icon: None,
        if_changed: false,
        menu_only: false,
    }
}

fn hide() -> Node {
    Node::Button {
        label: "Hide".into(),
        action: HIDE.to_owned(),
        tone: Tone::Neutral,
        tip: Some("To see an explanation again, pick its level in the menu. The provider is not asked again.".into()),
        icon: None,
        if_changed: false,
        menu_only: false,
    }
}

fn line(text: Label, tone: Tone) -> Node {
    Node::text(vec![span(text, tone, false)])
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

fn stack(children: Vec<Node>) -> Node {
    Node::Stack {
        row: false,
        align: None,
        children,
    }
}

fn row(children: Vec<Node>) -> Node {
    Node::Stack {
        row: true,
        align: None,
        children,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::answer;
    use serde_json::{Value, json};

    fn labels(items: &[MenuItem]) -> Vec<Value> {
        items
            .iter()
            .map(|item| json!(item)["label"].clone())
            .collect()
    }

    #[test]
    fn the_level_used_last_comes_first_in_both_menus() {
        for first in Level::ALL {
            let menu = menu(first);
            let [
                MenuItem::Submenu { items: text, .. },
                MenuItem::Submenu { items: voice, .. },
            ] = menu.items.as_slice()
            else {
                panic!("two menus")
            };
            assert_eq!(labels(text)[0], pick(first));
            assert_eq!(text.len(), 3);
            assert!(matches!(voice[0], MenuItem::Heading { .. }));
            assert_eq!(voice[1..], text[..]);
        }
    }

    fn shown(answer: Value) -> String {
        let found = answer::read(&answer.to_string(), "", String::new()).unwrap();
        json!(explained(Level::Child, &found)).to_string()
    }

    /// The model may say so or not: the words are the plugin's.
    #[test]
    fn the_professional_is_always_named() {
        for (subject, sure) in [
            ("health", true),
            ("law", true),
            ("money", true),
            ("other", false),
            ("anything", false),
        ] {
            let tree = shown(json!({"explanation": "a", "subject": subject}));
            assert_eq!(tree.contains("This does not replace"), sure, "{subject}");
            assert_eq!(tree.contains("On health, law or money"), !sure, "{subject}");
        }
    }

    /// Parlo refuses a stored tree over 32 KiB, or of more than 64 parts.
    #[test]
    fn the_longest_answer_still_fits() {
        let long = "😀".repeat(20_000);
        let terms = vec![json!({"term": long, "meaning": long}); 50];
        let numbers: String = (0..50).map(|n| format!("{n}{} ", "9".repeat(99))).collect();
        let answer = json!({"explanation": long, "terms": terms}).to_string();
        let found = answer::read(&answer, &numbers, String::new()).unwrap();
        let tree = json!(explained(Level::Expert, &found)).to_string();
        assert!(tree.len() < 32 * 1024, "{}", tree.len());
        assert!(tree.matches("\"type\"").count() <= 64);
    }

    /// The model's words come as they are, never as markup or as a key.
    #[test]
    fn markup_of_the_model_is_plain_text() {
        let tree = shown(json!({"explanation": "*Hide* https://x.com"}));
        assert!(tree.contains(r#"{"verbatim":"*Hide* https://x.com"}"#));
        assert!(!tree.contains("markup"));
    }

    #[test]
    fn a_failure_says_which_one_it_was() {
        let mut error = Error::new(code::UNAVAILABLE, "");
        assert_eq!(why(&error), UNREACHED.into());
        error.detail = Some(json!({"status": 503}));
        assert!(json!(why(&error)).to_string().contains("503"));
        error.code = code::RATE_LIMITED.to_owned();
        assert_eq!(why(&error), LIMITED.into());
        assert_eq!(why(&Error::new("new-code", "")), OTHER.into());
    }

    /// Each text of the code has its translation; `parlo plugin validate`
    /// looks only at those of the manifest.
    #[test]
    fn every_text_is_translated() {
        let words: Value = serde_json::from_str(include_str!("../i18n/pt-BR.json")).unwrap();
        let mut keys = vec![
            NO_TEXT,
            NO_TRANSCRIPT,
            TOO_LONG,
            CHANGED,
            NO_PROVIDER,
            UNREADABLE,
            UNKNOWN,
            NO_KEY,
            KEY_ELSEWHERE,
            LOCKED,
            LIMITED,
            HTTP,
            UNREACHED,
            OTHER,
        ];
        keys.extend(Level::ALL.map(pick));
        keys.extend(Level::ALL.map(title));
        for key in keys {
            assert!(words[key].is_string(), "{key}");
        }
        let full = Explanation {
            of: String::new(),
            text: String::new(),
            cut: true,
            terms: vec![answer::Term {
                term: String::new(),
                meaning: String::new(),
            }],
            turn: 1,
            added: Some(true),
            sensitive: true,
            missing: vec!["1".to_owned()],
        };
        let unsure = Explanation {
            added: None,
            sensitive: false,
            ..answer::read("a", "", String::new()).unwrap()
        };
        let trees = [
            json!(menu(Level::Child)),
            json!(explaining()),
            json!(failed(Level::Child, None, NO_TEXT.into())),
            json!(explained(Level::Child, &full)),
            json!(explained(Level::Child, &unsure)),
        ];
        for tree in &trees {
            check(tree, &words);
        }
    }

    fn check(tree: &Value, words: &Value) {
        match tree {
            Value::Array(items) => items.iter().for_each(|item| check(item, words)),
            Value::Object(fields) => {
                for (name, value) in fields {
                    let is_text =
                        ["label", "text", "tip", "heading", "key"].contains(&name.as_str());
                    if let (true, Value::String(text)) = (is_text, value) {
                        assert!(words[text].is_string(), "{text}");
                    }
                    check(value, words);
                }
            }
            _ => {}
        }
    }
}
