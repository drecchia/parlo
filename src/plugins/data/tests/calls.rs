//! What plugins keep of a call, while the row that shows it comes and goes.

use super::super::calls::{self, Known};
use super::*;

/// The one of Parlo's own rows for the call `id`.
fn own(id: &str) -> String {
    format!("{}{id}", crate::model::CALL_ENTRY_PREFIX)
}

fn add_entry(connection: &Connection, chat: &str, id: &str, at: i64, from_me: bool) {
    connection
        .execute(
            "INSERT INTO messages (chat, id, timestamp, content, from_me)
             VALUES (?1, ?2, ?3, '{\"kind\":\"call\"}', ?4)",
            params![chat, id, at, from_me],
        )
        .unwrap();
}

/// As the worker deletes one, for whatever reason.
fn delete(connection: &Connection, chat: &str, id: &str) {
    connection
        .execute(
            "DELETE FROM messages WHERE chat = ?1 AND id = ?2",
            [chat, id],
        )
        .unwrap();
    lifecycle::message_deleted(connection, &[chat.to_owned()], id).unwrap();
}

fn of_call(chat: &str, call: &str) -> Value {
    json!({"account": "1", "chat": chat, "call": call})
}

/// A call whose plugin wrote something, before any row shows it.
fn recorded(connection: &Connection, chat: &str, call: &str, began: i64) {
    calls::note(connection, chat, call, began, false).unwrap();
    put(connection, of_call(chat, call), "text", json!(call)).unwrap();
    set_tree(
        connection,
        &writer(None),
        "message-band",
        TreeKey::Call { chat, call },
        Some(call),
    )
    .unwrap();
}

fn shown_by(connection: &Connection, chat: &str, call: &str) -> Option<String> {
    calls::find(connection, chat, call).unwrap().unwrap().entry
}

#[test]
fn the_phones_own_row_takes_the_place_of_parlos_and_the_record_stays() {
    let connection = archive();
    recorded(&connection, ANA, "c1", 1_000);
    add_entry(&connection, ANA, &own("c1"), 1_000, false);
    calls::filed(&connection, ANA, 1_000).unwrap();
    assert_eq!(shown_by(&connection, ANA, "c1"), Some(own("c1")));

    // The phone's comes: `retire_local_call_twins`.
    add_entry(&connection, ANA, "PHONE", 1_004, false);
    calls::retired(&connection, ANA, &own("c1")).unwrap();
    delete(&connection, ANA, &own("c1"));
    calls::filed(&connection, ANA, 1_004).unwrap();
    assert_eq!(shown_by(&connection, ANA, "c1"), Some("PHONE".to_owned()));
    assert_eq!(
        read(&connection, of_call(ANA, "c1"), "text"),
        Some(json!("c1"))
    );
    assert_eq!(
        calls::of_page(&connection, ANA, &["PHONE", "m1"]).unwrap(),
        [("PHONE".to_owned(), "c1".to_owned())]
    );
    assert_eq!(calls::take_moved(&connection).len(), 1);
    assert!(calls::take_moved(&connection).is_empty());
    let trees = trees::call_trees(&connection, ANA, "c1").unwrap();
    assert_eq!(trees.len(), 1);

    // Either row names the same call, whoever still knows the old one.
    for id in ["PHONE".to_owned(), own("c1")] {
        assert_eq!(
            read(&connection, of_message(ANA, &id), "text"),
            Some(json!("c1"))
        );
    }
}

#[test]
fn a_phones_row_that_was_first_shows_the_call_that_is_noted_later() {
    let connection = archive();
    add_entry(&connection, ANA, "PHONE", 1_010, false);
    // Ours, and not near enough.
    add_entry(&connection, ANA, "OURS", 1_000, true);
    add_entry(&connection, ANA, "LATER", 1_400, false);
    recorded(&connection, ANA, "c1", 1_000);
    assert_eq!(shown_by(&connection, ANA, "c1"), Some("PHONE".to_owned()));
    assert_eq!(
        calls::find(&connection, ANA, "c2").unwrap(),
        None::<Known>,
        "nothing made it"
    );
}

#[test]
fn two_calls_in_a_row_each_keep_their_own() {
    let connection = archive();
    recorded(&connection, ANA, "c1", 1_000);
    recorded(&connection, ANA, "c2", 1_060);
    add_entry(&connection, ANA, "SECOND", 1_061, false);
    calls::filed(&connection, ANA, 1_061).unwrap();
    add_entry(&connection, ANA, "FIRST", 1_001, false);
    calls::filed(&connection, ANA, 1_001).unwrap();
    assert_eq!(shown_by(&connection, ANA, "c1"), Some("FIRST".to_owned()));
    assert_eq!(shown_by(&connection, ANA, "c2"), Some("SECOND".to_owned()));
}

#[test]
fn a_call_the_user_deletes_or_clears_takes_its_records_along() {
    let connection = archive();
    recorded(&connection, ANA, "c1", 1_000);
    add_entry(&connection, ANA, "PHONE", 1_000, false);
    calls::filed(&connection, ANA, 1_000).unwrap();
    assert_eq!(rows_of(&connection, ANA), 2);
    delete(&connection, ANA, "PHONE");
    assert_eq!(rows_of(&connection, ANA), 0);
    assert_eq!(calls::find(&connection, ANA, "c1").unwrap(), None);
    // Too late: it is not made again by an answer that was slow.
    let refused = put(&connection, of_call(ANA, "c1"), "text", json!(1)).unwrap_err();
    assert_eq!(refused.code, code::GONE);

    // One no row shows goes with the chat it is in.
    recorded(&connection, ANA, "c2", 2_000);
    recorded(&connection, BIA, "c3", 2_000);
    remove_chat(&connection, ANA, 3_000, false);
    lifecycle::chat_cleared(&connection, ANA).unwrap();
    assert_eq!(rows_of(&connection, ANA), 0);
    assert_eq!(calls::find(&connection, ANA, "c2").unwrap(), None);
    assert_eq!(rows_of(&connection, BIA), 2);
}

#[test]
fn a_call_goes_along_when_a_chat_gets_its_number() {
    let connection = archive();
    add_chat(&connection, ANA_LID);
    recorded(&connection, ANA_LID, "c1", 1_000);
    add_entry(&connection, ANA_LID, "PHONE", 1_000, false);
    calls::filed(&connection, ANA_LID, 1_000).unwrap();
    assert_eq!(
        shown_by(&connection, ANA_LID, "c1"),
        Some("PHONE".to_owned())
    );
    map_lid(&connection, true);
    lifecycle::chat_merged(&connection, ANA_LID, ANA).unwrap();
    assert_eq!(shown_by(&connection, ANA, "c1"), Some("PHONE".to_owned()));
    assert_eq!(
        read(&connection, of_call(ANA, "c1"), "text"),
        Some(json!("c1"))
    );
    assert_eq!(rows_of(&connection, ANA), 2);
}

/// Official ZapFast on the same archive retires Parlo's row without a word.
#[test]
fn what_another_program_changed_is_put_right_when_the_archive_is_opened() {
    let connection = archive();
    recorded(&connection, ANA, "c1", 1_000);
    recorded(&connection, ANA, "c2", 5_000);
    for (call, at) in [("c1", 1_000), ("c2", 5_000)] {
        add_entry(&connection, ANA, &own(call), at, false);
        calls::filed(&connection, ANA, at).unwrap();
        assert_eq!(shown_by(&connection, ANA, call), Some(own(call)));
        connection
            .execute("DELETE FROM messages WHERE id = ?1", [own(call)])
            .unwrap();
    }
    // The first got the phone's row; the second was deleted by the user.
    add_entry(&connection, ANA, "PHONE", 1_003, false);
    lifecycle::open(&connection).unwrap();
    assert_eq!(shown_by(&connection, ANA, "c1"), Some("PHONE".to_owned()));
    assert_eq!(calls::find(&connection, ANA, "c2").unwrap(), None);
    assert_eq!(rows_of(&connection, ANA), 2);
}

#[test]
fn a_record_of_a_call_is_listed_with_the_call_as_its_owner() {
    let connection = archive();
    recorded(&connection, ANA, "c1", 1_000);
    put(&connection, of_chat(ANA), "text", json!("chat")).unwrap();
    let store = [account(&connection)];
    let all = list(&store, PLUGIN, &Query::default(), |_, _| true).unwrap();
    let owners: Vec<Value> = all
        .records
        .iter()
        .map(|record| serde_json::to_value(&record.at.owner).unwrap())
        .collect();
    assert_eq!(owners.len(), 2);
    assert!(owners.contains(&of_call(ANA, "c1")), "{owners:?}");
    // Page by page neither comes twice nor is left out.
    let mut query = Query {
        limit: Some(1),
        ..Query::default()
    };
    let mut seen = 0;
    loop {
        let page = list(&store, PLUGIN, &query, |_, _| true).unwrap();
        seen += page.records.len();
        query.after = page.after;
        if query.after.is_none() {
            break;
        }
    }
    assert_eq!(seen, 2);
}
