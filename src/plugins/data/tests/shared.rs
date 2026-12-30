use std::collections::{BTreeMap, BTreeSet};

use super::super::shared::{Author, Reader, covers};
use super::*;
use crate::plugins::authorize::{Grant, Scope};
use crate::plugins::manifest::shared::{KINDS, kind};
use crate::plugins::types::{Claim, SharedPage};

const READER: &str = "parlo.external-tools";

fn grant(scope: Scope, locked_chats: bool) -> Grant {
    let consent = json!({
        "plugin": "p", "name": "P", "capabilities": ["messages:read"], "events": [], "anchors": []
    });
    Grant {
        consent: serde_json::from_value(consent).unwrap(),
        scope,
        locked_chats,
    }
}

fn everywhere() -> Grant {
    grant(Scope::EveryAccount, false)
}

fn transcript(owner: Value, more: Value) -> Value {
    let mut put = json!({
        "op": "put", "account": "1", "owner": owner, "key": "transcript",
        "value": {"text": "See you at ten.", "language": "en"}, "share": "parlo.transcript"
    });
    let more = more.as_object().unwrap().clone();
    put.as_object_mut().unwrap().extend(more);
    put
}

fn share(connection: &Connection, plugin: &str, put: Value) -> Result<(), Error> {
    let writer = Writer {
        plugin,
        began: None,
    };
    batch(account(connection), &writer, &ops(json!([put])))
}

/// What the reader finds, and whose.
fn found(
    stores: &[Store<'_>],
    grant: &Grant,
    query: &Query,
    sees: impl Fn(&str, &str) -> bool,
) -> SharedPage {
    let reader = Reader {
        plugin: READER,
        grant,
        sees: &sees,
        writer: &|writer| {
            (writer != "acme.cut").then(|| Author {
                active: writer == PLUGIN,
                grant: (writer != "acme.unknown").then(everywhere),
            })
        },
    };
    super::super::shared::list(stores, &reader, &KINDS[0], query).unwrap()
}

fn writers(page: &SharedPage) -> Vec<&str> {
    page.records.iter().map(|one| one.writer.as_str()).collect()
}

#[test]
fn a_reader_finds_what_others_share_and_who_wrote_it() {
    let connection = archive();
    let ours =
        json!({"state": "doubt", "source": {"message": of_message(ANA, "m1"), "from-ms": 5}});
    share(&connection, PLUGIN, transcript(of_message(ANA, "m1"), ours)).unwrap();
    share(
        &connection,
        "acme.other",
        transcript(of_message(ANA, "m1"), json!({})),
    )
    .unwrap();
    share(
        &connection,
        "acme.cut",
        transcript(of_message(ANA, "m1"), json!({})),
    )
    .unwrap();
    share(
        &connection,
        READER,
        transcript(of_message(ANA, "m1"), json!({})),
    )
    .unwrap();
    // Its own record, which it does not share.
    put(&connection, of_message(ANA, "m1"), "private", json!(1)).unwrap();

    let stores = [account(&connection)];
    let page = found(&stores, &everywhere(), &Query::default(), |_, _| true);
    assert_eq!(writers(&page), ["acme.other", PLUGIN]);
    let one = &page.records[1];
    assert_eq!((one.active, one.record.state), (true, Some(Claim::Doubt)));
    assert_eq!(one.record.value["text"], "See you at ten.");
    assert_eq!(one.record.source.as_ref().unwrap().from_ms, Some(5));
    assert!(one.at > 1_700_000_000_000);
    assert_eq!(page.records[0].record.state, Some(Claim::Read));
    assert!(!page.records[0].active);

    // One at a time gives the same: the writer is part of the cursor.
    let mut query = Query {
        limit: Some(1),
        ..Query::default()
    };
    let mut slowly = Vec::new();
    loop {
        let page = found(&stores, &everywhere(), &query, |_, _| true);
        slowly.extend(page.records);
        query.after = page.after;
        if query.after.is_none() {
            break;
        }
    }
    assert_eq!(slowly, page.records);
    let theirs = Query {
        owner: serde_json::from_value(of_message(ANA, "m2")).unwrap(),
        ..Query::default()
    };
    assert!(
        found(&stores, &everywhere(), &theirs, |_, _| true)
            .records
            .is_empty()
    );

    // Its writer takes it back.
    let mut unshared = transcript(of_message(ANA, "m1"), json!({}));
    unshared.as_object_mut().unwrap().remove("share");
    share(&connection, PLUGIN, unshared).unwrap();
    let page = found(&stores, &everywhere(), &Query::default(), |_, _| true);
    assert_eq!(writers(&page), ["acme.other"]);
}

#[test]
fn what_the_reader_may_not_see_is_left_out() {
    let connection = archive();
    add_chat(&connection, ANA_LID);
    add_message(&connection, ANA_LID, "m3", 5);
    let of_bia = json!({"source": {"message": of_message(BIA, "m1")}});
    let of_ana = json!({"source": {"message": of_message(ANA_LID, "m3")}});
    let elsewhere = json!({"source": {"message": {"account": "2", "chat": ANA, "id": "m1"}}});
    share(&connection, PLUGIN, transcript(of_chat(BIA), json!({}))).unwrap();
    // It is about one chat and came from another.
    share(&connection, PLUGIN, transcript(of_chat(ANA), of_bia)).unwrap();
    share(&connection, PLUGIN, transcript(json!("none"), of_ana)).unwrap();
    share(
        &connection,
        "acme.other",
        transcript(json!("none"), elsewhere),
    )
    .unwrap();
    let stores = [account(&connection)];
    let find = |sees: &dyn Fn(&str, &str) -> bool| {
        found(&stores, &everywhere(), &Query::default(), sees)
            .records
            .len()
    };
    assert_eq!(find(&|_, _| true), 3, "account 2 is not the reader's");
    assert_eq!(find(&|_, chat| chat != BIA), 1);
    // Ana's privacy id becomes a number, by which she is seen from then on.
    map_lid(&connection, true);
    lifecycle::chat_merged(&connection, ANA_LID, ANA).unwrap();
    assert_eq!(find(&|_, chat| chat == ANA), 1);
    // The message it came from is deleted.
    connection
        .execute("DELETE FROM messages WHERE id = 'm3'", [])
        .unwrap();
    lifecycle::message_deleted(&connection, &[ANA.to_owned()], "m3").unwrap();
    assert_eq!(find(&|_, chat| chat == ANA), 0);
}

#[test]
fn a_record_without_a_chat_needs_a_reader_that_sees_as_much_as_its_writer() {
    let accounts = |ids: &[&str]| Scope::Accounts(ids.iter().map(|&id| id.into()).collect());
    let chats = |ids: &[&str]| {
        let chats = ids
            .iter()
            .map(|&id| (id.into(), BTreeSet::from(["c".into()])));
        Scope::Chats(chats.collect::<BTreeMap<_, _>>())
    };
    for (reader, writer, account, expected) in [
        (Scope::EveryAccount, Scope::EveryAccount, Some("1"), true),
        (accounts(&["1"]), Scope::EveryAccount, Some("1"), true),
        (accounts(&["1"]), Scope::EveryAccount, Some("2"), false),
        (chats(&["1"]), chats(&["1"]), Some("1"), false),
        (Scope::EveryAccount, Scope::EveryAccount, None, true),
        (accounts(&["1", "2"]), Scope::EveryAccount, None, false),
        (accounts(&["1", "2"]), accounts(&["1"]), None, true),
        (accounts(&["1"]), accounts(&["1", "2"]), None, false),
        (accounts(&["1"]), chats(&["1"]), None, true),
    ] {
        let of = |scope: &Scope, locked| grant(scope.clone(), locked);
        let ask = |reader: &Grant, writer: &Grant| covers(reader, writer, account);
        let place = (&reader, &writer, account);
        assert_eq!(
            ask(&of(&reader, false), &of(&writer, false)),
            expected,
            "{place:?}"
        );
        assert!(!ask(&of(&reader, false), &of(&writer, true)), "{place:?}");
        assert_eq!(
            ask(&of(&reader, true), &of(&writer, true)),
            expected,
            "{place:?}"
        );
    }

    let app = Connection::open_in_memory().unwrap();
    let store = Store {
        account: None,
        connection: &app,
        folder: &NOWHERE,
    };
    for plugin in [PLUGIN, "acme.unknown"] {
        let writer = Writer {
            plugin,
            began: None,
        };
        let mut put = transcript(json!("none"), json!({}));
        put.as_object_mut().unwrap().remove("account");
        batch(store, &writer, &ops(json!([put]))).unwrap();
    }
    let page = found(&[store], &everywhere(), &Query::default(), |_, _| true);
    assert_eq!(writers(&page), [PLUGIN]);
    let one = grant(accounts(&["1"]), true);
    assert!(
        found(&[store], &one, &Query::default(), |_, _| true)
            .records
            .is_empty()
    );
}

#[test]
fn a_shared_record_is_what_its_type_says() {
    let connection = archive();
    connection
        .execute_batch("CREATE TABLE plugin_tickets (id TEXT, chat TEXT)")
        .unwrap();
    let on = |more: Value| share(&connection, PLUGIN, transcript(of_chat(ANA), more));
    for refused in [
        json!({"share": "acme.price"}),
        json!({"value": {"language": "en"}}),
        json!({"value": {"text": 1}}),
        json!({"share": null, "state": "read"}),
        json!({"share": null, "source": {"message": of_message(ANA, "m1")}}),
        json!({"source": {"message": of_message(ANA, "")}}),
        json!({"source": {"message": of_message(ANA, &"x".repeat(300))}}),
        json!({"owner": {"account": "1", "chat": ANA, "ticket": "t1"}}),
    ] {
        let error = on(refused.clone()).unwrap_err();
        assert_eq!(error.code, code::INVALID_PARAMS, "{refused}");
    }
    // A field of a later version of the type is no mistake.
    on(json!({"value": {"text": "a", "confidence": 1}})).unwrap();
    assert!(kind("parlo.receipt").is_none());

    let used = || count(&connection, "SELECT bytes FROM plugin_usage");
    let before = used();
    on(json!({"value": {"text": "a", "confidence": 1}})).unwrap();
    assert_eq!(used(), before);
    batch(
        account(&connection),
        &writer(None),
        &ops(json!([{"op": "delete", "owner": of_chat(ANA), "key": "transcript"}])),
    )
    .unwrap();
    assert_eq!(used(), 0);
}

#[test]
fn a_reader_needs_what_the_content_came_from() {
    let connection = archive();
    let mut grant = everywhere();
    grant.consent.capabilities.clear();
    let reader = Reader {
        plugin: READER,
        grant: &grant,
        sees: &|_, _| true,
        writer: &|_| None,
    };
    let stores = [account(&connection)];
    let refused = super::super::shared::list(&stores, &reader, &KINDS[0], &Query::default());
    assert_eq!(refused.unwrap_err().code, code::CAPABILITY_DENIED);
}

#[test]
fn a_page_of_a_type_reads_its_index() {
    let connection = archive();
    share(&connection, PLUGIN, transcript(of_chat(ANA), json!({}))).unwrap();
    let whose = Whose::Others {
        kind: "parlo.transcript",
        reader: READER,
    };
    let query = Query {
        after: Some(json!(["k", "1", "", "", ""]).to_string()),
        ..Query::default()
    };
    let (sql, bound) = store::select_for_tests(account(&connection), whose, &query);
    let plan: Vec<String> = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap()
        .query_map(rusqlite::params_from_iter(bound), |row| row.get(3))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let plan = plan.join("\n");
    assert!(
        plan.contains("plugin_records_by_share") && !plan.contains("B-TREE"),
        "{plan}"
    );
}
