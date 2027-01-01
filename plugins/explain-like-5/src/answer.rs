//! Reads what the model answered, which may not be what it was asked for.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::numbers;

/// Characters that are shown, well over what the model is told. With all of it
/// in use, the band stays within the 32 KiB Parlo keeps of one.
const MAX_TEXT: usize = 4_000;
const MAX_TERMS: usize = 10;
const MAX_TERM: usize = 60;
const MAX_MEANING: usize = 200;

/// What is kept with the message and drawn under it.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Explanation {
    /// The digest of the question it answers.
    pub of: String,
    /// How many answers this level had with this one, which tells an old click
    /// on "Explain again" from a new one.
    #[serde(default)]
    pub turn: u32,
    pub text: String,
    /// It was longer than what is shown.
    pub cut: bool,
    pub terms: Vec<Term>,
    /// Whether the model added something; none when it did not say.
    pub added: Option<bool>,
    /// Whether the model says that it is about health, law or money.
    pub sensitive: bool,
    /// The numbers of the message the explanation does not have.
    pub missing: Vec<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Term {
    pub term: String,
    pub meaning: String,
}

/// None when there is nothing in it to show. `original` is the message.
pub fn read(answer: &str, original: &str, of: String) -> Option<Explanation> {
    // What a model thinks aloud first is not for the reader.
    let answer = match answer.rsplit_once("</think>") {
        Some((_, answer)) => answer,
        None if answer.trim_start().starts_with("<think>") => return None,
        None => answer,
    };
    let (text, rest) = match object(answer) {
        Some(object) => (object["explanation"].as_str()?.to_owned(), object),
        // JSON that broke off half way is nothing to read.
        None if looks_like_json(answer) => return None,
        // Plain words are an explanation too, with the rest unknown.
        None => (answer.to_owned(), Value::Null),
    };
    let (text, cut) = clip(&text, MAX_TEXT);
    if text.is_empty() {
        return None;
    }
    Some(Explanation {
        of,
        turn: 0,
        missing: numbers::missing(original, &text),
        text,
        cut,
        terms: terms(&rest["terms"]),
        added: rest["added"].as_bool(),
        sensitive: matches!(rest["subject"].as_str(), Some("health" | "law" | "money")),
    })
}

/// The last object in the answer that explains something, whatever stands
/// around it.
fn object(answer: &str) -> Option<Value> {
    // Many models write a line break in a text as it is, which JSON forbids.
    last_object(answer).or_else(|| last_object(&answer.replace(['\n', '\r', '\t'], " ")))
}

fn last_object(answer: &str) -> Option<Value> {
    let explains = |value: &Value| {
        let text = value["explanation"].as_str();
        text.is_some_and(|text| !text.trim().is_empty())
    };
    let (mut last, mut at) = (None, 0);
    while let Some(next) = answer[at..].find('{') {
        at += next;
        let mut values = serde_json::Deserializer::from_str(&answer[at..]).into_iter::<Value>();
        match values.next() {
            Some(Ok(value)) => {
                at += values.byte_offset();
                last = Some(value).filter(explains).or(last);
            }
            _ => at += 1,
        }
    }
    last
}

fn looks_like_json(answer: &str) -> bool {
    let start = answer.trim_start().trim_start_matches("```json");
    let start = start.trim_start_matches('`').trim_start();
    start.starts_with(['{', '[']) || answer.contains("\"explanation\"")
}

/// Those that have both parts.
fn terms(list: &Value) -> Vec<Term> {
    let list = list.as_array().map(Vec::as_slice).unwrap_or_default();
    list.iter()
        .filter_map(|item| {
            let (term, _) = clip(item["term"].as_str()?, MAX_TERM);
            let (meaning, _) = clip(item["meaning"].as_str()?, MAX_MEANING);
            (!term.is_empty() && !meaning.is_empty()).then_some(Term { term, meaning })
        })
        .take(MAX_TERMS)
        .collect()
}

/// At most `most` characters, and whether some were left out. Of the control
/// characters only line breaks stay.
fn clip(text: &str, most: usize) -> (String, bool) {
    let shown = |c: &char| *c == '\n' || !c.is_control();
    let text: String = text.trim().chars().filter(shown).collect();
    match text.char_indices().nth(most) {
        None => (text, false),
        Some((end, _)) => (format!("{}…", text[..end].trim_end()), true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(answer: &str) -> Option<Explanation> {
        super::read(answer, "Pay 50 by the 10th.", "digest".to_owned())
    }

    const GOOD: &str = r#"{"explanation": "You owe 50, until day 10.",
        "terms": [{"term": "owe", "meaning": "have to pay"}], "added": false, "subject": "money"}"#;

    #[test]
    fn an_answer_as_asked_is_read_whole() {
        let found = read(GOOD).unwrap();
        assert_eq!(found.text, "You owe 50, until day 10.");
        assert_eq!((found.added, found.sensitive), (Some(false), true));
        assert_eq!(found.terms[0].meaning, "have to pay");
        assert!(found.missing.is_empty() && !found.cut);
    }

    #[test]
    fn words_or_a_fence_around_the_json_do_no_harm() {
        let fenced = format!("Here it is:\n```json\n{GOOD}\n```\nAnything else?");
        assert_eq!(read(&fenced), read(GOOD));
    }

    /// It was paid for: what else has a brace must not cost it.
    #[test]
    fn the_last_object_with_an_explanation_counts() {
        for around in [
            format!("{GOOD}\n\nNote: {{name}} is a placeholder."),
            format!("Using the format {{json}}:\n{GOOD}"),
            format!("{{\"explanation\": \"A draft.\"}}\n{GOOD}"),
            format!("<think>I answer {{\"explanation\": ...}}</think>\n{GOOD}"),
            format!("I answer {{\"explanation\": \"x\"}}</think>{GOOD}"),
            format!("{GOOD}{{\"explanation\": \" \"}}"),
        ] {
            assert_eq!(read(&around), read(GOOD), "{around}");
        }
    }

    #[test]
    fn what_the_model_thinks_is_never_shown() {
        let found = read("<think>Simple, they said.</think>\nYou owe 50 by day 10.").unwrap();
        assert_eq!(found.text, "You owe 50 by day 10.");
        for bad in [
            "<think>Simple, they said",
            "<think>{\"explanation\": \"No.\"}</think>",
            " <think>{\"explanation\": \"No.\"}",
        ] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_bare_line_break_in_a_text_does_no_harm() {
        let found = read("{\"explanation\": \"First.\nSecond.\", \"added\": true}").unwrap();
        assert_eq!(found.text, "First. Second.");
        assert_eq!(found.added, Some(true));
    }

    #[test]
    fn plain_words_are_shown_and_the_rest_is_unknown() {
        for words in [
            "You owe 50 on day 10.",
            "Write {name}, and pay 50 on day 10.",
        ] {
            let found = read(words).unwrap();
            assert_eq!(found.text, words);
            assert_eq!((found.added, found.sensitive), (None, false));
        }
    }

    #[test]
    fn broken_json_and_nothing_are_no_answer() {
        for bad in [
            "",
            " \n",
            r#"{"explanation": "You owe"#,
            "```json\n{\"explanation\": \"You owe",
            r#"{"explanation": " "}"#,
            r#"{"explanation": 5}"#,
            r#"{"error": "busy"}"#,
            "[1, 2]",
        ] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }

    #[test]
    fn fields_of_another_shape_are_unknown_and_not_guessed() {
        let answer = json!({"explanation": "50, day 10", "added": "yes", "subject": "sports",
            "terms": ["owe", {"term": "owe"}, {"term": "", "meaning": "x"}, {"term": "a", "meaning": "b"}]});
        let found = read(&answer.to_string()).unwrap();
        assert_eq!((found.added, found.sensitive), (None, false));
        assert_eq!(found.terms.len(), 1);
    }

    /// A number in the part that is not shown counts as missing.
    #[test]
    fn what_is_too_long_is_cut_and_says_so() {
        let long = format!("{} 50 and 10", "é".repeat(MAX_TEXT));
        let found = read(&json!({ "explanation": long }).to_string()).unwrap();
        assert!(found.cut && found.text.ends_with('…'));
        assert_eq!(found.text.chars().count(), MAX_TEXT + 1);
        assert_eq!(found.missing, ["50", "10"]);
        assert_eq!(clip("a\u{1b}b\nc\u{0}", 9).0, "ab\nc");
    }
}
