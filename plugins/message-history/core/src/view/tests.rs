use std::collections::BTreeMap;

use super::*;
use serde_json::{Value, json};

fn content(value: Value) -> Content {
    serde_json::from_value(value).unwrap()
}

fn version(number: u32, kind: RevisionKind, value: Value, file: Option<&str>) -> Version {
    Version {
        key: number.to_string(),
        revision: Revision {
            number,
            kind,
            content: content(value),
            at: 60,
        },
        blobs: Files {
            file: file.map(str::to_owned),
            thumbnail: None,
        },
    }
}

fn text(text: &str) -> Value {
    json!({"kind": "text", "text": text})
}

/// Every label and every markup of a tree.
fn words(node: &Node) -> Vec<Label> {
    match node {
        Node::Stack { children, .. } => children.iter().flat_map(words).collect(),
        Node::List { items, .. } => items.iter().flat_map(words).collect(),
        Node::Text { spans, markup, .. } => spans
            .iter()
            .map(|span| span.text.clone())
            .chain(markup.iter().map(Label::verbatim))
            .collect(),
        Node::Button { label, .. } => vec![label.clone()],
        _ => Vec::new(),
    }
}

fn says(node: &Node, text: &str) -> bool {
    words(node).contains(&Label::verbatim(text))
}

#[test]
fn media_that_was_never_downloaded_says_what_it_was() {
    let report =
        json!({"kind": "document", "name": "report.pdf", "size": 2048, "caption": "*read*"});
    let of = |file| [version(1, RevisionKind::Deleted, report.clone(), file)];
    let dot = Label::verbatim(" · ");
    let line = [
        "Document".into(),
        dot.clone(),
        "Media was not downloaded".into(),
        dot.clone(),
        Label::verbatim("report.pdf"),
        dot,
        Label::verbatim("2.0 KB"),
        Label::verbatim("*read*"),
    ];
    let band = |file| words(&band(&of(file), &Content::Revoked, Fit::Diff));
    assert_eq!(band(None)[1..], line);
    // Downloaded, it is drawn instead, and the caption still follows.
    assert_eq!(band(Some("blob"))[1..], line[7..]);
}

#[test]
fn a_downloaded_original_is_drawn_without_a_caption_of_its_own() {
    let image = json!({"kind": "image", "caption": "hi"});
    let kept = [version(1, RevisionKind::Deleted, image, Some("b"))];
    let Node::Stack { children, .. } = band(&kept, &Content::Revoked, Fit::Diff) else {
        panic!("a stack")
    };
    assert!(matches!(
        &children[1],
        Node::MessagePreview { blobs, caption: false, .. } if blobs.file.as_deref() == Some("b")
    ));
    assert!(matches!(
        &children[2],
        Node::Text { markup: Some(caption), small: true, .. } if caption == "hi"
    ));
}

#[test]
fn an_edit_shows_what_left_struck_and_what_came() {
    let kept = [version(1, RevisionKind::Edited, text("at five"), None)];
    let Node::Stack { children, .. } = band(&kept, &content(text("at six")), Fit::Diff) else {
        panic!("a stack")
    };
    let [_, Node::Text { spans, .. }] = &children[..] else {
        panic!("a heading and the diff, no button for one version")
    };
    let marks: Vec<_> = spans
        .iter()
        .map(|span| (span.text.clone(), span.background, span.strike))
        .collect();
    assert_eq!(
        marks,
        [
            (Label::verbatim("at "), None, false),
            (Label::verbatim("five"), Some(Tone::Danger), true),
            (Label::verbatim("six"), Some(Tone::Success), false),
        ]
    );
}

#[test]
fn the_dialog_ends_with_the_message_as_it_is_unless_it_was_deleted() {
    let kept = [
        version(1, RevisionKind::Edited, text("one"), None),
        version(2, RevisionKind::Edited, text("two"), None),
    ];
    let current = Label::from("Current version");
    let all = versions(&kept, &content(text("three")), Fit::Diff);
    assert!(words(&all).contains(&current) && says(&all, "three"));
    let all = versions(&kept, &Content::Revoked, Fit::Diff);
    assert!(!words(&all).contains(&current) && says(&all, "two"));
}

#[test]
fn what_is_cut_fits_whatever_the_texts() {
    let long = "é\"".repeat(65_536);
    let mut kept: Vec<_> = (1..20)
        .map(|number| version(number, RevisionKind::Edited, text(&long), None))
        .collect();
    let now = content(text(&long));
    let size = |node: &Node| json!(node).to_string().len();
    let [_, _, cut] = Fit::each(kept.len() + 1);
    assert!(size(&versions(&kept, &now, cut)) < 512 * 1024);
    let [_, _, cut] = Fit::each(2);
    assert!(size(&band(&kept, &now, cut)) < 512 * 1024);
    kept.push(version(20, RevisionKind::Deleted, text(&long), None));
    assert!(size(&band(&kept, &now, cut)) < 512 * 1024);
}

fn translated(words: &BTreeMap<String, String>, label: &Label) {
    let source = match label {
        Label::Verbatim { .. } => return,
        Label::Text(text) => text,
        Label::Key { key, args } => {
            assert!(args.keys().all(|name| key.contains(&format!("{{{name}}}"))));
            for arg in args.values() {
                if let Arg::Label(label) = arg {
                    translated(words, label);
                }
            }
            key
        }
    };
    assert!(words.contains_key(source), "no translation of {source:?}");
}

#[test]
fn every_label_is_translated_with_its_arguments() {
    let translations: BTreeMap<String, String> =
        serde_json::from_str(include_str!("../../../i18n/pt-BR.json")).unwrap();
    for (english, portuguese) in &translations {
        for part in english.split('{').skip(1) {
            let name = part.split('}').next().unwrap_or_default();
            assert!(
                portuguese.contains(&format!("{{{name}}}")),
                "{portuguese} lost {{{name}}}"
            );
        }
    }
    let mut labels = vec![title()];
    for shown in [true, false] {
        let menu = menu(shown);
        let [MenuItem::Action { label, .. }] = &menu.items[..] else {
            panic!("one item")
        };
        labels.push(label.clone());
    }
    for value in [
        json!({"kind": "image"}),
        json!({"kind": "video"}),
        json!({"kind": "video", "gif": true}),
        json!({"kind": "video", "note": true}),
        json!({"kind": "audio"}),
        json!({"kind": "audio", "seconds": 65}),
        json!({"kind": "audio", "voice": true}),
        json!({"kind": "audio", "voice": true, "seconds": 65}),
        json!({"kind": "document"}),
        json!({"kind": "sticker"}),
        json!({"kind": "sticker-pack", "name": "Cats"}),
        json!({"kind": "location", "latitude": 1.0, "longitude": 1.0}),
        json!({"kind": "location", "latitude": 1.0, "longitude": 1.0, "name": "Office"}),
        json!({"kind": "live-location", "latitude": 1.0, "longitude": 1.0}),
        json!({"kind": "live-location", "latitude": 1.0, "longitude": 1.0, "ended": true}),
        json!({"kind": "contact", "name": "Ada"}),
        json!({"kind": "poll", "question": "Lunch?"}),
        json!({"kind": "group-invitation"}),
    ] {
        let kept = [
            version(1, RevisionKind::Edited, value.clone(), None),
            version(2, RevisionKind::Deleted, value, None),
        ];
        labels.extend(words(&band(&kept, &Content::Revoked, Fit::Diff)));
        labels.extend(words(&band(&kept[..1], &Content::Revoked, Fit::Diff)));
        labels.extend(words(&versions(&kept, &content(text("x")), Fit::Diff)));
    }
    for label in &labels {
        translated(&translations, label);
    }
}
