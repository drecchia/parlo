use super::*;

fn option(connection: &Connection, option: &str, key: &str) -> Result<(), Refused> {
    let put = json!([
        {"op": "put", "account": "1", "key": "first", "value": 1},
        {"op": "put", "owner": of_chat(ANA), "key": key, "value": "new", option: true}
    ]);
    let store = account(connection);
    store::batch(store, &writer(None), &ops(put), NOWHERE.nothing())
}

#[test]
fn if_absent_finds_the_record_that_was_there_first_and_writes_nothing() {
    let connection = archive();
    option(&connection, "if-absent", "job").unwrap();
    assert_eq!(
        read(&connection, of_chat(ANA), "job"),
        Some(json!("new")),
        "there was none"
    );
    put(&connection, of_chat(ANA), "job", json!("old")).unwrap();
    batch(
        account(&connection),
        &writer(None),
        &ops(json!([{"op": "delete", "account": "1", "key": "first"}])),
    )
    .unwrap();
    let refused = option(&connection, "if-absent", "job").unwrap_err();
    let error = refused.told(|_| unreachable!());
    assert_eq!(error.code, code::EXISTS);
    assert_eq!(
        error.detail,
        Some(json!({"op": 1, "record": {
            "account": "1", "owner": of_chat(ANA), "key": "job", "value": "old"
        }}))
    );
    assert_eq!(read(&connection, json!("none"), "first"), None);

    // Twice in one batch, and with a chat that was cleared meanwhile.
    let twice = ops(json!([
        {"op": "put", "account": "1", "key": "k", "value": 1, "if-absent": true},
        {"op": "put", "account": "1", "key": "k", "value": 2, "if-absent": true}
    ]));
    let store = account(&connection);
    let refused = store::batch(store, &writer(None), &twice, NOWHERE.nothing()).unwrap_err();
    assert!(matches!(refused, Refused::Exists { op: 1, .. }));
    let began = lifecycle::began();
    lifecycle::chat_cleared(&connection, ANA).unwrap();
    let late = ops(json!([
        {"op": "put", "owner": of_chat(ANA), "key": "job", "value": 1, "if-absent": true}
    ]));
    let error = batch(store, &writer(Some(began)), &late).unwrap_err();
    assert_eq!(error.code, code::GONE);
}

#[test]
fn if_present_does_not_bring_back_what_a_clear_took() {
    let connection = archive();
    put(&connection, of_chat(ANA), "question", json!("asking")).unwrap();
    option(&connection, "if-present", "question").unwrap();
    remove_chat(&connection, ANA, 100, false);
    lifecycle::chat_cleared(&connection, ANA).unwrap();
    // No delivery says since when it writes: the record itself does.
    let error = error(option(&connection, "if-present", "question").unwrap_err());
    assert_eq!(
        (error.code.as_str(), &error.detail),
        (code::GONE, &Some(json!({"op": 1})))
    );
    assert_eq!(read(&connection, of_chat(ANA), "question"), None);
    let both = ops(json!([
        {"op": "put", "account": "1", "key": "k", "value": 1, "if-absent": true, "if-present": true}
    ]));
    let error = batch(account(&connection), &writer(None), &both).unwrap_err();
    assert_eq!(error.code, code::INVALID_PARAMS);
}

#[test]
fn a_key_has_at_most_512_bytes_and_no_nul() {
    let connection = archive();
    let longest = "é".repeat(256);
    put(&connection, json!("none"), &longest, json!(1)).unwrap();
    assert_eq!(read(&connection, json!("none"), &longest), Some(json!(1)));
    for key in ["", "a\0b", &format!("{longest}x")] {
        let error = put(&connection, json!("none"), key, json!(1)).unwrap_err();
        assert_eq!(error.code, code::INVALID_PARAMS);
        assert_eq!(error.detail, Some(json!({"op": 0})));
    }
    // One of before there was a limit can still go.
    let old = "k".repeat(600);
    connection
        .execute(
            "INSERT INTO plugin_records (plugin, key, chat, message, value)
             VALUES (?1, ?2, '', '', '1')",
            [PLUGIN, &old],
        )
        .unwrap();
    assert!(read(&connection, json!("none"), &old).is_some());
    let delete = ops(json!([{"op": "delete", "account": "1", "key": old}]));
    batch(account(&connection), &writer(None), &delete).unwrap();
    assert_eq!(read(&connection, json!("none"), &old), None);
}

/// The archive as phase 4 made it, with one record, tree and setting.
fn of_phase_4() -> Connection {
    let connection = archive();
    connection.execute_batch(super::super::SCHEMA).unwrap();
    connection
        .execute_batch(&format!(
            "INSERT INTO meta VALUES ('parlo_plugins', '1');
             INSERT INTO plugin_records (plugin, key, chat, message, value)
             VALUES ('{PLUGIN}', 'text', '{ANA}', 'm1', '\"hi\"');
             INSERT INTO plugin_settings (plugin, key, chat, value)
             VALUES ('{PLUGIN}', 'auto', '{ANA}', 'true');"
        ))
        .unwrap();
    connection
}

#[test]
fn the_tables_of_phase_4_gain_what_is_new_and_keep_what_they_have() {
    let connection = of_phase_4();
    let used = "SELECT bytes FROM plugin_usage";
    let before = count(&connection, used);
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Kept);
    assert_eq!(
        read(&connection, of_message(ANA, "m1"), "text"),
        Some(json!("hi"))
    );
    assert_eq!(auto(&connection, ANA), json!(true));
    assert_eq!(count(&connection, used), before);
    let schema = |connection: &Connection| -> Vec<String> {
        connection
            .prepare("SELECT name || ifnull(sql, '') FROM sqlite_master WHERE name LIKE 'plugin%' ORDER BY 1")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    let anew = archive();
    put(&anew, json!("none"), "k", json!(1)).unwrap();
    assert_eq!(schema(&connection), schema(&anew));
    assert_eq!(lifecycle::open(&connection).unwrap(), Opened::Kept, "once");
}

#[test]
fn a_reader_waits_until_the_old_tables_were_extended() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("fixture.db");
    let writer = of_phase_4();
    writer
        .execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();
    let writer = Connection::open(&path).unwrap();
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
    let reader = Connection::open_with_flags(&path, flags).unwrap();
    let ask = || list(&[account(&reader)], PLUGIN, &Query::default(), |_, _| true);
    let error = ask().unwrap_err();
    assert_eq!(
        (error.code.as_str(), error.retryable),
        (code::UNAVAILABLE, true)
    );
    super::super::settled(&writer).unwrap();
    assert_eq!(ask().unwrap().records.len(), 1);
}
