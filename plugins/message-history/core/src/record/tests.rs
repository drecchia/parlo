use std::collections::BTreeMap;

use super::*;
use crate::{Piece, word_diff};
use serde_json::{Value, json};

const DAY: i64 = 86_400;
const START: i64 = 1_700_000_000;

fn on(retention_days: Option<u32>) -> Setting {
    Setting {
        enabled: true,
        retention_days,
        off: None,
    }
}

const OFF: Setting = Setting {
    enabled: false,
    retention_days: Some(30),
    off: None,
};

fn content(value: Value) -> Content {
    serde_json::from_value(value).unwrap_or(Content::Unsupported)
}

fn text(text: &str) -> Content {
    content(json!({"kind": "text", "text": text}))
}

fn edit(seq: u64, at: i64, previous: Content, current: Content) -> Change {
    Change {
        seq,
        at,
        from_me: false,
        previous,
        current: Some(current),
    }
}

fn deletion(seq: u64, at: i64, previous: Content) -> Change {
    Change {
        current: None,
        ..edit(seq, at, previous, Content::Revoked)
    }
}

fn known(kept: &[(String, Revision)]) -> impl Iterator<Item = (&str, &Revision)> {
    kept.iter().map(|(key, revision)| (key.as_str(), revision))
}

/// The records of an account, as the host's store keeps them: by key across
/// messages, and for one message.
#[derive(Default)]
struct Store(BTreeMap<(String, String), String>);

impl Store {
    fn of(&self, message: &str) -> Vec<(String, Revision)> {
        self.0
            .iter()
            .filter(|((_, owner), _)| owner == message)
            .map(|((key, _), value)| (key.clone(), serde_json::from_str(value).unwrap()))
            .collect()
    }

    fn deliver(&mut self, message: &str, change: &Change, setting: Setting, now: i64) -> bool {
        let Some((key, revision)) = revision_of(change, known(&self.of(message)), setting, now)
        else {
            return false;
        };
        let value = serde_json::to_string(&revision).unwrap();
        self.0.insert((key, message.to_owned()), value);
        true
    }

    fn sweep(&mut self, setting: Setting, now: i64) {
        let gone = expired(setting, now, self.0.keys().map(|(key, _)| key.as_str()));
        for _ in 0..gone {
            self.0.pop_first();
        }
    }

    fn texts(&self, message: &str) -> Vec<(u32, String)> {
        self.of(message)
            .iter()
            .map(|(_, revision)| {
                let text = text_of(&revision.content).unwrap_or_default().to_owned();
                (revision.number, text)
            })
            .collect()
    }
}

/// Two edits and a deletion, each entry delivered twice, then the entries
/// again from the start, as after a trap: the same three versions.
#[test]
fn a_message_edited_twice_and_deleted_keeps_each_version_once() {
    let mut store = Store::default();
    let changes = [
        edit(4, START, text("at five today"), text("at six today")),
        // In the same second: the log's order decides.
        edit(5, START, text("at six today"), text("at six tomorrow")),
        deletion(9, START + 60, text("at six tomorrow")),
    ];
    for change in &changes {
        assert!(store.deliver("m", change, on(Some(30)), START + 60));
        assert!(!store.deliver("m", change, on(Some(30)), START + 60));
    }
    let once = store.0.clone();
    for change in &changes {
        assert!(!store.deliver("m", change, on(Some(30)), START + 120));
    }
    assert_eq!(store.0, once);
    assert_eq!(
        store.texts("m"),
        [
            (1, "at five today".to_owned()),
            (2, "at six today".to_owned()),
            (3, "at six tomorrow".to_owned()),
        ]
    );
    let kept = store.of("m");
    assert_eq!(kept[1].1.kind, RevisionKind::Edited);
    assert_eq!(kept[2].1.kind, RevisionKind::Deleted);
    let texts = store.texts("m");
    assert_eq!(
        word_diff(&texts[0].1, &texts[1].1),
        vec![
            Piece::Same("at ".into()),
            Piece::Removed("five".into()),
            Piece::Added("six".into()),
            Piece::Same(" today".into()),
        ]
    );
}

#[test]
fn our_own_edits_are_kept_and_our_own_deletion_is_not() {
    let mut store = Store::default();
    let mine = |change| Change {
        from_me: true,
        ..change
    };
    let edited = mine(edit(1, START, text("one"), text("two")));
    assert!(store.deliver("mine", &edited, on(None), START));
    let deleted = mine(deletion(2, START, text("two")));
    assert!(!store.deliver("mine", &deleted, on(None), START));
    assert_eq!(store.texts("mine"), [(1, "one".to_owned())]);
}

#[test]
fn off_keeps_nothing_and_what_has_no_original_is_no_version() {
    let mut store = Store::default();
    assert!(!store.deliver("m", &deletion(1, START, text("secret")), OFF, START));
    for (seq, previous) in [
        json!({"kind": "revoked"}),
        json!({"kind": "call"}),
        json!({"kind": "phone-only"}),
        json!({"kind": "disappearing-timer"}),
        json!({"kind": "hologram"}),
        json!("not a message"),
    ]
    .into_iter()
    .enumerate()
    {
        let change = deletion(seq as u64, START, content(previous));
        assert!(!store.deliver("late", &change, on(None), START));
    }
}

#[test]
fn a_caption_edit_is_a_version_and_a_change_beside_it_is_not() {
    let mut store = Store::default();
    let image = |caption: &str, width: u32| {
        content(json!({"kind": "image", "caption": caption, "width": width}))
    };
    let same = edit(1, START, image("old", 1), image("old", 2));
    assert!(!store.deliver("pic", &same, on(None), START));
    let changed = edit(2, START, image("old", 2), image("new", 2));
    assert!(store.deliver("pic", &changed, on(None), START));
    assert_eq!(store.texts("pic"), [(1, "old".to_owned())]);
}

/// A deleted voice message keeps its whole content until its
/// version expires, while a newer version of another message stays.
#[test]
fn versions_expire_by_the_time_of_their_change() {
    let mut store = Store::default();
    let voice = content(json!({"kind": "audio", "voice": true, "seconds": 3, "waveform": [1, 2]}));
    let deleted = deletion(8, START, voice.clone());
    assert!(store.deliver("z-voice", &deleted, on(Some(30)), START));
    let later = edit(3, START + 20 * DAY, text("one"), text("two"));
    assert!(store.deliver("a-text", &later, on(Some(30)), START + 20 * DAY));
    let kept = &store.of("z-voice")[0].1;
    assert_eq!(kept.content, voice);

    // Exactly at the limit it is still kept.
    store.sweep(on(Some(30)), START + 30 * DAY);
    assert_eq!(store.0.len(), 2);
    store.sweep(on(Some(30)), START + 30 * DAY + 1);
    assert!(store.of("z-voice").is_empty());
    assert_eq!(store.of("a-text").len(), 1);
    // An entry that waited in the log past the retention does not bring
    // back what already expired.
    assert!(!store.deliver("z-voice", &deleted, on(Some(30)), START + 31 * DAY));

    // Never means never; a shorter choice applies at once to what is kept.
    store.sweep(on(None), START + 4_000 * DAY);
    assert_eq!(store.of("a-text").len(), 1);
    store.sweep(on(Some(7)), START + 28 * DAY);
    assert!(store.0.is_empty());
}

#[test]
fn a_version_keeps_its_number_when_an_older_one_expires() {
    let mut store = Store::default();
    let setting = on(Some(7));
    store.deliver("m", &edit(1, START, text("a"), text("b")), setting, START);
    let second = START + 5 * DAY;
    store.deliver("m", &edit(2, second, text("b"), text("c")), setting, second);
    let third = START + 8 * DAY;
    store.sweep(setting, third);
    store.deliver("m", &edit(3, third, text("c"), text("d")), setting, third);
    assert_eq!(store.texts("m"), [(2, "b".to_owned()), (3, "c".to_owned())]);
}

#[test]
fn turning_it_off_deletes_every_version_the_adopted_ones_too() {
    let mut store = Store::default();
    let (_, old) = revision_of(
        &deletion(1, START, text("from the branch")),
        [],
        on(None),
        START,
    )
    .unwrap();
    let old = serde_json::to_string(&old).unwrap();
    store
        .0
        .insert((legacy_key(START, 1), "m".into()), old.clone());
    store.0.insert((legacy_key(START, 2), "m".into()), old);
    assert_eq!(store.0.len(), 2, "two versions of one second");
    store.sweep(on(Some(30)), START + DAY);
    assert_eq!(store.0.len(), 2);
    store.sweep(OFF, START + DAY);
    assert!(store.0.is_empty());
}

#[test]
fn versions_of_the_branch_filed_below_newer_ones_keep_their_numbers() {
    let version = |number| Revision {
        number,
        kind: RevisionKind::Edited,
        content: text("a"),
        at: START,
    };
    let mut kept = [1, 2, 1, 2].map(version);
    assert_eq!(renumber(&mut kept), [false, false, true, true]);
    assert_eq!(kept.each_ref().map(|version| version.number), [1, 2, 3, 4]);
    // Once is enough, and a number whose older ones expired stays.
    assert!(!renumber(&mut kept[1..]).contains(&true));
    assert_eq!(kept[1].number, 2);
}
