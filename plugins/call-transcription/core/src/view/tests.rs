use std::collections::BTreeSet;

use parlo_plugin_types::{ChatKind, Tree};
use serde_json::json;

use super::*;
use crate::store::{Files, Meta};

fn record(state: State) -> Record {
    Record {
        began: 1_700_000_000,
        from_me: true,
        state,
        root: "r_1".into(),
        stem: "account-1/a/x".into(),
        audio: vec!["account-1/a/x.ogg".into()],
        seconds: Some(65),
        text: None,
        error: None,
        parts: None,
        undrawn: false,
    }
}

fn listed(state: State, files: usize, transcript: bool) -> Listed {
    let mut meta = Meta::new("a", "x", 1_700_000_000, false);
    meta.state = state;
    meta.duration = Some(65);
    let audio = |number| crate::store::audio_path("account-1/a/x", number);
    Listed {
        root: "r_1".into(),
        stem: "account-1/a/x".into(),
        meta,
        files: Files {
            meta: true,
            audio: (1..=files).map(audio).collect(),
            transcript,
        },
    }
}

/// What a label says, and every text in it that `i18n/` translates.
fn said(label: &Label, keys: &mut BTreeSet<String>) -> String {
    match label {
        Label::Text(key) => {
            keys.insert(key.clone());
            key.clone()
        }
        Label::Verbatim { verbatim } => verbatim.clone(),
        Label::Key { key, args } => {
            keys.insert(key.clone());
            let mut text = key.clone();
            for (name, arg) in args {
                let arg = match arg {
                    Arg::Text(text) => text.clone(),
                    Arg::Moment { at, .. } => format!("<{at}>"),
                    Arg::Length { seconds } => crate::store::clock(*seconds),
                    Arg::Label(label) => said(label, keys),
                };
                text = text.replace(&format!("{{{name}}}"), &arg);
            }
            text
        }
    }
}

fn lines_into(node: &Node, lines: &mut Vec<String>, keys: &mut BTreeSet<String>) {
    match node {
        Node::Stack { children, .. } => {
            for child in children {
                lines_into(child, lines, keys);
            }
        }
        Node::Text { spans, .. } => {
            lines.push(spans.iter().map(|span| said(&span.text, keys)).collect());
        }
        Node::Progress { label } => lines.push(said(label, keys)),
        Node::Button { label, .. } => lines.push(format!("[{}]", said(label, keys))),
        Node::List { items, empty } => {
            if items.is_empty() {
                lines.push(said(empty, keys));
            }
            for item in items {
                lines_into(item, lines, keys);
            }
        }
        Node::AudioPlayer { sources, seconds } => {
            lines.push(format!("<{} files, {seconds:?}>", sources.len()));
        }
        other => panic!("{other:?}"),
    }
}

fn lines(node: &Node) -> Vec<String> {
    let mut lines = Vec::new();
    lines_into(node, &mut lines, &mut BTreeSet::new());
    lines
}

#[test]
fn a_recording_alone_has_a_band_only_once_it_can_be_transcribed() {
    assert_eq!(band(&record(State::Recorded), false), None);
    let shown = band(&record(State::Recorded), true).unwrap();
    assert_eq!(
        lines(&shown),
        ["Call transcript", "Not transcribed", "[Transcribe]"]
    );
}

#[test]
fn a_transcript_is_previewed_and_opened() {
    let mut done = record(State::Done);
    done.text = Some("Hello  there.\n\n*How* are you?".into());
    let shown = band(&done, false).unwrap();
    let hello = "Hello there. *How* are you?";
    assert_eq!(
        lines(&shown),
        ["Call transcript", hello, "[Open transcript]"]
    );
    // Never translated, nor read as markup.
    assert!(json!(shown).to_string().contains(r#"{"verbatim":"Hello"#));
    done.text = Some(" ".into());
    let shown = lines(&band(&done, true).unwrap());
    assert_eq!(shown[1], "Nobody was heard on the recording.");
}

#[test]
fn a_failure_says_why_and_offers_another_try_where_one_is_possible() {
    let mut failed = record(State::Failed);
    failed.error = Some("Nothing was recorded".into());
    let shown = lines(&band(&failed, true).unwrap());
    assert_eq!(shown[1..], ["Nothing was recorded", "[Try again]"]);
    failed.error = None;
    let shown = lines(&band(&failed, false).unwrap());
    assert_eq!(shown[1..], ["The transcription failed."]);
}

#[test]
fn a_preview_cuts_at_a_word() {
    assert_eq!(preview("short  text\nhere", 50), "short text here");
    assert_eq!(preview("one two three four", 10), "one two…");
    assert_eq!(preview("one two", 7), "one two");
    assert_eq!(preview("çççççççç", 4), "çççç…");
    assert_eq!(preview("  ", 4), "");
}

#[test]
fn the_list_says_what_each_call_was() {
    let calls = [
        listed(State::Done, 1, true),
        listed(State::Recorded, 2, false),
        listed(State::Failed, 0, false),
    ];
    let shown = lines(&recorded("Ana", &calls, 3));
    let when = "<1700000000000>";
    assert_eq!(
        shown,
        [
            "Ana",
            when,
            "1:05",
            "<1 files, Some(65)>",
            "[Save a copy]",
            "[Open transcript]",
            when,
            "1:05 · No transcript",
            "<2 files, Some(65)>",
            "[Save a copy of part 1]",
            "[Save a copy of part 2]",
            when,
            "1:05 · The transcription failed.",
        ]
    );
    let shown = lines(&recorded("Ana", &calls[..1], 3));
    assert!(shown[1].starts_with("Only the newest 1 calls are shown."));
    let shown = lines(&recorded("Ana", &[], 0));
    assert_eq!(shown, ["Ana", "No recorded calls with this chat yet."]);
}

#[test]
fn the_menu_is_offered_while_calls_are_recorded_or_there_are_some() {
    let when = |menu: Menu| match &menu.items[..] {
        [MenuItem::Action { when, .. }] => when.clone(),
        _ => panic!("one item"),
    };
    assert_eq!(when(menu(true)), None);
    let when = when(menu(false)).unwrap();
    assert_eq!(when.setting.as_deref(), Some("enabled"));
    assert_eq!(when.chat_kinds, None::<Vec<ChatKind>>);
}

/// Every text the code can show is in the translations, and nothing else that
/// the manifest does not have.
#[test]
fn every_label_has_a_translation() {
    let mut keys = BTreeSet::new();
    let mut lines = Vec::new();
    let states = [State::Recorded, State::Done, State::Failed];
    let mut trees: Vec<_> = states
        .into_iter()
        .filter_map(|state| band(&record(state), true))
        .collect();
    trees.extend([under_way(), recording(true), recording(false), loading()]);
    let all = [
        listed(State::Done, 1, true),
        listed(State::Recorded, 2, false),
        listed(State::Recording, 0, false),
        listed(State::Transcribing, 0, false),
        listed(State::Failed, 0, false),
    ];
    trees.extend([recorded("Ana", &all, 9), recorded("Ana", &[], 0)]);
    for tree in &trees {
        lines_into(tree, &mut lines, &mut keys);
    }
    keys.retain(|key| !["{time}", "{length}"].contains(&key.as_str()));
    let source = include_str!("../texts.rs");
    let source = source.split("/// Why a request").next().unwrap();
    // Every constant, also those only the plugin shows.
    let constants = source.split('"').skip(1).step_by(2).skip(1);
    keys.extend(constants.map(str::to_owned));
    keys.extend(
        [
            "The encoder could not start",
            "The recording could not be encoded",
            "The recording could not be written",
            "The recording is not Opus",
            "The recording is empty",
        ]
        .map(str::to_owned),
    );
    let words = include_str!("../../../i18n/pt-BR.json");
    let words: std::collections::BTreeMap<String, String> = serde_json::from_str(words).unwrap();
    let missing: Vec<_> = keys
        .iter()
        .filter(|key| !words.contains_key(*key))
        .collect();
    assert!(missing.is_empty(), "{missing:#?}");
    let manifest = include_str!("../../../parlo-plugin.toml");
    let unused: Vec<_> = words
        .keys()
        .filter(|key| !keys.contains(*key) && !manifest.contains(&format!("\"{key}\"")))
        .filter(|key| !HOSTS.contains(&key.as_str()))
        .collect();
    assert!(unused.is_empty(), "{unused:#?}");
}

/// Messages of the host that are shown as they come.
const HOSTS: [&str; 3] = [
    "Transcription request failed",
    "The transcription response was not understood",
    "The saved API key can't be read. Edit the provider and enter it again.",
];

#[test]
fn a_band_fits_the_hosts_limits() {
    let mut done = record(State::Done);
    done.text = Some("\u{1f600}\"".repeat(100_000));
    let tree = Tree::Band(band(&done, true).unwrap());
    assert!(json!(tree).to_string().len() < 32 * 1024);
}
