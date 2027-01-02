use std::path::PathBuf;
use std::sync::LazyLock;

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::blobs::{Files, Folder};
use super::lifecycle::{self, Opened};
use super::settings::{self as saved, setting, settings};
use super::store::{self, Refused, Store, Whose, get, target};
use super::trees::{
    self, Fingerprint, PAGE_QUERIES, StoredTree, TreeKey, chat_trees, default_trees, message_trees,
    set_tree,
};
use super::{BYTES_PER_PLUGIN, Error, ROWS_AT_ONCE, Writer, forget_plugin, forget_some};
use crate::plugins::manifest::{Setting, SettingScope, SettingType};
use crate::plugins::outbox::chat_owed;
use crate::plugins::types::{Op, Page, Query, Record, When, code};

mod blobs;
mod calls;
pub(crate) mod fuse;
mod records;
mod schedules;
mod shared;

/// For what keeps no file.
static NOWHERE: LazyLock<Folder> =
    LazyLock::new(|| Folder::new(PathBuf::from("no/such/folder"), Files::default()));

const ANA: &str = "15550000001@s.whatsapp.net";
const ANA_LID: &str = "71@lid";
const BIA: &str = "15550000002@s.whatsapp.net";
const PLUGIN: &str = "parlo.fixture";

/// The tables of `archive.rs` the plugin data reads, as upstream has them.
const ARCHIVE: &str = "
CREATE TABLE chats (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL
);
CREATE TABLE messages (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    timestamp INTEGER NOT NULL,
    content TEXT NOT NULL,
    from_me INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (chat, id)
);
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE chat_removals (chat TEXT PRIMARY KEY, through INTEGER NOT NULL);
CREATE TABLE lids (lid TEXT PRIMARY KEY, pn TEXT NOT NULL);
";

/// An account's archive with two chats of two messages each.
fn archive() -> Connection {
    let connection = Connection::open_in_memory().unwrap();
    connection.execute_batch(ARCHIVE).unwrap();
    for chat in [ANA, BIA] {
        add_chat(&connection, chat);
        add_message(&connection, chat, "m1", 10);
        add_message(&connection, chat, "m2", 20);
    }
    connection
}

fn add_chat(connection: &Connection, chat: &str) {
    connection
        .execute(
            "INSERT INTO chats (id, name, kind) VALUES (?1, 'Fixture', 'direct')",
            [chat],
        )
        .unwrap();
}

fn add_message(connection: &Connection, chat: &str, id: &str, at: i64) {
    connection
        .execute(
            "INSERT INTO messages (chat, id, timestamp, content) VALUES (?1, ?2, ?3, '{}')",
            params![chat, id, at],
        )
        .unwrap();
}

fn count(connection: &Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn account(connection: &Connection) -> Store<'_> {
    Store {
        account: Some("1"),
        connection,
        folder: &NOWHERE,
    }
}

fn set_setting(
    connection: &Connection,
    plugin: &str,
    key: &str,
    chat: Option<&str>,
    value: Option<&Value>,
) -> Result<(), Error> {
    saved::set_setting(connection, plugin, key, chat, value, |_| Ok(()))
}

/// A batch that names no blob.
fn batch(store: Store<'_>, writer: &Writer<'_>, ops: &[Op]) -> Result<(), Error> {
    store::batch(store, writer, ops, store.folder.nothing()).map_err(error)
}

fn error(refused: Refused) -> Error {
    match refused {
        Refused::Error(error) => error,
        Refused::Exists { .. } => panic!("there is one already"),
    }
}

/// A list of records that keep no file.
fn list(
    stores: &[Store<'_>],
    plugin: &str,
    query: &Query,
    allowed: impl FnMut(&str, &str) -> bool,
) -> Result<Page, Error> {
    let listed = store::list(stores, plugin, query, allowed)?;
    Ok(listed.told(|_| panic!("a file")))
}

fn writer(began: Option<i64>) -> Writer<'static> {
    Writer {
        plugin: PLUGIN,
        began,
    }
}

fn ops(ops: Value) -> Vec<Op> {
    serde_json::from_value(ops).unwrap()
}

fn of_chat(chat: &str) -> Value {
    json!({"account": "1", "chat": chat})
}

fn of_message(chat: &str, id: &str) -> Value {
    json!({"account": "1", "chat": chat, "id": id})
}

fn put(connection: &Connection, owner: Value, key: &str, value: Value) -> Result<(), Error> {
    put_since(connection, owner, key, value, None)
}

fn put_since(
    connection: &Connection,
    owner: Value,
    key: &str,
    value: Value,
    began: Option<i64>,
) -> Result<(), Error> {
    batch(
        account(connection),
        &writer(began),
        &ops(json!([{"op": "put", "account": "1", "owner": owner, "key": key, "value": value}])),
    )
}

fn read(connection: &Connection, owner: Value, key: &str) -> Option<Value> {
    let at = serde_json::from_value(json!({"account": "1", "owner": owner, "key": key})).unwrap();
    get(account(connection), PLUGIN, &at).unwrap()
}

fn says(text: &str) -> Fingerprint {
    Fingerprint::of("text", Some(text), None)
}

fn band(connection: &Connection, chat: &str, id: &str, tree: &str) -> Result<(), Error> {
    set_tree(
        connection,
        &writer(None),
        "message-band",
        TreeKey::Message {
            chat,
            id,
            content: says("hello"),
        },
        Some(tree),
    )
}

fn bands(connection: &Connection, chat: &str) -> Vec<String> {
    message_trees(connection, chat, &["m1", "m2"], |_| Some(says("hello")))
        .unwrap()
        .into_iter()
        .map(|band| band.tree)
        .collect()
}

/// A record, a tree and a setting for the chat, and a record and a tree for
/// each of its messages.
fn furnish(connection: &Connection, chat: &str) {
    put(connection, of_chat(chat), "note", json!("chat")).unwrap();
    set_tree(
        connection,
        &writer(None),
        "chat-menu",
        TreeKey::Chat(chat),
        Some("menu"),
    )
    .unwrap();
    set_setting(connection, PLUGIN, "auto", Some(chat), Some(&json!(true))).unwrap();
    for id in ["m1", "m2"] {
        put(connection, of_message(chat, id), "text", json!(id)).unwrap();
        band(connection, chat, id, id).unwrap();
    }
}

/// A declared switch, off by default.
fn switch(scope: SettingScope) -> Setting {
    Setting {
        key: "auto".into(),
        label: "Auto".into(),
        description: None,
        kind: SettingType::Bool,
        default: json!(false),
        scope,
        when: When::default(),
        enabled_when: None,
        shown_when: None,
        fields: Vec::new(),
        max: None,
        from: None,
        empty: None,
        unusable: None,
        choices: Vec::new(),
        range: None,
        placeholder: None,
        hidden: false,
        multiple: false,
        env: None,
    }
}

fn auto(connection: &Connection, chat: &str) -> Value {
    let declared = switch(SettingScope::Chat);
    setting(None, Some((connection, chat)), PLUGIN, &declared)
        .unwrap()
        .unwrap()
}

fn rows_of(connection: &Connection, chat: &str) -> i64 {
    lifecycle::settle(connection);
    connection
        .query_row(
            "SELECT (SELECT COUNT(*) FROM plugin_records WHERE chat = ?1)
                + (SELECT COUNT(*) FROM plugin_trees WHERE chat = ?1)
                + (SELECT COUNT(*) FROM plugin_settings WHERE chat = ?1)",
            [chat],
            |row| row.get(0),
        )
        .unwrap()
}

/// What `Archive` does to its own rows, before it calls the lifecycle.
fn remove_chat(connection: &Connection, chat: &str, through: i64, delete: bool) {
    connection
        .execute(
            "INSERT INTO chat_removals VALUES (?1, ?2)
             ON CONFLICT (chat) DO UPDATE SET through = MAX(through, excluded.through)",
            params![chat, through],
        )
        .unwrap();
    connection
        .execute(
            "DELETE FROM messages WHERE chat = ?1 AND timestamp <= ?2",
            params![chat, through],
        )
        .unwrap();
    if delete {
        connection
            .execute("DELETE FROM chats WHERE id = ?1", [chat])
            .unwrap();
    }
}

/// `put_lid` for a chat whose messages all move.
fn map_lid(connection: &Connection, move_rows: bool) {
    connection
        .execute(
            "INSERT INTO lids VALUES ('71', '15550000001')
             ON CONFLICT (lid) DO UPDATE SET pn = excluded.pn",
            [],
        )
        .unwrap();
    if move_rows {
        connection
            .execute(
                "INSERT OR IGNORE INTO messages SELECT ?2, id, timestamp, content, from_me
                 FROM messages WHERE chat = ?1",
                [ANA_LID, ANA],
            )
            .unwrap();
        connection
            .execute("DELETE FROM messages WHERE chat = ?1", [ANA_LID])
            .unwrap();
        connection
            .execute("DELETE FROM chats WHERE id = ?1", [ANA_LID])
            .unwrap();
    }
}

#[test]
fn a_profile_without_plugins_is_left_as_it_was() {
    let connection = archive();
    let before = count(&connection, "SELECT COUNT(*) FROM sqlite_master");
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Empty);
    lifecycle::message_deleted(&connection, &[ANA.to_owned()], "m1").unwrap();
    lifecycle::chat_cleared(&connection, ANA).unwrap();
    lifecycle::chat_deleted(&connection, ANA).unwrap();
    lifecycle::chat_merged(&connection, ANA_LID, ANA).unwrap();
    assert_eq!(read(&connection, of_chat(ANA), "note"), None);
    assert!(bands(&connection, ANA).is_empty());
    assert!(settings(&connection).unwrap().0.is_empty());
    let page = list(
        &[account(&connection)],
        PLUGIN,
        &Query::default(),
        |_, _| true,
    )
    .unwrap();
    assert!(page.records.is_empty() && page.after.is_none());
    lifecycle::account_unlinked(&connection).unwrap();
    assert_eq!(
        count(&connection, "SELECT COUNT(*) FROM sqlite_master"),
        before
    );
    assert_eq!(count(&connection, "SELECT COUNT(*) FROM meta"), 0);
}

#[test]
fn a_deleted_message_takes_its_own_data_only() {
    let connection = archive();
    furnish(&connection, ANA);
    furnish(&connection, BIA);
    connection
        .execute("DELETE FROM messages WHERE chat = ?1 AND id = 'm1'", [ANA])
        .unwrap();
    lifecycle::message_deleted(&connection, &[ANA_LID.to_owned(), ANA.to_owned()], "m1").unwrap();
    assert_eq!(read(&connection, of_message(ANA, "m1"), "text"), None);
    assert_eq!(bands(&connection, ANA), ["m2"]);
    assert!(read(&connection, of_message(ANA, "m2"), "text").is_some());
    assert!(read(&connection, of_chat(ANA), "note").is_some());
    assert_eq!(bands(&connection, BIA), ["m1", "m2"]);
    assert_eq!(
        put(&connection, of_message(ANA, "m1"), "text", json!("late"))
            .unwrap_err()
            .code,
        code::GONE
    );
}

#[test]
fn a_deleted_chat_takes_everything_and_refuses_what_comes_late() {
    let connection = archive();
    furnish(&connection, ANA);
    furnish(&connection, BIA);
    let kept = rows_of(&connection, BIA);
    remove_chat(&connection, ANA, 100, true);
    lifecycle::chat_deleted(&connection, ANA).unwrap();
    assert_eq!(rows_of(&connection, ANA), 0);
    assert_eq!(rows_of(&connection, BIA), kept);
    let refused = [
        put(&connection, of_chat(ANA), "note", json!(1)),
        band(&connection, ANA, "m1", "late"),
        set_setting(&connection, PLUGIN, "auto", Some(ANA), Some(&json!(true))),
    ];
    for result in refused {
        assert_eq!(result.unwrap_err().code, code::GONE);
    }
    assert_eq!(rows_of(&connection, ANA), 0);
    // Someone wrote again: the chat is back and can be written about.
    add_chat(&connection, ANA);
    put(&connection, of_chat(ANA), "note", json!(1)).unwrap();
}

#[test]
fn a_chat_with_neither_a_row_nor_a_removal_is_new() {
    let connection = archive();
    let new = "15550000009@s.whatsapp.net";
    put(&connection, of_chat(new), "note", json!(1)).unwrap();
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Kept);
    assert_eq!(read(&connection, of_chat(new), "note"), Some(json!(1)));
}

#[test]
fn a_cleared_chat_keeps_its_settings_and_what_its_kept_messages_have() {
    let connection = archive();
    furnish(&connection, ANA);
    // Up to 15: m2 is newer and stays.
    remove_chat(&connection, ANA, 15, false);
    lifecycle::chat_cleared(&connection, ANA).unwrap();
    assert_eq!(auto(&connection, ANA), json!(true));
    assert_eq!(read(&connection, of_chat(ANA), "note"), None);
    assert!(chat_trees(&connection, &[ANA]).unwrap().is_empty());
    assert_eq!(read(&connection, of_message(ANA, "m1"), "text"), None);
    assert!(read(&connection, of_message(ANA, "m2"), "text").is_some());
    assert_eq!(bands(&connection, ANA), ["m2"]);
}

/// It says that a setting is on, which a clear keeps.
#[test]
fn a_cleared_chat_keeps_its_mark_and_the_record_it_rests_on() {
    let connection = archive();
    let marks = |chat: &str| -> Vec<(String, String)> {
        let trees = chat_trees(&connection, &[chat]).unwrap();
        trees.into_iter().map(|t| (t.plugin, t.anchor)).collect()
    };
    let draw = |chat: &str, anchor: &str| {
        let key = TreeKey::Chat(chat);
        set_tree(&connection, &writer(None), anchor, key, Some("t")).unwrap();
    };
    for chat in [ANA, BIA] {
        put(&connection, of_chat(chat), "badge", json!(true)).unwrap();
        put(&connection, of_chat(chat), "note", json!("private")).unwrap();
        draw(chat, "chat-menu");
    }
    draw(ANA, "chat-badge@1");
    remove_chat(&connection, ANA, 100, false);
    lifecycle::chat_cleared(&connection, ANA).unwrap();
    lifecycle::chat_cleared(&connection, BIA).unwrap();
    assert_eq!(marks(ANA), [(PLUGIN.to_owned(), "chat-badge@1".to_owned())]);
    assert_eq!(read(&connection, of_chat(ANA), "badge"), Some(json!(true)));
    assert_eq!(read(&connection, of_chat(ANA), "note"), None);
    // Without a mark it is a record as any other.
    assert_eq!(read(&connection, of_chat(BIA), "badge"), None);
    assert!(marks(BIA).is_empty());

    remove_chat(&connection, ANA, 100, true);
    lifecycle::chat_deleted(&connection, ANA).unwrap();
    assert!(marks(ANA).is_empty());
    assert_eq!(read(&connection, of_chat(ANA), "badge"), None);
}

/// As a `ready`, which reads every account.
#[test]
fn a_delivery_about_every_account_files_nothing_that_was_cleared_meanwhile() {
    let (one, other) = (archive(), archive());
    let began = lifecycle::began();
    remove_chat(&other, ANA, 100, false);
    lifecycle::chat_cleared(&other, ANA).unwrap();
    let late = put_since(&other, of_chat(ANA), "note", json!(1), Some(began));
    assert_eq!(late.unwrap_err().code, code::GONE);
    put_since(&one, of_chat(ANA), "note", json!(1), Some(began)).unwrap();
}

#[test]
fn a_handler_running_while_its_chat_is_cleared_restores_nothing() {
    let connection = archive();
    let before = lifecycle::began();
    remove_chat(&connection, ANA, 100, false);
    lifecycle::chat_cleared(&connection, ANA).unwrap();
    for owner in [of_message(ANA, "m1"), of_chat(ANA)] {
        let error = put_since(&connection, owner, "text", json!("late"), Some(before)).unwrap_err();
        assert_eq!(error.code, code::GONE);
    }
    let late = set_tree(
        &connection,
        &writer(Some(before)),
        "chat-menu",
        TreeKey::Chat(ANA),
        Some("late"),
    );
    assert_eq!(late.unwrap_err().code, code::GONE);
    // Another chat is not affected, nor is the next delivery for this one.
    put_since(&connection, of_chat(BIA), "note", json!(1), Some(before)).unwrap();
    let after = lifecycle::began();
    put_since(&connection, of_chat(ANA), "note", json!(1), Some(after)).unwrap();
}

#[test]
fn a_handler_running_while_the_chat_is_cleared_and_mapped_restores_nothing() {
    let connection = archive();
    add_chat(&connection, ANA_LID);
    let before = lifecycle::began();
    lifecycle::chat_cleared(&connection, ANA_LID).unwrap();
    map_lid(&connection, true);
    lifecycle::chat_merged(&connection, ANA_LID, ANA).unwrap();
    let late = put_since(
        &connection,
        of_chat(ANA_LID),
        "note",
        json!(1),
        Some(before),
    );
    assert_eq!(late.unwrap_err().code, code::GONE);
}

#[test]
fn a_mapped_privacy_id_carries_its_data_to_the_number() {
    let connection = archive();
    connection
        .execute("DELETE FROM chats WHERE id = ?1", [ANA])
        .unwrap();
    connection
        .execute("DELETE FROM messages WHERE chat = ?1", [ANA])
        .unwrap();
    add_chat(&connection, ANA_LID);
    add_message(&connection, ANA_LID, "m1", 10);
    add_message(&connection, ANA_LID, "m2", 20);
    furnish(&connection, ANA_LID);
    map_lid(&connection, true);
    add_chat(&connection, ANA);
    lifecycle::chat_merged(&connection, ANA_LID, ANA).unwrap();
    assert_eq!(rows_of(&connection, ANA_LID), 0);
    assert_eq!(bands(&connection, ANA), ["m1", "m2"]);
    assert_eq!(auto(&connection, ANA), json!(true));
    // A plugin that still holds the old id reads and writes the same record.
    assert_eq!(
        read(&connection, of_message(ANA_LID, "m1"), "text"),
        Some(json!("m1"))
    );
    put(&connection, of_chat(ANA_LID), "note", json!("new")).unwrap();
    assert_eq!(read(&connection, of_chat(ANA), "note"), Some(json!("new")));
}

#[test]
fn of_two_merged_chats_the_last_write_stays() {
    let connection = archive();
    add_chat(&connection, ANA_LID);
    add_message(&connection, ANA_LID, "m1", 10);
    // `a` was last written under the privacy id, `b` under the number, and
    // each chat has one of its own.
    put(&connection, of_chat(ANA), "a", json!("old")).unwrap();
    put(&connection, of_chat(ANA_LID), "b", json!("old")).unwrap();
    put(&connection, of_chat(ANA_LID), "a", json!("new")).unwrap();
    put(&connection, of_chat(ANA), "b", json!("new")).unwrap();
    put(&connection, of_chat(ANA), "number", json!(1)).unwrap();
    put(&connection, of_chat(ANA_LID), "lid", json!(1)).unwrap();
    // Written again, a record is the newest whatever its first write was.
    put(&connection, of_message(ANA, "m1"), "text", json!("old")).unwrap();
    put(&connection, of_message(ANA_LID, "m1"), "text", json!("old")).unwrap();
    put(&connection, of_message(ANA, "m1"), "text", json!("new")).unwrap();
    band(&connection, ANA, "m1", "old").unwrap();
    band(&connection, ANA_LID, "m1", "new").unwrap();
    set_setting(&connection, PLUGIN, "auto", Some(ANA), Some(&json!(false))).unwrap();
    set_setting(
        &connection,
        PLUGIN,
        "auto",
        Some(ANA_LID),
        Some(&json!(true)),
    )
    .unwrap();
    map_lid(&connection, true);
    lifecycle::chat_merged(&connection, ANA_LID, ANA).unwrap();
    for (key, value) in [
        ("a", json!("new")),
        ("b", json!("new")),
        ("number", json!(1)),
        ("lid", json!(1)),
    ] {
        assert_eq!(read(&connection, of_chat(ANA), key), Some(value), "{key}");
    }
    assert_eq!(
        read(&connection, of_message(ANA, "m1"), "text"),
        Some(json!("new"))
    );
    assert_eq!(bands(&connection, ANA), ["new"]);
    assert_eq!(auto(&connection, ANA), json!(true));
    assert_eq!(rows_of(&connection, ANA_LID), 0);
}

#[test]
fn what_a_newer_parlo_wrote_is_neither_shown_nor_lost_nor_left_behind() {
    let connection = archive();
    add_chat(&connection, ANA_LID);
    for chat in [ANA, ANA_LID] {
        put(&connection, of_chat(chat), "note", json!("chat")).unwrap();
        super::calls::note(&connection, chat, "c1", 10, false).unwrap();
        connection
            .execute_batch(&format!(
                "INSERT INTO plugin_records (plugin, key, chat, message, ticket, call, value)
                 VALUES ('{PLUGIN}', 'note', '{chat}', '', 't1', '', '1'),
                    ('{PLUGIN}', 'note', '{chat}', '', '', 'c1', '2');
                 INSERT INTO plugin_trees (plugin, anchor, chat, message, call, item, tree)
                 VALUES ('{PLUGIN}', 'message-band', '{chat}', 'm1', '', '', NULL),
                    ('{PLUGIN}', 'message-band', '{chat}', '', 'c1', '', 'call'),
                    ('{PLUGIN}', 'timeline-band', '{chat}', '', '', 'i1', 'item');"
            ))
            .unwrap();
    }
    let listed = |query: &Query| {
        let store = [account(&connection)];
        list(&store, PLUGIN, query, |_, _| true).unwrap().records
    };
    assert!(bands(&connection, ANA).is_empty());
    assert!(chat_trees(&connection, &[ANA]).unwrap().is_empty());
    // Those of the chats, of their held sends and of their calls.
    assert_eq!(listed(&Query::default()).len(), 6);

    // Merged, each keeps its place beside the chat's own record.
    map_lid(&connection, true);
    lifecycle::chat_merged(&connection, ANA_LID, ANA).unwrap();
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Kept);
    assert_eq!(rows_of(&connection, ANA), 6);
    put(&connection, of_chat(ANA), "note", json!("new")).unwrap();
    assert_eq!(rows_of(&connection, ANA), 6);
    assert_eq!(read(&connection, of_chat(ANA), "note"), Some(json!("new")));

    remove_chat(&connection, ANA, 100, true);
    lifecycle::chat_deleted(&connection, ANA).unwrap();
    assert_eq!(rows_of(&connection, ANA), 0);
    assert_eq!(count(&connection, "SELECT bytes FROM plugin_usage"), 0);

    // An unlink here also takes the tables only a newer Parlo has.
    connection
        .execute_batch("CREATE TABLE plugin_tickets (id TEXT PRIMARY KEY, text TEXT NOT NULL)")
        .unwrap();
    lifecycle::account_unlinked(&connection).unwrap();
    let left = "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'plugin%'";
    assert_eq!(count(&connection, left), 0);
}

#[test]
fn a_message_the_merge_leaves_behind_takes_its_data_with_it() {
    let connection = archive();
    add_chat(&connection, ANA_LID);
    add_message(&connection, ANA_LID, "m3", 5);
    put(&connection, of_message(ANA_LID, "m3"), "text", json!(1)).unwrap();
    // The number's chat was cleared past m3, so it does not move.
    connection
        .execute("DELETE FROM messages WHERE id = 'm3'", [])
        .unwrap();
    map_lid(&connection, true);
    lifecycle::chat_merged(&connection, ANA_LID, ANA).unwrap();
    lifecycle::settle(&connection);
    assert_eq!(count(&connection, "SELECT COUNT(*) FROM plugin_records"), 0);
}

#[test]
fn a_merge_that_deletes_a_message_of_the_number_takes_its_data() {
    let connection = archive();
    furnish(&connection, ANA);
    // Deleted under the privacy id, which had no data of its own.
    connection
        .execute("DELETE FROM messages WHERE chat = ?1 AND id = 'm1'", [ANA])
        .unwrap();
    map_lid(&connection, true);
    lifecycle::chat_merged(&connection, ANA_LID, ANA).unwrap();
    assert_eq!(read(&connection, of_message(ANA, "m1"), "text"), None);
    assert_eq!(bands(&connection, ANA), ["m2"]);
}

#[test]
fn unlinking_clears_the_account_and_refuses_its_running_handlers() {
    let connection = archive();
    furnish(&connection, ANA);
    let before = lifecycle::began();
    connection
        .execute_batch(
            "CREATE TABLE transcriptions (chat TEXT); INSERT INTO transcriptions VALUES ('c');",
        )
        .unwrap();
    lifecycle::account_unlinked(&connection).unwrap();
    connection
        .execute_batch("DELETE FROM meta; DELETE FROM messages; DELETE FROM chats;")
        .unwrap();
    assert_eq!(read(&connection, of_chat(ANA), "note"), None);
    for owner in [of_chat(ANA), json!("none")] {
        let late = put_since(&connection, owner, "note", json!(1), Some(before));
        assert_eq!(late.unwrap_err().code, code::GONE);
    }
    // The next account starts clean, and its data survives a restart.
    put(&connection, json!("none"), "note", json!(2)).unwrap();
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Kept);
    assert_eq!(read(&connection, json!("none"), "note"), Some(json!(2)));
    // What the features that became plugins kept was the account's, too.
    assert_eq!(count(&connection, "SELECT COUNT(*) FROM transcriptions"), 0);
}

#[test]
fn an_unlink_by_another_program_wipes_at_the_next_start_and_a_first_start_does_not() {
    let connection = archive();
    // Data of a feature that is not a plugin yet, with no marker: nothing of
    // ours is here to wipe, and what is not ours stays.
    connection
        .execute_batch(
            "CREATE TABLE transcriptions (chat TEXT); INSERT INTO transcriptions VALUES ('c');",
        )
        .unwrap();
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Empty);
    furnish(&connection, ANA);
    let kept = rows_of(&connection, ANA);
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Kept);
    assert_eq!(rows_of(&connection, ANA), kept);

    // ZapFast unlinks and links again: `meta` was emptied and filled, and the
    // new account has the same chat.
    connection
        .execute_batch("DELETE FROM meta; INSERT INTO meta VALUES ('me_pn', 'fixture');")
        .unwrap();
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Wiped);
    assert_eq!(read(&connection, of_chat(ANA), "note"), None);
    assert!(bands(&connection, ANA).is_empty());
    assert_eq!(count(&connection, "SELECT COUNT(*) FROM transcriptions"), 1);

    put(&connection, of_chat(ANA), "note", json!("next")).unwrap();
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Kept);
    assert_eq!(read(&connection, of_chat(ANA), "note"), Some(json!("next")));
}

#[test]
fn opening_catches_up_with_what_another_program_changed() {
    let connection = archive();
    add_chat(&connection, ANA_LID);
    add_message(&connection, ANA_LID, "m3", 30);
    put(&connection, of_message(ANA_LID, "m3"), "text", json!("m3")).unwrap();
    set_setting(
        &connection,
        PLUGIN,
        "auto",
        Some(ANA_LID),
        Some(&json!(true)),
    )
    .unwrap();
    furnish(&connection, BIA);
    put(&connection, of_message(ANA, "m1"), "text", json!("m1")).unwrap();
    // It mapped one chat, deleted another, and deleted a message.
    map_lid(&connection, true);
    remove_chat(&connection, BIA, 100, true);
    connection
        .execute("DELETE FROM messages WHERE chat = ?1 AND id = 'm1'", [ANA])
        .unwrap();
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Kept);
    assert_eq!(
        read(&connection, of_message(ANA, "m3"), "text"),
        Some(json!("m3"))
    );
    assert_eq!(auto(&connection, ANA), json!(true));
    assert_eq!(rows_of(&connection, BIA), 0);
    assert_eq!(read(&connection, of_message(ANA, "m1"), "text"), None);
}

#[test]
fn a_rolled_back_removal_leaves_the_plugin_data_as_it_was() {
    let connection = archive();
    furnish(&connection, ANA);
    let began = lifecycle::began();
    let before = rows_of(&connection, ANA);
    connection.execute_batch("SAVEPOINT outer_batch").unwrap();
    remove_chat(&connection, ANA, 100, true);
    lifecycle::chat_deleted(&connection, ANA).unwrap();
    // Nothing of a plugin can take part in the user's transaction.
    let late = put(&connection, of_chat(BIA), "note", json!(1)).unwrap_err();
    assert_eq!(
        (late.code.as_str(), late.retryable),
        (code::UNAVAILABLE, true)
    );
    connection
        .execute_batch("ROLLBACK TO outer_batch; RELEASE outer_batch")
        .unwrap();
    assert_eq!(rows_of(&connection, ANA), before);
    // The chat was not emptied after all.
    put_since(&connection, of_chat(ANA), "note", json!(2), Some(began)).unwrap();
}

#[test]
fn a_batch_writes_all_or_nothing() {
    let connection = archive();
    put(&connection, of_chat(ANA), "keep", json!(1)).unwrap();
    let error = batch(
        account(&connection),
        &writer(None),
        &ops(json!([
            {"op": "delete", "owner": of_chat(ANA), "key": "keep"},
            {"op": "put", "owner": of_chat(ANA), "key": "new", "value": 1},
            {"op": "put", "owner": of_message(ANA, "gone"), "key": "text", "value": 1}
        ])),
    )
    .unwrap_err();
    assert_eq!(error.code, code::GONE);
    assert_eq!(error.detail, Some(json!({"op": 2})));
    assert_eq!(read(&connection, of_chat(ANA), "keep"), Some(json!(1)));
    assert_eq!(read(&connection, of_chat(ANA), "new"), None);
    // Tidying up after a removed message is not refused.
    batch(
        account(&connection),
        &writer(None),
        &ops(json!([{"op": "delete", "owner": of_message(ANA, "gone"), "key": "text"}])),
    )
    .unwrap();
}

#[test]
fn a_batch_and_its_plugin_have_limits() {
    let connection = archive();
    let store = account(&connection);
    let many = |count: usize, size: usize| {
        let value = "x".repeat(size);
        ops(Value::Array(
            (0..count)
                .map(|index| {
                    json!({"op": "put", "account": "1", "key": format!("k{index}"), "value": value})
                })
                .collect(),
        ))
    };
    batch(store, &writer(None), &many(500, 1)).unwrap();
    for refused in [many(501, 1), many(2, 600 * 1024)] {
        let error = batch(store, &writer(None), &refused).unwrap_err();
        assert_eq!(error.code, code::TOO_LARGE);
    }

    // One batch short of the limit, as if written before.
    connection
        .execute(
            "UPDATE plugin_usage SET bytes = ?1",
            [BYTES_PER_PLUGIN - 1000],
        )
        .unwrap();
    let error = put(&connection, json!("none"), "big", json!("x".repeat(2000))).unwrap_err();
    assert_eq!(error.code, code::TOO_LARGE);
    let error = band(&connection, ANA, "m1", &"x".repeat(2000)).unwrap_err();
    assert_eq!(error.code, code::TOO_LARGE);
    // Another plugin has its own room.
    let other = Writer {
        plugin: "acme.other",
        began: None,
    };
    batch(store, &other, &many(1, 2000)).unwrap();
}

#[test]
fn what_a_plugin_keeps_is_counted_through_every_way_it_goes() {
    let connection = archive();
    let kept = || {
        lifecycle::settle(&connection);
        count(
            &connection,
            "SELECT COALESCE((SELECT bytes FROM plugin_usage), 0)",
        )
    };
    furnish(&connection, ANA);
    let full = kept();
    furnish(&connection, ANA);
    assert_eq!(kept(), full, "writing the same again takes no more room");
    remove_chat(&connection, ANA, 15, false);
    lifecycle::chat_cleared(&connection, ANA).unwrap();
    assert!(kept() > 0 && kept() < full);
    remove_chat(&connection, ANA, 100, true);
    lifecycle::chat_deleted(&connection, ANA).unwrap();
    assert_eq!(kept(), 0);
}

#[test]
fn removing_a_plugin_with_its_data_leaves_the_others() {
    let connection = archive();
    furnish(&connection, ANA);
    let other = Writer {
        plugin: "acme.other",
        began: None,
    };
    let write = ops(json!([{"op": "put", "account": "1", "key": "k", "value": 1}]));
    batch(account(&connection), &other, &write).unwrap();
    forget_plugin(&connection, PLUGIN).unwrap();
    assert_eq!(rows_of(&connection, ANA), 0);
    assert_eq!(count(&connection, "SELECT COUNT(*) FROM plugin_records"), 1);
}

#[test]
fn many_small_records_reach_the_limit_too() {
    let connection = archive();
    let used = || count(&connection, "SELECT bytes FROM plugin_usage");
    put(&connection, of_message(ANA, "m1"), "a", json!(1)).unwrap();
    let one = used();
    // What SQLite needs for such a row and its place in two indexes.
    assert!(one >= 100 + 3 * (PLUGIN.len() + ANA.len()) as i64, "{one}");
    put(&connection, of_message(ANA, "m2"), "a", json!(1)).unwrap();
    assert_eq!(used(), 2 * one);
    connection
        .execute(
            "UPDATE plugin_usage SET bytes = ?1",
            [BYTES_PER_PLUGIN - one + 1],
        )
        .unwrap();
    let error = put(&connection, of_message(BIA, "m1"), "a", json!(1)).unwrap_err();
    assert_eq!(error.code, code::TOO_LARGE);
}

#[test]
fn a_plugin_is_forgotten_in_parts_that_go_on_after_a_crash() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("fixture.db");
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch(ARCHIVE).unwrap();
    let write = |plugin: &str, from: usize| {
        let puts = (from..from + ROWS_AT_ONCE)
            .map(|index| json!({"op": "put", "account": "1", "key": format!("k{index}"), "value": 1}))
            .collect();
        let writer = Writer {
            plugin,
            began: None,
        };
        batch(account(&connection), &writer, &ops(Value::Array(puts))).unwrap();
    };
    write(PLUGIN, 0);
    write(PLUGIN, ROWS_AT_ONCE);
    write("acme.other", 0);
    assert!(!forget_some(&connection, PLUGIN).unwrap());
    drop(connection);

    let connection = Connection::open(&path).unwrap();
    let left = |plugin: &str| {
        let sql = format!("SELECT COUNT(*) FROM plugin_records WHERE plugin = '{plugin}'");
        count(&connection, &sql) as usize
    };
    assert_eq!(left(PLUGIN), ROWS_AT_ONCE, "one part is on disk");
    forget_plugin(&connection, PLUGIN).unwrap();
    assert_eq!((left(PLUGIN), left("acme.other")), (0, ROWS_AT_ONCE));
    assert_eq!(count(&connection, "SELECT COUNT(*) FROM plugin_usage"), 1);
}

/// Makes every deletion of plugin data fail, until [`mend`].
fn break_deletes(connection: &Connection) {
    for table in ["plugin_records", "plugin_trees", "plugin_settings"] {
        connection
            .execute_batch(&format!(
                "CREATE TRIGGER broken_{table} BEFORE DELETE ON {table}
                 BEGIN SELECT RAISE(ABORT, 'broken'); END"
            ))
            .unwrap();
    }
}

fn mend(connection: &Connection) {
    for table in ["plugin_records", "plugin_trees", "plugin_settings"] {
        connection
            .execute_batch(&format!("DROP TRIGGER broken_{table}"))
            .unwrap();
    }
}

#[test]
fn a_reader_waits_for_the_writer_to_tidy_and_is_never_turned_off() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("fixture.db");
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
    writer.execute_batch(ARCHIVE).unwrap();
    for chat in [ANA, BIA] {
        add_chat(&writer, chat);
        add_message(&writer, chat, "m1", 10);
    }
    put(&writer, of_chat(BIA), "k", json!(1)).unwrap();
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
    let reader = Connection::open_with_flags(&path, flags).unwrap();
    let at = serde_json::from_value(json!({"account": "1", "owner": of_chat(BIA), "key": "k"}));
    let at = at.unwrap();
    assert_eq!(get(account(&reader), PLUGIN, &at).unwrap(), Some(json!(1)));

    // Two chats of one person became one, about which the plugin kept nothing.
    lifecycle::chat_merged(&writer, ANA_LID, ANA).unwrap();
    for _ in 0..2 {
        let error = get(account(&reader), PLUGIN, &at).unwrap_err();
        assert_eq!(error.code, code::UNAVAILABLE);
        assert!(error.retryable);
    }
    super::settled(&writer).unwrap();
    assert_eq!(get(account(&reader), PLUGIN, &at).unwrap(), Some(json!(1)));
}

#[test]
fn a_damaged_table_costs_the_plugin_data_and_never_the_archive() {
    use std::io::{Seek, SeekFrom, Write};

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("fixture.db");
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch(ARCHIVE).unwrap();
    for chat in [ANA, BIA] {
        add_chat(&connection, chat);
        add_message(&connection, chat, "m1", 10);
        add_message(&connection, chat, "m2", 20);
    }
    furnish(&connection, ANA);
    let size = count(&connection, "PRAGMA page_size") as usize;
    let pages: Vec<i64> = connection
        .prepare(
            "SELECT rootpage FROM sqlite_master WHERE tbl_name = 'plugin_records' AND rootpage > 0",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    drop(connection);
    let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    for page in pages {
        file.seek(SeekFrom::Start((page as u64 - 1) * size as u64))
            .unwrap();
        file.write_all(&vec![0xff; size]).unwrap();
    }
    drop(file);
    let messages = |connection: &Connection| count(connection, "SELECT COUNT(*) FROM messages");

    // Damaged while Parlo runs: the first to notice is not the user.
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch("SAVEPOINT batch").unwrap();
    add_message(&connection, BIA, "m3", 30);
    lifecycle::message_deleted(&connection, &[ANA.to_owned()], "m9").unwrap();
    lifecycle::chat_cleared(&connection, ANA).unwrap();
    connection.execute_batch("RELEASE batch").unwrap();
    lifecycle::settle(&connection);
    assert_eq!(messages(&connection), 5);
    connection
        .execute("DELETE FROM messages WHERE id = 'm3'", [])
        .unwrap();
    drop(connection);

    let connection = Connection::open(&path).unwrap();
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Off);
    assert_eq!(messages(&connection), 4);
    let page = message_trees(&connection, ANA, &["m1"], |_| Some(says("hello")));
    assert_eq!(page.unwrap_err().code, code::UNAVAILABLE);
    let refused = put(&connection, of_chat(BIA), "note", json!(1));
    assert_eq!(refused.unwrap_err().code, code::UNAVAILABLE);

    // What the user does goes through.
    connection.execute_batch("SAVEPOINT batch").unwrap();
    remove_chat(&connection, ANA, 100, true);
    lifecycle::chat_deleted(&connection, ANA).unwrap();
    connection.execute_batch("RELEASE batch").unwrap();
    assert_eq!(messages(&connection), 2);

    // The next number never sees the rows, whether or not Parlo restarts.
    lifecycle::account_unlinked(&connection).unwrap();
    connection.execute_batch("DELETE FROM meta").unwrap();
    let refused = put(&connection, of_chat(BIA), "note", json!(1));
    assert_eq!(refused.unwrap_err().code, code::UNAVAILABLE);
    drop(connection);
    let connection = Connection::open(&path).unwrap();
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Off);
    assert_eq!(messages(&connection), 2);
}

#[test]
fn a_crash_after_a_chat_is_deleted_leaves_its_rows_to_the_next_start() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("fixture.db");
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch(ARCHIVE).unwrap();
    add_chat(&connection, ANA);
    for start in [0, ROWS_AT_ONCE] {
        let puts = (start..start + ROWS_AT_ONCE)
            .map(|index| json!({"op": "put", "owner": of_chat(ANA), "key": format!("k{index}"), "value": 1}))
            .collect();
        batch(
            account(&connection),
            &writer(None),
            &ops(Value::Array(puts)),
        )
        .unwrap();
    }
    remove_chat(&connection, ANA, 100, true);
    lifecycle::chat_deleted(&connection, ANA).unwrap();
    // She wrote again before Parlo went down.
    add_chat(&connection, ANA);
    drop(connection);

    let connection = Connection::open(&path).unwrap();
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Kept);
    assert_eq!(count(&connection, "SELECT COUNT(*) FROM plugin_records"), 0);
    let owed = "SELECT COUNT(*) FROM meta WHERE key LIKE 'parlo_plugins_owed%'";
    assert_eq!(count(&connection, owed), 0);
}

#[test]
fn what_went_while_the_plugin_data_was_off_does_not_come_back() {
    let connection = archive();
    let cleo = "15550000003@s.whatsapp.net";
    for chat in [ANA_LID, cleo] {
        add_chat(&connection, chat);
        add_message(&connection, chat, "m1", 10);
        add_message(&connection, chat, "m2", 20);
    }
    for chat in [ANA_LID, BIA, cleo] {
        furnish(&connection, chat);
    }
    break_deletes(&connection);

    // The first failure is Bia's: cleared up to m1, in the user's transaction.
    connection.execute_batch("SAVEPOINT batch").unwrap();
    remove_chat(&connection, BIA, 15, false);
    lifecycle::chat_cleared(&connection, BIA).unwrap();
    connection.execute_batch("RELEASE batch").unwrap();
    // Then Cleo's chat is deleted and she writes again. A handler from before
    // that is still told so, for its session trees.
    let began = lifecycle::began();
    remove_chat(&connection, cleo, 100, true);
    lifecycle::chat_deleted(&connection, cleo).unwrap();
    assert!(lifecycle::emptied_since(&connection, cleo, Some(began)).unwrap());
    add_chat(&connection, cleo);
    add_message(&connection, cleo, "m9", 200);
    // Ana's privacy id is mapped, and her number's chat cleared after that.
    map_lid(&connection, true);
    lifecycle::chat_merged(&connection, ANA_LID, ANA).unwrap();
    lifecycle::chat_cleared(&connection, ANA).unwrap();
    for chat in [ANA, BIA, cleo] {
        let refused = put(&connection, of_chat(chat), "note", json!(1));
        assert_eq!(refused.unwrap_err().code, code::UNAVAILABLE);
    }

    // Still broken at the next start, then not.
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Off);
    mend(&connection);
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Kept);
    assert_eq!(rows_of(&connection, cleo), 0);
    assert_eq!(auto(&connection, cleo), json!(false));
    for chat in [ANA, BIA] {
        assert_eq!(read(&connection, of_chat(chat), "note"), None);
        assert!(chat_trees(&connection, &[chat]).unwrap().is_empty());
        assert_eq!(auto(&connection, chat), json!(true), "a clear keeps it");
        assert!(read(&connection, of_message(chat, "m2"), "text").is_some());
    }
    assert_eq!(read(&connection, of_message(BIA, "m1"), "text"), None);
    put(&connection, of_chat(cleo), "note", json!(1)).unwrap();
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Kept);
    assert_eq!(read(&connection, of_chat(cleo), "note"), Some(json!(1)));
}

#[test]
fn a_failure_the_user_took_back_leaves_the_plugin_data_on() {
    let connection = archive();
    furnish(&connection, ANA);
    let before = rows_of(&connection, ANA);
    break_deletes(&connection);
    connection.execute_batch("SAVEPOINT batch").unwrap();
    remove_chat(&connection, ANA, 100, true);
    lifecycle::chat_deleted(&connection, ANA).unwrap();
    connection
        .execute_batch("ROLLBACK TO batch; RELEASE batch")
        .unwrap();
    mend(&connection);
    assert_eq!(rows_of(&connection, ANA), before);
    assert_eq!(read(&connection, of_chat(ANA), "note"), Some(json!("chat")));
}

#[test]
fn messages_moved_out_of_a_list_leave_nothing_there() {
    let connection = archive();
    furnish(&connection, ANA);
    connection
        .execute("DELETE FROM messages WHERE chat = ?1 AND id = 'm1'", [ANA])
        .unwrap();
    lifecycle::messages_left(&connection, ANA).unwrap();
    assert_eq!(read(&connection, of_message(ANA, "m1"), "text"), None);
    assert_eq!(bands(&connection, ANA), ["m2"]);
    assert!(read(&connection, of_chat(ANA), "note").is_some());
}

#[test]
fn a_batch_names_one_account() {
    let mixed = ops(json!([
        {"op": "put", "account": "1", "key": "k", "value": 1},
        {"op": "put", "owner": {"account": "2", "chat": ANA}, "key": "k", "value": 1}
    ]));
    assert_eq!(target(&mixed).unwrap_err().code, code::INVALID_PARAMS);
    let app = ops(json!([{"op": "put", "key": "k", "value": 1}]));
    assert_eq!(target(&app).unwrap(), None);
    let owned = ops(json!([{"op": "put", "owner": of_chat(ANA), "key": "k", "value": 1}]));
    assert_eq!(target(&owned).unwrap(), Some("1"));

    let connection = archive();
    let other = batch(
        Store {
            account: Some("2"),
            connection: &connection,
            folder: &NOWHERE,
        },
        &writer(None),
        &owned,
    );
    assert_eq!(other.unwrap_err().code, code::INVALID_PARAMS);
}

/// Every page from the first, running `between` after each.
fn pages(stores: &[Store<'_>], query: &Query, mut between: impl FnMut(usize)) -> Vec<Record> {
    let mut query = query.clone();
    let mut all = Vec::new();
    for turn in 0.. {
        let Page { records, after } = list(stores, PLUGIN, &query, |_, _| true).unwrap();
        all.extend(records);
        between(turn);
        if after.is_none() {
            break;
        }
        query.after = after;
    }
    all
}

#[test]
fn ten_thousand_records_page_without_a_gap_or_a_repeat_while_one_is_added() {
    let connection = archive();
    let key = |index: usize| format!("k{index:05}");
    for start in (0..10_000).step_by(500) {
        let page = (start..start + 500)
            .map(|index| json!({"op": "put", "account": "1", "key": key(index), "value": index}))
            .collect();
        batch(
            account(&connection),
            &writer(None),
            &ops(Value::Array(page)),
        )
        .unwrap();
    }
    let query = Query {
        prefix: "k".into(),
        limit: Some(300),
        ..Query::default()
    };
    let all = pages(&[account(&connection)], &query, |turn| {
        if turn == 5 {
            // One before the cursor and one after it.
            for index in ["k00000a", "k09000a"] {
                put(&connection, json!("none"), index, json!("added")).unwrap();
            }
        }
    });
    let mut expected: Vec<String> = (0..10_000).map(key).collect();
    expected.insert(9001, "k09000a".into());
    let found: Vec<String> = all.into_iter().map(|record| record.at.key).collect();
    assert_eq!(found, expected);
}

#[test]
fn a_list_crosses_owners_and_accounts_in_key_order() {
    let app = Connection::open_in_memory().unwrap();
    let (one, two) = (archive(), archive());
    let stores = [
        Store {
            account: Some("2"),
            connection: &two,
            folder: &NOWHERE,
        },
        Store {
            account: None,
            connection: &app,
            folder: &NOWHERE,
        },
        account(&one),
    ];
    let put = |store: Store<'_>, owner: Value, key: &str| {
        let write = ops(json!([
            {"op": "put", "account": store.account, "owner": owner, "key": key, "value": 1}
        ]));
        batch(store, &writer(None), &write).unwrap();
    };
    put(stores[1], json!("none"), "b/1");
    for store in [stores[0], stores[2]] {
        let account = store.account.unwrap();
        put(store, json!("none"), "a/1");
        put(store, json!({"account": account, "chat": ANA}), "b/1");
        put(store, json!({"account": account, "chat": BIA}), "b/1");
        for id in ["m1", "m2"] {
            put(
                store,
                json!({"account": account, "chat": ANA, "id": id}),
                "b/1",
            );
        }
        put(store, json!("none"), "c");
    }
    let place = |record: &Record| {
        let at = serde_json::to_value(&record.at).unwrap();
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        [
            text(&at["key"]),
            text(&at["account"]),
            text(&at["owner"]["chat"]),
            text(&at["owner"]["id"]),
        ]
    };
    let every: Vec<[String; 4]> = pages(&stores, &Query::default(), |_| {})
        .iter()
        .map(place)
        .collect();
    assert_eq!(every.len(), 13);
    assert!(every.is_sorted(), "{every:?}");
    // One at a time gives the same, so a cursor inside one key works.
    let single = Query {
        limit: Some(1),
        ..Query::default()
    };
    let slowly: Vec<_> = pages(&stores, &single, |_| {}).iter().map(place).collect();
    assert_eq!(slowly, every);

    let ask = |query: Value, allowed: fn(&str, &str) -> bool| {
        list(
            &stores,
            PLUGIN,
            &serde_json::from_value(query).unwrap(),
            allowed,
        )
        .unwrap()
        .records
        .len()
    };
    assert_eq!(ask(json!({"prefix": "b/"}), |_, _| true), 9);
    assert_eq!(ask(json!({"account": "1"}), |_, _| true), 6);
    assert_eq!(ask(json!({"owner": of_message(ANA, "m1")}), |_, _| true), 1);
    assert_eq!(ask(json!({"owner": of_chat(ANA)}), |_, _| true), 1);
    assert_eq!(ask(json!({"owner": "none"}), |_, _| true), 5);
    // A chat the plugin may not see, in one account only.
    assert_eq!(
        ask(json!({}), |account, chat| (account, chat) != ("1", ANA)),
        10
    );
}

#[test]
fn a_page_of_large_records_is_cut_by_size() {
    let connection = archive();
    for index in 0..4 {
        let value = json!("x".repeat(400 * 1024));
        put(&connection, json!("none"), &format!("k{index}"), value).unwrap();
    }
    let store = [account(&connection)];
    let first = list(&store, PLUGIN, &Query::default(), |_, _| true).unwrap();
    assert_eq!(first.records.len(), 2);
    assert_eq!(pages(&store, &Query::default(), |_| {}).len(), 4);
}

#[test]
fn a_stored_band_is_not_drawn_for_other_content() {
    let connection = archive();
    band(&connection, ANA, "m1", "first").unwrap();
    band(&connection, ANA, "m2", "second").unwrap();
    let mut asked = Vec::new();
    let shown = message_trees(&connection, ANA, &["m1", "m2", "m3"], |id| {
        asked.push(id.to_owned());
        Some(says(if id == "m1" { "edited" } else { "hello" }))
    })
    .unwrap();
    assert_eq!(
        shown,
        [StoredTree {
            plugin: PLUGIN.into(),
            anchor: "message-band".into(),
            chat: ANA.into(),
            message: "m2".into(),
            item: None,
            call: None,
            tree: "second".into(),
        }]
    );
    asked.sort();
    assert_eq!(asked, ["m1", "m2"], "only messages with a tree are read");

    let voice = Fingerprint::of("audio", None, Some(&[1; 32]));
    assert_ne!(voice, Fingerprint::of("audio", None, Some(&[2; 32])));
    assert_ne!(voice, Fingerprint::of("revoked", None, None));
    assert_ne!(
        Fingerprint::of("image", Some("ab"), Some(b"c")),
        Fingerprint::of("image", Some("a"), Some(b"bc"))
    );
}

#[test]
fn a_tree_is_replaced_removed_and_found_by_its_key() {
    let connection = archive();
    band(&connection, ANA, "m1", "old").unwrap();
    band(&connection, ANA, "m1", "new").unwrap();
    assert_eq!(bands(&connection, ANA), ["new"]);
    let menu = |key: TreeKey<'_>, connection: &Connection, tree: Option<&str>| {
        set_tree(connection, &writer(None), "chat-menu", key, tree).unwrap();
    };
    menu(TreeKey::Chat(ANA), &connection, Some("ana"));
    menu(TreeKey::Chat(BIA), &connection, Some("bia"));
    assert_eq!(chat_trees(&connection, &[ANA, BIA]).unwrap().len(), 2);
    menu(TreeKey::Chat(ANA), &connection, None);
    let left = chat_trees(&connection, &[ANA, BIA]).unwrap();
    assert_eq!((left.len(), left[0].tree.as_str()), (1, "bia"));

    let app = Connection::open_in_memory().unwrap();
    menu(TreeKey::Default, &app, Some("every chat"));
    assert_eq!(default_trees(&app).unwrap()[0].tree, "every chat");
    let empty = set_tree(
        &connection,
        &writer(None),
        "chat-menu",
        TreeKey::Chat(""),
        Some("nobody's"),
    );
    assert_eq!(empty.unwrap_err().code, code::INVALID_PARAMS);
}

#[test]
fn the_narrowest_setting_wins_unless_the_app_switch_is_on() {
    let app = Connection::open_in_memory().unwrap();
    let connection = archive();
    let ask = |scope, chat: Option<&str>| {
        setting(
            Some(&app),
            chat.map(|chat| (&connection, chat)),
            PLUGIN,
            &switch(scope),
        )
        .map(Option::unwrap)
        .map_err(|error| error.code.clone())
    };
    let over = SettingScope::AppOverChat;
    assert_eq!(ask(over, Some(ANA)), Ok(json!(false)));
    set_setting(&connection, PLUGIN, "auto", Some(ANA), Some(&json!(true))).unwrap();
    assert_eq!(ask(over, Some(ANA)), Ok(json!(true)));
    assert_eq!(ask(over, Some(BIA)), Ok(json!(false)));
    assert_eq!(ask(over, None), Ok(json!(false)));
    // The chat's own choice waits under the app's and comes back after it.
    set_setting(&connection, PLUGIN, "auto", Some(BIA), Some(&json!(false))).unwrap();
    set_setting(&app, PLUGIN, "auto", None, Some(&json!(true))).unwrap();
    assert_eq!(ask(over, Some(BIA)), Ok(json!(true)));
    assert_eq!(ask(SettingScope::Chat, Some(BIA)), Ok(json!(false)));
    // A chat setting without a chat is a mistake, not an app setting.
    let nowhere = ask(SettingScope::Chat, None);
    assert_eq!(nowhere.unwrap_err(), code::INVALID_PARAMS);
    set_setting(&app, PLUGIN, "auto", None, None).unwrap();
    assert_eq!(ask(over, Some(BIA)), Ok(json!(false)));
    assert_eq!(settings(&connection).unwrap().0.len(), 2);
}

#[test]
fn loading_a_page_reads_an_index_not_the_table() {
    let connection = archive();
    furnish(&connection, ANA);
    let plan = |sql: &str, bound: &[&str]| -> String {
        connection
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(rusqlite::params_from_iter(bound), |row| {
                row.get::<_, String>(3)
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join("\n")
    };
    let [messages, chats] = PAGE_QUERIES;
    for plan in [
        plan(messages, &[ANA, r#"["m1"]"#]),
        plan(chats, &[r#"["c"]"#]),
    ] {
        assert!(
            plan.contains("SEARCH t USING INDEX") && plan.contains("(chat=? AND message=?)"),
            "{plan}"
        );
    }
    for query in [
        json!({"after": "[\"k\",\"1\",\"\",\"\"]"}),
        json!({"owner": of_message(ANA, "m1")}),
    ] {
        let query = serde_json::from_value(query).unwrap();
        let (sql, bound) =
            store::select_for_tests(account(&connection), Whose::Own(PLUGIN), &query);
        let bound: Vec<&str> = bound.iter().map(String::as_str).collect();
        let plan = plan(&sql, &bound);
        assert!(
            plan.contains("SEARCH plugin_records USING INDEX") && !plan.contains("B-TREE"),
            "{plan}"
        );
    }
}

#[test]
fn a_cleared_or_deleted_chat_takes_its_held_sends_when_no_plugin_keeps_anything() {
    let connection = archive();
    // As `outbox` makes it, which is not where a record is first written.
    connection
        .execute_batch("CREATE TABLE plugin_tickets (id TEXT)")
        .unwrap();
    for (step, chat) in [
        (lifecycle::chat_cleared as fn(&Connection, &str) -> _, ANA),
        (lifecycle::chat_deleted, BIA),
    ] {
        connection.execute_batch("SAVEPOINT batch").unwrap();
        step(&connection, chat).unwrap();
        connection
            .execute_batch("ROLLBACK TO batch; RELEASE batch")
            .unwrap();
        assert!(!chat_owed(&connection).unwrap(), "the user took it back");
        step(&connection, chat).unwrap();
        assert!(chat_owed(&connection).unwrap());
        connection.execute("DELETE FROM meta", []).unwrap();
    }
}

#[test]
fn a_held_send_goes_when_zapfast_clears_its_chat_after_a_merge_and_a_kill() {
    let connection = archive();
    connection
        .execute_batch("CREATE TABLE plugin_tickets (id TEXT)")
        .unwrap();
    add_chat(&connection, ANA_LID);
    remove_chat(&connection, ANA, 5, false);
    map_lid(&connection, true);
    lifecycle::chat_merged(&connection, ANA_LID, ANA).unwrap();
    // Parlo is killed here, and the next clear is not its own. What had been
    // cleared at the merge is what tells them apart.
    remove_chat(&connection, ANA, 100, false);
    let noted: String = connection
        .query_row(
            "SELECT value FROM meta WHERE key = 'parlo_outbox_moved/' || ?1",
            [ANA_LID],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(noted, "5");
}

#[test]
fn a_row_between_the_messages_keeps_its_place_and_goes_with_a_clear() {
    let connection = archive();
    let put = |item, at, tree: &str| {
        let key = TreeKey::Item {
            chat: ANA,
            item,
            at,
        };
        set_tree(
            &connection,
            &writer(None),
            "timeline-band@1",
            key,
            Some(tree),
        )
    };
    put("one", Some(5), "first").unwrap();
    put("two", Some(7), &"x".repeat(100 * 1024)).unwrap();
    put("one", Some(5), "again").unwrap();
    assert!(put("three", Some(9), &"x".repeat(129 * 1024)).is_err());
    let mut rows: Vec<_> = trees::item_trees(&connection, ANA)
        .unwrap()
        .into_iter()
        .map(|row| (row.item.unwrap(), row.tree.len()))
        .collect();
    rows.sort();
    let one = (("one".to_owned(), 5), 5);
    assert_eq!(rows, [one, (("two".to_owned(), 7), 100 * 1024)]);
    // The chat's own trees are read for its row, without these.
    assert!(chat_trees(&connection, &[ANA]).unwrap().is_empty());
    lifecycle::chat_cleared(&connection, ANA).unwrap();
    lifecycle::settle(&connection);
    assert!(trees::item_trees(&connection, ANA).unwrap().is_empty());
}
