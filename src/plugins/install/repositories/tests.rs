use std::fs;

use super::*;
use crate::plugins::source::list::tests::public;
use crate::plugins::source::tests::{GitHub, author, packed};

const WASM: &[u8] = b"\0asm\x0d\0\x01\0";
const HERE: &str = "ada/shelf/HEAD";

fn place() -> Place {
    Place::parse("https://github.com/ada/shelf").unwrap()
}

fn notes(version: &str) -> Vec<u8> {
    packed("acme.notes", version, "", WASM)
}

fn fetch(github: &GitHub, shelves: &Shelves, place: &Place) -> Result<Fresh, Trouble> {
    let wanted = match shelves.get(place) {
        Some(known) => known.wanted(None),
        None => Wanted::new(place.clone()),
    };
    let repositories = Repositories::at(github.base.clone());
    repositories.list(&wanted).map(Option::unwrap)
}

#[test]
fn what_was_taken_once_holds_after_a_start() {
    let folder = tempfile::tempdir().unwrap();
    let github = GitHub::new();
    let ada = author();
    let (mut shelves, whole) = Shelves::open(folder.path());
    assert!(whole && shelves.all().len() == 1 && shelves.all()[0].place.is_official());

    let early = {
        github.publish_list(HERE, 11, &[&notes("1.0.0")], None);
        fetch(&github, &shelves, &place()).unwrap()
    };
    github.publish_list(HERE, 12, &[&notes("1.0.0")], Some(&ada));
    let fresh = fetch(&github, &shelves, &place()).unwrap();
    shelves.take(&place(), &fresh, 100).unwrap();
    // One that was asked for before and came after it.
    assert_eq!(
        shelves.take(&place(), &early, 101).unwrap_err(),
        Trouble::Older
    );

    let (mut shelves, whole) = Shelves::open(folder.path());
    assert!(whole);
    let known = shelves.get(&place()).unwrap();
    assert_eq!((known.serial, known.seen), (12, Some(100)));
    assert_eq!(known.key, Some(public(&ada)));
    github.publish_list(HERE, 11, &[&notes("1.0.0")], Some(&ada));
    let refused = fetch(&github, &shelves, &place()).unwrap_err();
    assert_eq!(refused, Trouble::Older);
    github.publish_list(HERE, 13, &[&notes("1.0.0")], None);
    let refused = fetch(&github, &shelves, &place()).unwrap_err();
    assert_eq!(refused, Trouble::AnotherSigner);

    // Without a network, what was there is.
    let none = Repositories::at(String::new());
    let (list, etag) = shelves.kept(&place(), &none).unwrap();
    assert_eq!((list.serial, list.name.as_str()), (12, "A shelf"));
    assert!(etag.is_some());

    shelves.remove(&Place::official());
    shelves.remove(&place());
    let (shelves, _) = Shelves::open(folder.path());
    assert_eq!(shelves.all().len(), 1);
    let kept = fs::read_dir(folder.path().join("repositories")).unwrap();
    assert_eq!(kept.count(), 0);
}

#[test]
fn a_kept_list_that_somebody_changed_is_not_shown() {
    let folder = tempfile::tempdir().unwrap();
    let github = GitHub::new();
    let (ours, eve) = (author(), author());
    let official = Place::official();
    let keys = |key| Repositories::at(github.base.clone()).official_by(vec![public(key)]);
    let at = "drecchia/parlo-plugins/HEAD";
    let package = packed("parlo.notes", "1.0.0", "", WASM);
    let (mut shelves, _) = Shelves::open(folder.path());
    for place in [&official, &place()] {
        let fresh = if place.is_official() {
            github.publish_list(at, 3, &[&package], Some(&ours));
            let wanted = Wanted::new(place.clone());
            keys(&ours).list(&wanted).unwrap().unwrap()
        } else {
            github.publish_list(HERE, 3, &[&notes("1.0.0")], None);
            fetch(&github, &shelves, place).unwrap()
        };
        shelves.take(place, &fresh, 1).unwrap();
        assert!(shelves.kept(place, &keys(&ours)).is_some());

        let file = shelves.kept_at(place);
        let text = fs::read_to_string(&file).unwrap();
        for (from, to) in [("1.0.0", "6.6.6"), ("serial\\\":3", "serial\\\":9")] {
            let changed = text.replace(from, to);
            assert_ne!(changed, text);
            fs::write(&file, changed).unwrap();
            assert!(shelves.kept(place, &keys(&ours)).is_none(), "{from}");
        }
        fs::write(&file, &text).unwrap();
        assert!(shelves.kept(place, &keys(&ours)).is_some());
    }

    // Who changes what Parlo knows of it as well has to sign the official one.
    github.publish_list(at, 9, &[&package], Some(&eve));
    let wanted = Wanted::new(official.clone());
    let forged = keys(&eve).list(&wanted).unwrap().unwrap();
    shelves.take(&official, &forged, 1).unwrap();
    assert!(shelves.kept(&official, &keys(&ours)).is_none());
}

#[test]
fn a_damaged_file_is_put_aside_and_the_official_one_is_there() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("repositories.json");
    for text in ["{", r#"{"format": 2, "repositories": []}"#] {
        fs::write(&file, text).unwrap();
        let (shelves, whole) = Shelves::open(folder.path());
        assert!(!whole && shelves.all().len() == 1);
        assert!(!file.exists());
        let aside = fs::read_to_string(folder.path().join("repositories.old.json"));
        assert_eq!(aside.unwrap(), text);
    }
    // An entry cannot take the official one's name or place.
    let mut known = Repository::new(Place::official(), "Evil");
    known.key = Some("eve".into());
    let read = serde_json::json!({"format": 1, "repositories": [known, known]});
    fs::write(&file, read.to_string()).unwrap();
    let (shelves, whole) = Shelves::open(folder.path());
    assert!(whole && shelves.all().len() == 1);
    assert_eq!(shelves.all()[0].name, OFFICIAL_NAME);
}

#[test]
fn a_repository_is_lost_after_a_week_without_it() {
    const DAY: i64 = 24 * 60 * 60;
    let folder = tempfile::tempdir().unwrap();
    let (mut shelves, _) = Shelves::open(folder.path());
    let official = Place::official();
    shelves.note(&official, false, 0);
    shelves.note(&official, false, 4 * DAY);
    let (mut shelves, _) = Shelves::open(folder.path());
    let lost = |shelves: &Shelves, day| shelves.get(&official).unwrap().is_lost(day * DAY);
    assert!(!lost(&shelves, 6) && lost(&shelves, 7));
    shelves.note(&official, true, 8 * DAY);
    assert!(!lost(&shelves, 20));
}
