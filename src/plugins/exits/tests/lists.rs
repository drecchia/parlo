//! Lists, their secrets and what chats tick of them.

use std::panic::{AssertUnwindSafe, catch_unwind};

use serde_json::{Value, json};

use super::super::secrets::{self, Entry, Keyring};
use super::super::{address, choices, list};
use super::*;
use crate::plugins::types::{Address, Error, SecretState, code};

const HOOK: &str = "https://hooks.example/services/T0k3nT0k3n?room=9";

fn asked(item: &str, field: &str) -> Address {
    Address {
        setting: "tools".into(),
        item: Some(item.into()),
        field: Some(field.into()),
    }
}

fn target(ring: &Ring, list: &Value, asked: &Address) -> Result<address::Target, Error> {
    secrets::target(
        ring,
        PLUGIN,
        &settings(),
        |_| Some(list.clone()),
        asked,
        false,
    )
}

fn view(ring: &Ring, list: &Value) -> Value {
    list::view(&settings()[0], PLUGIN, list, &mut |entry| {
        secrets::state(ring, entry)
    })
}

#[test]
fn the_plugin_reads_the_items_and_only_the_state_of_an_address() {
    let (app, ring) = (database(), Ring::default());
    let (mut list, id) = webhook(&app, &ring, "CRM", HOOK);
    let seen = view(&ring, &list);
    assert_eq!(
        seen,
        json!([{ "id": id, "kind": "webhook", "name": "CRM", "url": { "secret": "set" },
                 "bot": "", "answer": true, "limit": 10 }])
    );
    ring.lock(true);
    assert_eq!(
        view(&ring, &list)[0]["url"],
        json!({ "secret": "unreadable" })
    );
    ring.lock(false);

    // Nothing of the address is saved with the list.
    let kept: String = app
        .query_row(
            "SELECT group_concat(value) FROM plugin_settings",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!kept.contains("hooks.example"), "{kept}");

    // An item of a newer version is skipped in part, the others stay whole.
    list[0]["kind"] = "fax".into();
    list[0]["limit"] = 1000.into();
    let seen = view(&ring, &list);
    assert_eq!(seen[0].get("kind"), None);
    assert_eq!(seen[0].get("limit"), None);
    assert_eq!(seen[0]["name"], "CRM");
}

#[test]
fn a_change_the_manifest_does_not_know_is_not_made() {
    let tools = &settings()[0];
    let mut list = Value::Null;
    let id = list::add(tools, &mut list).unwrap();
    for (key, value) in [
        ("id", json!("i_mine")),
        ("nothing", json!(1)),
        ("kind", json!("fax")),
        ("limit", json!(101)),
        ("answer", json!("yes")),
        ("url", json!("https://evil.example")),
        ("name", json!("x".repeat(1001))),
    ] {
        assert!(
            list::set(tools, &mut list, &id, key, value).is_err(),
            "{key}"
        );
    }
    list::set(tools, &mut list, &id, "name", "".into()).unwrap();
    assert!(list::set(tools, &mut list, "i_other", "name", "x".into()).is_err());

    let second = list::add(tools, &mut list).unwrap();
    let third = list::add(tools, &mut list).unwrap();
    assert_eq!(list::add(tools, &mut list), Err(list::FULL));
    assert!(list::place(&mut list, &third, 0) && list::remove(&mut list, &second));
    assert!(!list::remove(&mut list, &second));
    let order: Vec<_> = list::items(&list).map(|(id, _)| id.to_owned()).collect();
    assert_eq!(order, [third, id.clone()]);
    // An id never comes again.
    let again = list::add(tools, &mut list).unwrap();
    assert!(again != second && again != id);
}

#[test]
fn an_address_goes_where_the_user_typed_it_and_nowhere_else() {
    let (app, ring) = (database(), Ring::default());
    let (mut list, id) = webhook(&app, &ring, "CRM", HOOK);
    let found = target(&ring, &list, &asked(&id, "url")).unwrap();
    assert_eq!(found.origin(), "https://hooks.example");

    let refused = |list: &Value, asked: &Address| target(&ring, list, asked).unwrap_err().code;
    assert_eq!(refused(&list, &asked("i_other", "url")), code::GONE);
    assert_eq!(refused(&list, &asked(&id, "name")), code::INVALID_PARAMS);
    let whole = Address {
        setting: "tools".into(),
        item: None,
        field: None,
    };
    assert_eq!(refused(&list, &whole), code::INVALID_PARAMS);
    let page = Address {
        setting: "status-page".into(),
        ..whole
    };
    assert_eq!(refused(&list, &page), code::NO_KEY);

    // Hidden behind another kind, the user does not see that it is in use. It
    // comes back with its kind.
    let tools = &settings()[0];
    list::set(tools, &mut list, &id, "kind", "orca".into()).unwrap();
    assert_eq!(refused(&list, &asked(&id, "url")), code::NO_KEY);
    assert_eq!(view(&ring, &list)[0]["url"], json!({ "secret": "not-set" }));
    list::set(tools, &mut list, &id, "kind", "webhook".into()).unwrap();
    assert!(target(&ring, &list, &asked(&id, "url")).is_ok());

    ring.lock(true);
    let locked = target(&ring, &list, &asked(&id, "url")).unwrap_err();
    assert_eq!(locked.code, code::KEYRING_UNAVAILABLE);
    assert!(locked.retryable);
}

#[test]
fn an_address_is_checked_when_it_is_typed_and_when_it_is_used() {
    let (app, ring) = (database(), Ring::default());
    let (list, id) = webhook(&app, &ring, "CRM", HOOK);
    let entry = Entry::of_item(PLUGIN, "tools", &id, "url");
    let typed = |address, lan| secrets::save(&app, &ring, &entry, address, lan);
    assert_eq!(
        typed("http://hooks.example/x", false),
        Err(address::USE_HTTPS)
    );
    assert_eq!(typed("http://nas.lan/x", false), Err(address::USE_HTTPS));
    // Refused, it changes nothing.
    assert_eq!(
        target(&ring, &list, &asked(&id, "url")).unwrap().origin(),
        "https://hooks.example"
    );

    // Taken while the plugin could use the local network, and used after an
    // update that cannot.
    typed("http://nas.lan/x", true).unwrap();
    let error = target(&ring, &list, &asked(&id, "url")).unwrap_err();
    assert_eq!(error.code, code::REFUSED);
    assert!(!format!("{error:?}").contains("nas"), "{error:?}");
}

#[test]
fn an_item_takes_its_secret_and_its_marks_along() {
    let (app, archive, ring) = (database(), database(), Ring::default());
    let (mut list, id) = webhook(&app, &ring, "CRM", HOOK);
    let tools = &settings()[0];
    let other = list::add(tools, &mut list).unwrap();
    keep(&app, "tools", "", &list);
    let entry = Entry::of_item(PLUGIN, "tools", &other, "url");
    secrets::save(&app, &ring, &entry, "https://other.example", false).unwrap();
    let page = Entry::of_setting(PLUGIN, "status-page");
    secrets::save(&app, &ring, &page, "https://status.example", false).unwrap();

    let ticked = |on: &[&str], now| {
        on.iter().fold(Value::Null, |marks, item| {
            choices::mark(&marks, &list, item, true, now).unwrap()
        })
    };
    keep(
        &archive,
        "allowed",
        "both@g.us",
        &ticked(&[&id, &other], 20),
    );
    keep(&archive, "allowed", "one@g.us", &ticked(&[&id], 10));
    let listed = |list: &Value| -> Vec<String> {
        choices::marked(&archive, PLUGIN, "allowed", list)
            .unwrap()
            .into_iter()
            .map(|chat| chat.chat)
            .collect()
    };
    assert_eq!(listed(&list), ["one@g.us", "both@g.us"]);

    list::remove(&mut list, &id);
    // It counts nowhere from here on, also where the archive is closed.
    assert_eq!(listed(&list), ["both@g.us"]);
    keep(&app, "tools", "", &list);
    // A locked keyring keeps it for the next time.
    ring.lock(true);
    assert_eq!(secrets::sweep(&app, &ring).unwrap(), 1);
    ring.lock(false);
    assert_eq!(ring.names().len(), 3);
    assert_eq!(secrets::sweep(&app, &ring).unwrap(), 0);
    assert_eq!(
        ring.names(),
        [
            format!("plugin-secret/{PLUGIN}/status-page//"),
            format!("plugin-secret/{PLUGIN}/tools/{other}/url")
        ]
    );
    assert_eq!(secrets::state(&ring, &entry), SecretState::Set);

    // A list that could not be read says nothing of its items.
    assert!(
        choices::tidy(&archive, PLUGIN, "allowed", &Value::Null)
            .unwrap()
            .is_empty()
    );
    let mut changed = choices::tidy(&archive, PLUGIN, "allowed", &list).unwrap();
    changed.sort();
    assert_eq!(changed, ["both@g.us", "one@g.us"]);
    let kept: String = archive
        .query_row(
            "SELECT group_concat(value) FROM plugin_settings",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(kept, json!({ other: { "since": 20 } }).to_string());

    // And with the plugin goes what is left.
    assert_eq!(secrets::forget_plugin(&app, &ring, PLUGIN).unwrap(), 0);
    assert!(ring.names().is_empty());
}

#[test]
fn a_tick_keeps_its_moment_and_an_unknown_item_gets_none() {
    let tools = &settings()[0];
    let mut list = Value::Null;
    let id = list::add(tools, &mut list).unwrap();
    list::set(tools, &mut list, &id, "name", " CRM ".into()).unwrap();
    let marks = choices::mark(&Value::Null, &list, &id, true, 5).unwrap();
    assert_eq!(
        choices::mark(&marks, &list, &id, true, 9),
        Some(marks.clone())
    );
    assert_eq!(choices::mark(&Value::Null, &list, "i_other", true, 5), None);
    assert_eq!(choices::mark(&marks, &list, &id, false, 9), None);

    let settings = settings();
    let rows = |list: &Value, marks: &Value| choices::rows(&settings[1], tools, list, marks);
    let row = choices::Row {
        item: id.clone(),
        name: "CRM".into(),
        on: true,
        unusable: false,
    };
    assert_eq!(rows(&list, &marks), std::slice::from_ref(&row));
    list::set(tools, &mut list, &id, "answer", false.into()).unwrap();
    let off = choices::Row {
        on: false,
        unusable: true,
        ..row
    };
    assert_eq!(rows(&list, &Value::Null), [off]);
}

/// Kills Parlo at every point of a save and of a removal, opens it again, and
/// looks for an address that nothing leads to.
#[test]
fn a_kill_leaves_no_address_behind_and_loses_none() {
    let killed_at = |point: usize, work: &dyn Fn(&Connection, &Ring)| {
        let (app, ring) = (database(), Ring::default());
        let (list, id) = webhook(&app, &ring, "CRM", HOOK);
        *ring.fuse.lock().unwrap() = Some(point);
        let killed = catch_unwind(AssertUnwindSafe(|| work(&app, &ring))).is_err();
        *ring.fuse.lock().unwrap() = None;
        secrets::sweep(&app, &ring).unwrap();
        (app, ring, list, id, killed)
    };

    let mut points = 0;
    for point in 0.. {
        let change = |app: &Connection, ring: &Ring| {
            let id = saved_id(app);
            let entry = Entry::of_item(PLUGIN, "tools", &id, "url");
            secrets::save(app, ring, &entry, "https://new.example", false).unwrap();
        };
        let (app, ring, list, id, killed) = killed_at(point, &change);
        let origin = target(&ring, &list, &asked(&id, "url")).unwrap().origin();
        assert!(
            ["https://hooks.example", "https://new.example"].contains(&origin.as_str()),
            "{origin}"
        );
        keep(&app, "tools", "", &json!([]));
        secrets::sweep(&app, &ring).unwrap();
        assert!(ring.names().is_empty(), "killed at {point}");
        if !killed {
            break;
        }
        points += 1;
    }
    assert_eq!(points, 2);

    points = 0;
    for point in 0.. {
        let remove = |app: &Connection, ring: &Ring| {
            keep(app, "tools", "", &json!([]));
            secrets::sweep(app, ring).unwrap();
        };
        let (app, ring, .., killed) = killed_at(point, &remove);
        assert!(ring.names().is_empty(), "killed at {point}");
        let rows: i64 = app
            .query_row("SELECT count(*) FROM plugin_secrets", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 0);
        if !killed {
            break;
        }
        points += 1;
    }
    assert_eq!(points, 2);

    // An address typed for an item that is gone is not saved at all.
    let (app, ring) = (database(), Ring::default());
    let entry = Entry::of_item(PLUGIN, "tools", "i_gone", "url");
    let refused = secrets::save(&app, &ring, &entry, HOOK, false);
    assert_eq!(refused, Err(secrets::ITEM_GONE));
    assert!(ring.names().is_empty());
}

fn saved_id(app: &Connection) -> String {
    let list: String = app
        .query_row(
            "SELECT value FROM plugin_settings WHERE key = 'tools'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let list: Value = serde_json::from_str(&list).unwrap();
    list[0]["id"].as_str().unwrap().to_owned()
}

#[test]
fn a_keyring_that_drops_what_it_takes_is_noticed() {
    struct Sieve;
    impl Keyring for Sieve {
        fn get(&self, _: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Locked> {
            Ok(None)
        }
        fn set(&self, _: &str, _: &[u8]) -> Result<(), Locked> {
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<(), Locked> {
            Ok(())
        }
    }
    let page = Entry::of_setting(PLUGIN, "status-page");
    let saved = secrets::save(&database(), &Sieve, &page, HOOK, false);
    assert_eq!(saved, Err(secrets::SAVE_FAILED));
}

#[test]
fn a_manifest_says_all_a_list_a_secret_and_choices_need() {
    let manifest = with(TOOLS).unwrap();
    assert!(!manifest.lan);
    assert_eq!(manifest.settings[0].fields.len(), 6);
    assert_eq!(manifest.settings[1].from.as_deref(), Some("tools"));

    let list = |field: &str| {
        format!("[[settings]]\nkey = \"l\"\nlabel = \"L\"\ntype = \"list@1\"\nfields = [{field}]\n")
    };
    let secret = "[[settings]]\nkey = \"s\"\nlabel = \"S\"\ntype = \"secret@1\"\n";
    let choices = "[[settings]]\nkey = \"c\"\nlabel = \"C\"\ntype = \"choices@1\"\n";
    let web = "[[capabilities]]\nkind = \"net:http\"\n";
    for (rest, says) in [
        (secret.to_owned(), "whole address"),
        (format!("{secret}format = \"key\"\n"), "whole address"),
        (
            format!("{secret}format = \"url\"\ndefault = \"https://a.example\"\n"),
            "only the user",
        ),
        (
            format!("{secret}format = \"url\"\nscope = \"chat\"\n"),
            "remove the scope",
        ),
        (
            format!("{secret}format = \"url\"\nhidden = true\n"),
            "cannot be hidden",
        ),
        (format!("{choices}scope = \"chat\"\n"), "name the"),
        (format!("{choices}from = \"l\"\n"), "scope = \"chat\""),
        (
            format!("{choices}from = \"l\"\nscope = \"chat\"\n"),
            "no setting \"l\"",
        ),
        (
            TOOLS.replace(
                "field = \"answer\", is = false",
                "field = \"answer\", is = \"no\"",
            ),
            "correct one of them",
        ),
        (
            format!("{secret}format = \"url\"\nempty = \"None\"\n"),
            "only a \"choices@1\"",
        ),
        (list(""), "1 to 20 fields"),
        (
            list("{ key = \"id\", label = \"I\", type = \"string\" }"),
            "is taken",
        ),
        (
            list("{ key = \"a\", label = \"A\", type = \"list@1\" }"),
            "does not know",
        ),
        (
            list("{ key = \"a\", label = \"A\", type = \"provider\" }"),
            "cannot be a provider",
        ),
        (
            list("{ key = \"a\", label = \"A\", type = \"string\", scope = \"chat\" }"),
            "does not have it",
        ),
        (
            list("{ key = \"a\", label = \"A\", type = \"string\", shown-when = \"a\" }"),
            "above this one",
        ),
        (
            format!(
                "{}max = 101\n",
                list("{ key = \"a\", label = \"A\", type = \"string\" }")
            ),
            "1 to 100",
        ),
        (web.to_owned(), "user-origins = true"),
        (
            format!("{web}user-origins = true\ncommands = []\n"),
            "remove the key",
        ),
        (
            "[[capabilities]]\nkind = \"process:exec\"\n".to_owned(),
            "missing",
        ),
    ] {
        let problem = with(&rest).expect_err(&rest).to_string();
        assert!(problem.contains(says), "{rest}\n{problem}");
    }
}
