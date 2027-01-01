//! A set of sentences, the right ones and what a model would like to make of
//! them. `examples/rate.rs` asks a real model for the same set.

use typo_fix_core::fix::{read, survey};
use typo_fix_core::mask::Masked;
use typo_fix_core::words::Dictionary;

#[derive(serde::Deserialize)]
struct Sentences {
    fix: Vec<[String; 2]>,
    leave: Vec<String>,
    rewrites: Vec<[String; 2]>,
}

fn sentences() -> Sentences {
    serde_json::from_str(include_str!("sentences.json")).unwrap()
}

#[test]
fn every_right_answer_is_used_whole() {
    for [text, right] in sentences().fix {
        let (masked, answer) = (Masked::new(&text), Masked::new(&right).text);
        let none = Dictionary::default();
        assert!(survey(&masked, &none).1, "{text}");
        let fix = read(&masked, &answer, &none).unwrap_or_else(|_| panic!("thrown away: {text}"));
        assert_eq!(fix.text(), right);
        assert_eq!(fix.original(), text);
    }
}

#[test]
fn a_right_or_informal_sentence_stays_as_it_was() {
    for text in sentences().leave {
        let masked = Masked::new(&text);
        let none = Dictionary::default();
        // Also when the model dresses it up.
        let mut rest = masked.text.chars();
        let first = rest.next().into_iter().flat_map(char::to_uppercase);
        let dressed = first.chain(rest.clone()).chain(['.']).collect();
        for answer in [masked.text.clone(), dressed] {
            let fix = read(&masked, &answer, &none).unwrap();
            assert_eq!(fix.changes().count(), 0, "{text}");
            assert_eq!(fix.text(), text);
        }
    }
}

#[test]
fn a_rewrite_is_never_used() {
    for [text, rewrite] in sentences().rewrites {
        let answer = Masked::new(&rewrite).text;
        let used = read(&Masked::new(&text), &answer, &Dictionary::default());
        assert!(used.is_err(), "{text} became {rewrite}");
    }
}
