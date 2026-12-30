//! What the external tools left: the list with its addresses, and what each
//! chat had of them.

use std::sync::atomic::{AtomicBool, Ordering};

use zeroize::Zeroizing;

use super::super::tools::PLUGIN;
use super::*;
use crate::plugins::exits::secrets::{Entry, Keyring, Locked};

/// `src/archive/tool_notes.rs` of `origin/feat/external-tools`.
const SQL: &str = "
CREATE TABLE IF NOT EXISTS tool_notes (
    id TEXT PRIMARY KEY,
    chat TEXT NOT NULL,
    at INTEGER NOT NULL,
    body TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS tool_notes_chat ON tool_notes(chat, at);
CREATE TABLE IF NOT EXISTS tool_mention_chats (
    chat TEXT PRIMARY KEY,
    since INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS tool_mention_tools (
    chat TEXT NOT NULL,
    tool TEXT NOT NULL,
    since INTEGER NOT NULL,
    PRIMARY KEY (chat, tool)
);
CREATE TABLE IF NOT EXISTS tool_orca_chats (
    chat TEXT NOT NULL,
    bot TEXT NOT NULL,
    orca_chat TEXT NOT NULL,
    PRIMARY KEY (chat, bot)
);
";
pub(crate) const ADDRESS: &str = "https://hooks.example.com/run?key=synthetic-5521";

/// The keys of `settings.json`.
pub(crate) fn old_tools() -> Value {
    json!({
        "tool_mentions": true,
        "external_tools": [
            {"name": " CRM ", "kind": "webhook", "target": ADDRESS, "answer": true,
             "auto_limit": 250, "auto_prefix": "CRM:"},
            {"name": "Helper", "kind": "orca", "target": "helper", "answer": false,
             "auto_limit": 3, "auto_prefix": ""},
        ],
    })
}

/// `chat` may ask the CRM since 100, and has a question that was answered and
/// one that was not. `other` may ask any tool since 50.
pub(crate) fn fill_tools(connection: &Connection, chat: &str, other: &str) {
    connection.execute_batch(SQL).unwrap();
    for (sql, values) in [
        ("tool_mention_tools VALUES (?1, 'crm', 100)", [chat, ""]),
        ("tool_mention_chats VALUES (?1, 50)", [other, ""]),
        (
            "tool_orca_chats VALUES (?1, 'helper', ?2)",
            [chat, "orca-7"],
        ),
    ] {
        let values = &values[..1 + usize::from(!values[1].is_empty())];
        connection
            .execute(
                &format!("INSERT INTO {sql}"),
                rusqlite::params_from_iter(values),
            )
            .unwrap();
    }
    for (id, kind) in [
        (
            "tool-note-1",
            json!({"kind": "query", "text": "@CRM is it paid?", "state": {"state": "answered"}}),
        ),
        (
            "tool-note-2",
            json!({"kind": "answer", "text": "Paid on Friday", "query": "tool-note-1"}),
        ),
        (
            "tool-note-3",
            json!({"kind": "query", "text": "@CRM and shipped?", "state": {"state": "waiting"}}),
        ),
    ] {
        let at = 1_700_000_070;
        let note = json!({"id": id, "chat": chat, "at": at, "tool": "CRM", "kind": kind});
        connection
            .execute(
                "INSERT INTO tool_notes VALUES (?1, ?2, ?3, ?4)",
                params![id, chat, at, note.to_string()],
            )
            .unwrap();
    }
}

/// With nothing but the tools.
fn profile() -> Profile {
    let profile = Profile::new();
    let mut old = serde_json::to_value(Settings::default()).unwrap();
    for (key, value) in old_tools().as_object().unwrap() {
        old[key] = value.clone();
    }
    std::fs::write(profile.dirs().settings_file(), old.to_string()).unwrap();
    fill_tools(profile.open().plugin_data(), ANA, CARLA_LID);
    profile
}

impl Profile {
    /// The ids of the CRM and of the helper.
    fn ids(&self) -> [String; 2] {
        let list = self.setting(PLUGIN, "tools").unwrap();
        let id = |at: usize| list[at]["id"].as_str().unwrap().to_owned();
        assert_eq!(list.as_array().unwrap().len(), 2);
        [id(0), id(1)]
    }

    fn address(&self, id: &str) -> Option<String> {
        let name = format!("plugin-secret/{PLUGIN}/tools/{id}/url");
        let kept = self.keyring.get(&name).unwrap()?;
        Some(String::from_utf8(kept.to_vec()).unwrap())
    }

    fn records(&self) -> Vec<String> {
        let mut dump = self.dump();
        dump.retain(|line| line.contains("external-tools."));
        dump
    }
}

#[test]
fn the_tools_come_with_their_addresses_chats_and_notes() {
    let mut profile = profile();
    profile.run().unwrap();
    let [crm, helper] = profile.ids();
    assert_eq!(
        profile.setting(PLUGIN, "tools").unwrap(),
        json!([
            {"id": crm, "kind": "webhook", "name": " CRM ", "bot": "", "answer": true,
             "limit": 100, "prefix": "CRM:"},
            {"id": helper, "kind": "orca", "name": "Helper", "bot": "helper", "answer": false,
             "limit": 3, "prefix": ""},
        ])
    );
    assert_eq!(profile.setting(PLUGIN, "mentions"), Some(true.into()));
    assert_eq!(profile.address(&crm).as_deref(), Some(ADDRESS));
    assert_eq!(profile.address(&helper), None);
    let allowed = |marks: Value| vec![("allowed".to_owned(), marks)];
    assert_eq!(
        profile.of_chat(PLUGIN, ANA),
        allowed(json!({crm.as_str(): {"since": 100_000}}))
    );
    assert_eq!(
        profile.of_chat(PLUGIN, CARLA_LID),
        allowed(json!({crm.as_str(): {"since": 50_000}, helper: {"since": 50_000}}))
    );
    let records = profile.records();
    for wanted in [
        "external-tools.chats/ 15550000001",
        "external-tools.chats/ 73@lid",
        r#""orca-chat":"orca-7""#,
    ] {
        assert!(records.iter().any(|line| line.contains(wanted)), "{wanted}");
    }

    // A tool the user removes stays removed.
    let mut list = profile.setting(PLUGIN, "tools").unwrap();
    crate::plugins::exits::list::remove(&mut list, &crm);
    settings::set_setting(
        &profile.database(),
        PLUGIN,
        "tools",
        None,
        Some(&list),
        |_| Ok(()),
    )
    .unwrap();
    profile.run().unwrap();
    assert_eq!(profile.setting(PLUGIN, "tools"), Some(list));
}

/// The address is in the settings file, where the feature had it, and nowhere
/// else that is not encrypted.
/// The user's questions and the answers go with the chat's messages, as the
/// feature had it. Who may ask stays: that is a setting.
#[test]
fn a_cleared_chat_takes_its_old_notes_and_keeps_who_may_ask() {
    let profile = profile();
    let archive = profile.open();
    let connection = archive.plugin_data();
    let rows = |table: &str| -> i64 {
        let of = format!("SELECT count(*) FROM {table}");
        connection.query_row(&of, [], |row| row.get(0)).unwrap()
    };
    let all = || {
        [
            "tool_notes",
            "tool_orca_chats",
            "tool_mention_tools",
            "tool_mention_chats",
        ]
        .map(rows)
    };
    assert_eq!(all(), [3, 1, 1, 1]);
    archive.clear_chat(BIA).unwrap();
    crate::plugins::data::lifecycle::settle(connection);
    assert_eq!(all(), [3, 1, 1, 1], "another chat's");
    // Up to a moment, with messages that stay.
    archive.clear_chat_through(ANA, 1, false).unwrap();
    crate::plugins::data::lifecycle::settle(connection);
    assert_eq!(all(), [0, 0, 1, 1]);
}

#[test]
fn an_address_is_in_no_setting_of_the_plugin() {
    let mut profile = profile();
    profile.run().unwrap();
    let (saved, _) = settings::settings(&profile.database()).unwrap();
    assert!(saved.iter().any(|saved| saved.plugin == PLUGIN));
    for saved in saved {
        assert!(!saved.value.to_string().contains("synthetic-5521"));
    }
}

#[test]
fn a_kill_between_any_two_steps_loses_no_tool_and_doubles_none() {
    let mut steps = 0;
    loop {
        let mut profile = profile();
        fuse::light(steps);
        let ended = profile.run();
        let burnt = fuse::burnt();
        fuse::remove();
        // What the start does with addresses of no item, once there are any
        // settings of plugins.
        let app = profile.database();
        let _ = crate::plugins::exits::secrets::sweep(&app, &profile.keyring);
        profile.run().unwrap();
        let [crm, helper] = profile.ids();
        assert_eq!(
            profile.address(&crm).as_deref(),
            Some(ADDRESS),
            "after {steps}"
        );
        assert_eq!(count(&app, "SELECT count(*) FROM plugin_secrets"), 1);
        assert_eq!(
            profile.of_chat(PLUGIN, CARLA_LID)[0].1,
            json!({crm: {"since": 50_000}, helper: {"since": 50_000}}),
            "after {steps}"
        );
        assert!(!profile.records().is_empty());
        if ended.is_ok() && !burnt {
            break;
        }
        steps += 1;
        assert!(steps < 200, "it never ends");
    }
    assert!(steps > 10, "only {steps} steps");
}

/// Refuses until it is opened.
#[derive(Default)]
struct Chest(Memory, AtomicBool);

impl Keyring for Chest {
    fn get(&self, entry: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Locked> {
        self.0.get(entry)
    }

    fn set(&self, entry: &str, secret: &[u8]) -> Result<(), Locked> {
        match self.1.load(Ordering::Relaxed) {
            true => self.0.set(entry, secret),
            false => Err(Locked),
        }
    }

    fn delete(&self, entry: &str) -> Result<(), Locked> {
        self.0.delete(entry)
    }
}

#[test]
fn a_locked_keyring_puts_it_off_and_what_the_user_adds_meanwhile_stays() {
    let profile = profile();
    snapshot::take(&profile.dirs()).unwrap();
    let app = profile.database();
    app::move_in(&app, &profile.plugins()).unwrap();
    let feature = left_to(PLUGIN).unwrap();
    let chest = Chest::default();
    let adopt = || app::adopt(&app, feature, &declared(feature), &[], &chest);
    let refused = adopt().unwrap_err();
    assert!(refused.retryable);
    assert_eq!(app::read(&app, PLUGIN).unwrap().1, Progress::Waiting);
    assert_eq!(profile.setting(PLUGIN, "tools"), None);

    let own = json!([{"id": "i_own", "name": "Mine", "kind": "webhook"}]);
    settings::set_setting(&app, PLUGIN, "tools", None, Some(&own), |_| Ok(())).unwrap();
    let off = Value::from(false);
    settings::set_setting(&app, PLUGIN, "mentions", None, Some(&off), |_| Ok(())).unwrap();
    let archive = profile.open();
    let connection = archive.plugin_data();
    let mark = json!({"i_own": {"since": 9}});
    settings::set_setting(
        connection,
        PLUGIN,
        "allowed",
        Some(ANA),
        Some(&mark),
        |_| Ok(()),
    )
    .unwrap();

    chest.1.store(true, Ordering::Relaxed);
    adopt().unwrap();
    let (old, state) = app::read(&app, PLUGIN).unwrap();
    assert_eq!(state, Progress::Written);
    let list = profile.setting(PLUGIN, "tools").unwrap();
    let names: Vec<_> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|item| &item["name"])
        .collect();
    assert_eq!(names, [" CRM ", "Helper", "Mine"]);
    assert_eq!(profile.setting(PLUGIN, "mentions"), Some(off));
    archive::adopt_chats(connection, feature, &old.app, None).unwrap();
    let crm = list[0]["id"].as_str().unwrap();
    assert_eq!(
        profile.of_chat(PLUGIN, ANA)[0].1,
        json!({"i_own": {"since": 9}, crm: {"since": 100_000}})
    );
    let entry = Entry::of_item(PLUGIN, "tools", crm, "url");
    let state = crate::plugins::exits::secrets::state(&chest, &entry);
    assert_eq!(state, crate::plugins::types::SecretState::Set);
}

/// A tool of a kind nobody knows was none for the feature either, and what the
/// host would refuse to ask is left out of the keyring.
#[test]
fn a_tool_that_does_not_read_keeps_no_other_from_coming() {
    let mut profile = profile();
    let mut old = old_tools();
    old["external_tools"] = json!([
        "text", {"name": "Odd", "kind": "pigeon"}, {"name": "Bare"},
        {"name": "Plain", "target": "http://example.com/hook"},
        {"name": "Home", "target": " http://192.168.0.10:5678/hook ", "auto_limit": -1},
    ]);
    std::fs::write(profile.dirs().settings_file(), old.to_string()).unwrap();
    let archive = profile.open();
    archive
        .plugin_data()
        .execute_batch("UPDATE tool_notes SET body = 'damaged' WHERE id = 'tool-note-1';")
        .unwrap();
    drop(archive);
    profile.run().unwrap();
    let list = profile.setting(PLUGIN, "tools").unwrap();
    let addresses: Vec<_> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            let id = item["id"].as_str().unwrap();
            (item["name"].as_str().unwrap(), profile.address(id))
        })
        .collect();
    let home = Some("http://192.168.0.10:5678/hook".to_owned());
    assert_eq!(addresses, [("Bare", None), ("Plain", None), ("Home", home)]);
    let archive = profile.open();
    let state = archive::state(archive.plugin_data(), PLUGIN).unwrap();
    assert_eq!(state, Some(State::Partly), "the damaged note stays");
}

/// Of the tools, and of features that have no plugin yet.
#[test]
fn a_save_keeps_every_key_this_parlo_does_not_know() {
    let profile = profile();
    let dirs = profile.dirs();
    let account = dirs.account(&AccountId::parse(ACCOUNT).unwrap());
    let mut old: Value =
        serde_json::from_slice(&std::fs::read(dirs.settings_file()).unwrap()).unwrap();
    old["mcp_server"] = json!(true);
    old["http_api_port"] = json!(8123);
    // One it reads under another name, and one it reads and never writes.
    let photos = old.as_object_mut().unwrap().remove("auto_download");
    assert!(photos.is_some());
    old["auto_download_images"] = json!(false);
    old["chat_lock_code"] = json!("0000");
    std::fs::write(dirs.settings_file(), old.to_string()).unwrap();
    std::fs::write(account.settings_file(), r#"{"some_feature": {"a": 1}}"#).unwrap();
    snapshot::take(&dirs).unwrap();
    for _ in 0..2 {
        let settings = Settings::load(&dirs.settings_file());
        settings.save(&dirs.settings_file()).unwrap();
        let of_account = AccountSettings::load(&account.settings_file());
        of_account.save(&account.settings_file()).unwrap();
    }
    let saved = std::fs::read(dirs.settings_file()).unwrap();
    let saved: Value = serde_json::from_slice(&saved).unwrap();
    for key in [
        "external_tools",
        "tool_mentions",
        "mcp_server",
        "http_api_port",
    ] {
        assert_eq!(saved[key], old[key], "{key}");
    }
    assert!(saved.get("auto_download_images").is_none());
    assert_eq!(saved["auto_download"], false);
    assert!(saved.get("chat_lock_code").is_none(), "it was hashed");
    assert!(Settings::load_checked(&dirs.settings_file()).1, "it reads");
    let saved = std::fs::read(account.settings_file()).unwrap();
    let saved: Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(saved["some_feature"], json!({"a": 1}));
}
