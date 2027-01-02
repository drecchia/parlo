//! Made-up profiles as each feature's branch leaves them: its settings as it
//! serializes them, its tables as its own SQL makes them, in an archive under
//! SQLCipher.

pub(crate) mod history;
pub(crate) mod tools;

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};

use super::app::{self, State as Progress};
use super::archive::{self, State};
use super::{FEATURES, Feature, Rows, compiled_in, left_to, snapshot};
use crate::archive::Archive;
use crate::archive::tests::message;
use crate::llm_providers::{Kind, Provider, ProviderId, keys};
use crate::model::AccountId;
use crate::paths::AppDirs;
use crate::plugins::data::Error;
use crate::plugins::data::blobs::{Files, Folder};
use crate::plugins::data::store::{self, Refused, Store};
use crate::plugins::data::{Writer, settings};
use crate::plugins::host::exits::Memory;
use crate::plugins::manifest::{self, Setting, Source};
use crate::plugins::outbox::tests::fuse;
use crate::plugins::outbox::{Kind as Send, Outbox, State as Held};
use crate::plugins::types::Op;
use crate::settings::{AccountSettings, Settings};

pub(crate) const TRANSCRIPTION: &str = "parlo.remote-transcription";
pub(crate) const TRANSLATION: &str = "parlo.translation";
pub(crate) const TONE: &str = "parlo.tone-guard";

const ANA: &str = "15550000001@s.whatsapp.net";
const BIA: &str = "15550000002@s.whatsapp.net";
/// Has a number since, `CARLA`.
const CARLA_LID: &str = "73@lid";
const CARLA: &str = "15550000003@s.whatsapp.net";
const KEY: [u8; 32] = [7; 32];
const ACCOUNT: &str = "1";
const SECRET: &str = "sk-or-synthetic-0123456789";

/// `src/archive.rs` of `origin/feat/remote-transcription`.
const TRANSCRIPTION_SQL: &str = "
CREATE TABLE IF NOT EXISTS transcriptions (
    chat TEXT NOT NULL,
    message TEXT NOT NULL,
    text TEXT NOT NULL,
    provider_kind TEXT NOT NULL,
    model TEXT NOT NULL,
    source_sha256 TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (chat, message)
);
-- Parlo (fork): chats chosen one by one for automatic transcription (#92).
CREATE TABLE IF NOT EXISTS auto_transcribe_chats (
    chat TEXT PRIMARY KEY NOT NULL
);
";

/// `src/archive/translations.rs` of `origin/feat/translation`.
const TRANSLATION_SQL: &str = "
DROP TRIGGER IF EXISTS parlo_delete_translations;
DROP TABLE IF EXISTS parlo_translations;
CREATE TABLE IF NOT EXISTS parlo_translations_v2 (
    chat TEXT NOT NULL,
    message TEXT NOT NULL,
    target TEXT NOT NULL COLLATE NOCASE,
    source TEXT NOT NULL,
    text TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (chat, message, target)
);
CREATE TRIGGER IF NOT EXISTS parlo_delete_translations_v2 AFTER DELETE ON messages BEGIN
    DELETE FROM parlo_translations_v2 WHERE chat = OLD.chat AND message = OLD.id;
END;
";

/// `src/archive/tone_guard.rs` of `origin/feat/tone-guard`.
const TONE_SQL: &str = "
CREATE TABLE IF NOT EXISTS parlo_tone_guard (
    id TEXT PRIMARY KEY,
    chat TEXT NOT NULL,
    text TEXT NOT NULL,
    quote_id TEXT,
    quote_chat TEXT,
    mentions TEXT NOT NULL,
    editing TEXT,
    blocked INTEGER NOT NULL,
    reason TEXT,
    created_at INTEGER NOT NULL
);
CREATE TRIGGER IF NOT EXISTS parlo_tone_guard_chat_gone AFTER DELETE ON chats BEGIN
    DELETE FROM parlo_tone_guard WHERE chat = OLD.id;
END;
CREATE TABLE IF NOT EXISTS parlo_tone_guard_scenarios (
    chat TEXT PRIMARY KEY,
    scenario TEXT NOT NULL,
    compiled TEXT
);
CREATE TRIGGER IF NOT EXISTS parlo_tone_guard_scenario_chat_gone AFTER DELETE ON chats BEGIN
    DELETE FROM parlo_tone_guard_scenarios WHERE chat = OLD.id;
END;
";
const TONE_COLUMN: &str = "ALTER TABLE parlo_tone_guard ADD COLUMN scenario TEXT";

/// Why a text was blocked, as `Report::encode` of the branch writes it.
const REASON: &str = r#"{"checks":[{"question":"complies","passed":false,"expected":["true"],"detected":"false","confidence":0.04,"threshold":0.7}]}"#;

/// What the branch compiles of a scenario.
pub(crate) fn compiled(scenario: &str) -> Value {
    json!({
        "questions": {
            "questions": {"complies": {"type": "noul",
                "instructions": "Does it respect the scenario?",
                "criteria": {"true": "Formal and friendly", "false": "Rude"}}},
            "pass": {"complies": true},
        },
        "scenario": scenario, "model": "typesafe/jev-1.13", "source": "digest", "at": 7,
        "prompt": "",
    })
}

/// `settings.json` as the three branches together write it, with what an
/// earlier build of the tone guard kept of its own.
pub(crate) fn old_settings(provider: &str) -> Value {
    let mut old = serde_json::to_value(Settings::default()).unwrap();
    for (key, value) in json!({
        "transcription_llm_provider": provider,
        "transcription_migration": {"legacy_key": false, "choose_provider": false},
        "transcription_model": "large-v3",
        "transcription_auto": false,
        "translation": {
            "enabled": true, "provider": provider, "classifier_model": "classifier",
            "model": "translator", "my_language": "Portuguese (Brazil)",
            "preview_before_send": false, "recent": ["English", "French"],
            "usage": {"calls": 120, "tokens": 8841},
        },
        "tone_guard": {
            "enabled": true, "all_chats": false, "provider": null, "classifier_model": "",
            "scenario": "Formal, always friendly", "compiled": compiled("Formal, always friendly"),
            "threshold": 0.83, "threshold_model": "typesafe/jev-1.13",
            "mode": "block_and_rewrite", "fail_open": false, "allow_send_anyway": true,
            "rewrite_provider": null, "rewrite_model": "rewriter", "rewrite_prompt": "Be kind",
            "preparation_model": "preparer", "base_url": "",
        },
    })
    .as_object()
    .unwrap()
    {
        old[key] = value.clone();
    }
    old
}

pub(crate) fn old_account_settings() -> Value {
    json!({
        "translation_chats": {
            ANA: {"on": true, "contact": "English", "mine": "Portuguese"},
            BIA: {"on": false, "contact": "French", "mine": ""},
        },
        "tone_guard_chats": [ANA, CARLA_LID],
    })
}

/// What the branches' own code had written to an archive with these chats.
pub(crate) fn fill(connection: &Connection, chats: [&str; 3]) {
    let [ana, bia, carla] = chats;
    connection.execute_batch(TRANSCRIPTION_SQL).unwrap();
    connection.execute_batch(TRANSLATION_SQL).unwrap();
    connection.execute_batch(TONE_SQL).unwrap();
    connection.execute_batch(TONE_COLUMN).unwrap();
    for (chat, id, text) in [(ana, "m1", "Said Ana"), (carla, "m1", "Said Carla")] {
        connection
            .execute(
                "INSERT INTO transcriptions (chat, message, text, provider_kind, model, source_sha256, created_at)
                 VALUES (?1, ?2, ?3, 'openai', 'whisper-1', 'aaa', 100)",
                [chat, id, text],
            )
            .unwrap();
    }
    connection
        .execute(
            "INSERT INTO auto_transcribe_chats (chat) VALUES (?1)",
            [bia],
        )
        .unwrap();
    for (chat, id, target, text, at) in [
        (ana, "m1", "English", Some("Hello"), 5),
        (ana, "m1", "French", Some("Salut"), 9),
        (ana, "m2", "English", None, 6),
        (carla, "m1", "English", Some("Bye"), 7),
    ] {
        connection
            .execute(
                "INSERT INTO parlo_translations_v2 (chat, message, target, source, text, created_at)
                 VALUES (?1, ?2, ?3, '9f2c', ?4, ?5)",
                params![chat, id, target, text, at],
            )
            .unwrap();
    }
    for (chat, scenario, compiled) in [
        (bia, "Casual", Some(compiled("Casual").to_string())),
        (carla, "Strict", None),
    ] {
        connection
            .execute(
                "INSERT INTO parlo_tone_guard_scenarios (chat, scenario, compiled) VALUES (?1, ?2, ?3)",
                params![chat, scenario, compiled],
            )
            .unwrap();
    }
    hold(
        connection,
        "tg-1700000000000-1",
        ana,
        "seu @5511 idiota",
        true,
    );
    hold(
        connection,
        "tg-1700000000000-2",
        carla,
        "still being checked",
        false,
    );
}

/// `Archive::hold_tone_guard` of the branch.
pub(crate) fn hold(connection: &Connection, id: &str, chat: &str, text: &str, blocked: bool) {
    connection
        .execute(
            "INSERT INTO parlo_tone_guard
                 (id, chat, text, quote_id, quote_chat, mentions, editing, blocked, reason, created_at,
                  scenario)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                id,
                chat,
                text,
                blocked.then_some("q"),
                None::<String>,
                r#"["5511@s.whatsapp.net"]"#,
                (!blocked).then_some("e"),
                blocked,
                blocked.then_some(REASON),
                1_700_000_000_i64,
                blocked.then_some("Casual"),
            ],
        )
        .unwrap();
}

struct Profile {
    folder: tempfile::TempDir,
    providers: Vec<Provider>,
    /// Of the plugins' addresses.
    keyring: Memory,
}

impl Profile {
    fn dirs(&self) -> AppDirs {
        AppDirs::under(self.folder.path())
    }

    fn plugins(&self) -> PathBuf {
        self.dirs().state.join("plugins")
    }

    fn archive_file(&self) -> PathBuf {
        self.dirs()
            .account(&AccountId::parse(ACCOUNT).unwrap())
            .archive_db()
    }

    /// As a build with the three features leaves it.
    fn new() -> Self {
        let provider = Provider {
            name: "Work".into(),
            kind: Kind::OpenAi,
            endpoint: "https://api.openai.com/v1".into(),
            ..Provider::default()
        };
        let profile = Self {
            folder: tempfile::tempdir().unwrap(),
            providers: vec![provider],
            keyring: Memory::default(),
        };
        let dirs = profile.dirs();
        dirs.ensure().unwrap();
        let account = dirs.account(&AccountId::parse(ACCOUNT).unwrap());
        account.ensure().unwrap();
        let old = old_settings(profile.providers[0].id.as_str());
        std::fs::write(dirs.settings_file(), old.to_string()).unwrap();
        std::fs::write(account.settings_file(), old_account_settings().to_string()).unwrap();
        let archive = profile.open();
        for chat in [ANA, BIA, CARLA_LID] {
            archive.ensure_chat(chat, "Fixture").unwrap();
            for id in ["m1", "m2"] {
                archive
                    .insert_message(&message(chat, id, 10, false), None)
                    .unwrap();
            }
        }
        fill(archive.plugin_data(), [ANA, BIA, CARLA_LID]);
        profile
    }

    fn open(&self) -> Archive {
        Archive::open_encrypted_for_test(&self.archive_file(), &KEY).unwrap()
    }

    /// The plugins' database, as the files' thread has it.
    fn database(&self) -> Connection {
        std::fs::create_dir_all(self.plugins()).unwrap();
        Connection::open(self.plugins().join("data.db")).unwrap()
    }

    /// All that Parlo does from a start until its plugins are done, one thing
    /// after the other. Stops where the fuse burns.
    fn run(&mut self) -> Result<(), Error> {
        snapshot::take(&self.dirs()).map_err(|_| Error::new("killed", ""))?;
        // The window reads the settings, and any change saves them.
        let settings = Settings::load(&self.dirs().settings_file());
        if fuse::burnt() {
            return Err(Error::new("killed", ""));
        }
        settings.save(&self.dirs().settings_file()).unwrap();
        let account = AccountId::parse(ACCOUNT).unwrap();
        std::fs::write(self.dirs().account(&account).settings_file(), "{}").unwrap();
        let archive = self.open();
        let archive = archive.plugin_data();
        let database = self.database();
        for feature in &FEATURES {
            app::move_in(&database, &self.plugins())?;
            let new = app::adopt(
                &database,
                feature,
                &declared(feature),
                &self.providers,
                &self.keyring,
            )?;
            self.providers.extend(new);
            let (old, state) = app::read(&database, feature.plugin)?;
            if state != Progress::Written {
                continue;
            }
            archive::adopt_chats(archive, feature, &old.app, old.accounts.get(ACCOUNT))?;
            let partly = file_all(&database, archive, feature, &old.app)?;
            archive::finish(archive, feature, partly, false)?;
            app::set_state(&database, feature.plugin, Progress::Finished)?;
        }
        Ok(())
    }

    /// Everything there is after an adoption, with the id a new provider got
    /// left out.
    fn dump(&self) -> Vec<String> {
        let archive = self.open();
        let mut dump = Vec::new();
        for (name, connection) in [
            ("app", &self.database()),
            ("archive", archive.plugin_data()),
        ] {
            for query in [
                "SELECT plugin || ' ' || key || ' ' || chat || ' ' || value FROM plugin_settings",
                "SELECT plugin || ' ' || key || ' ' || chat || ' ' || message || ' ' || ticket
                    || ' ' || value FROM plugin_records",
                "SELECT id || ' ' || chat || ' ' || kind || ' ' || state || ' ' || text || ' '
                    || findings FROM plugin_tickets",
                "SELECT ticket || ' ' || part || ' ' || state FROM plugin_ticket_parts",
                "SELECT name FROM sqlite_master WHERE name LIKE '%parlo_%'",
                "SELECT chat || ' ' || message || ' ' || text FROM transcriptions",
            ] {
                let Ok(mut rows) = connection.prepare(query) else {
                    continue;
                };
                let rows = rows.query_map([], |row| row.get::<_, String>(0)).unwrap();
                dump.extend(rows.map(|row| format!("{name}: {}", row.unwrap())));
            }
        }
        for (at, provider) in self.providers.iter().enumerate() {
            dump.push(format!("provider: {} {}", provider.name, provider.endpoint));
            for line in &mut dump {
                *line = line.replace(provider.id.as_str(), &format!("<provider {at}>"));
            }
        }
        // A ticket that was read and written again has its keys in order.
        for line in &mut dump {
            if let Some(at) = line.find(" [{")
                && let Ok(findings) = serde_json::from_str::<Value>(&line[at..])
            {
                *line = format!("{} {findings}", &line[..at]);
            }
        }
        dump.sort();
        dump
    }

    fn setting(&self, plugin: &str, key: &str) -> Option<Value> {
        let (saved, _) = settings::settings(&self.database()).unwrap();
        saved
            .into_iter()
            .find(|saved| saved.plugin == plugin && saved.key == key)
            .map(|saved| saved.value)
    }

    fn of_chat(&self, plugin: &str, chat: &str) -> Vec<(String, Value)> {
        let archive = self.open();
        let (saved, _) = settings::settings(archive.plugin_data()).unwrap();
        saved
            .into_iter()
            .filter(|saved| saved.plugin == plugin && saved.chat.as_deref() == Some(chat))
            .map(|saved| (saved.key, saved.value))
            .collect()
    }
}

/// The settings each plugin's real package declares.
fn declared(feature: &Feature) -> Vec<Setting> {
    let package: &[u8] = match feature.plugin {
        super::history::PLUGIN => include_bytes!(
            "../../../tests/fixtures/plugins/parlo.message-history-0.0.1.parlo-plugin"
        ),
        super::tools::PLUGIN => {
            include_bytes!(
                "../../../tests/fixtures/plugins/parlo.external-tools-0.0.1.parlo-plugin"
            )
        }
        super::calls::PLUGIN => include_bytes!(
            "../../../tests/fixtures/plugins/parlo.call-transcription-0.0.1.parlo-plugin"
        ),
        super::jobs::PLUGIN => {
            include_bytes!("../../../tests/fixtures/plugins/parlo.http-api-0.0.1.parlo-plugin")
        }
        "parlo.mcp" => {
            include_bytes!("../../../tests/fixtures/plugins/parlo.mcp-0.0.1.parlo-plugin")
        }
        TRANSCRIPTION => include_bytes!(
            "../../../tests/fixtures/plugins/parlo.remote-transcription-0.0.1.parlo-plugin"
        ),
        TRANSLATION => {
            include_bytes!("../../../tests/fixtures/plugins/parlo.translation-0.0.1.parlo-plugin")
        }
        _ => include_bytes!("../../../tests/fixtures/plugins/parlo.tone-guard-0.0.1.parlo-plugin"),
    };
    let package = manifest::unpack(package, Source::Official).unwrap();
    package.manifest.settings
}

/// Stands for a plugin that files each row as a record. Answers whether
/// something was withheld.
fn file_all(
    database: &Connection,
    archive: &Connection,
    feature: &Feature,
    old: &Value,
) -> Result<bool, Error> {
    let mut partly = false;
    // None of these keeps a file.
    let folder = Folder::new(PathBuf::from("no/such/folder"), Files::default());
    let kept = |done: Result<(), Refused>| {
        done.map_err(|refused| match refused {
            Refused::Error(error) => error,
            Refused::Exists { .. } => unreachable!("nothing asks for that"),
        })
    };
    let writer = Writer {
        plugin: feature.plugin,
        began: None,
    };
    let record = |owner: &Value, key: String, value: &Value| -> Op {
        serde_json::from_value(json!({"op": "put", "owner": owner, "key": key, "value": value}))
            .unwrap()
    };
    let none = json!("none");
    for item in feature.items {
        if let Rows::App(_) = item.rows {
            if let Some(row) = item.of_app(old) {
                let store = Store {
                    account: None,
                    connection: database,
                    folder: &folder,
                };
                let ops = [record(&none, item.name.into(), &row)];
                archive::step(|| kept(store::batch(store, &writer, &ops, folder.nothing())))?;
            }
            continue;
        }
        let mut after = 0;
        loop {
            let page = archive::page(archive, ACCOUNT, feature.plugin, item, after, |_| true)?;
            partly |= page.withheld;
            let ops: Vec<Op> = page
                .rows
                .iter()
                .map(|row| {
                    let owner = row.get("message").unwrap_or(&row["chat"]);
                    let target = row["target"].as_str().unwrap_or_default();
                    record(owner, format!("{}/{target}", item.name), row)
                })
                .collect();
            let store = Store {
                account: Some(ACCOUNT),
                connection: archive,
                folder: &folder,
            };
            archive::step(|| kept(store::batch(store, &writer, &ops, folder.nothing())))?;
            match page.after {
                Some(next) => after = next,
                None => break,
            }
        }
    }
    Ok(partly)
}

/// The tone guard's own key, as its first build saved it.
fn save_old_key() {
    keys::save_named(
        "tone-guard-api-key",
        &format!("https://openrouter.ai\n{SECRET}"),
    );
}

fn count(connection: &Connection, sql: &str) -> i64 {
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}

#[test]
fn this_build_has_none_of_the_features_and_other_plugins_replace_none() {
    for feature in &FEATURES {
        assert!(!compiled_in(feature.plugin));
        assert!(left_to(feature.plugin).is_some());
        // Only what its plugin declares receives a setting.
        let declared = declared(feature);
        let to = feature.app.iter().map(|(_, setting, _)| setting);
        let to = to.chain(feature.chat_tables.iter().map(|(.., setting)| setting));
        for setting in to.chain(feature.addresses.iter().map(|address| &address.setting)) {
            assert!(
                declared.iter().any(|known| known.key == **setting),
                "{} declares no {setting}",
                feature.plugin
            );
        }
        assert!(feature.is_untouched(&(feature.unused)()));
    }
    assert!(!compiled_in("parlo.sample"));
    assert!(left_to("parlo.sample").is_none());
}

#[test]
fn everything_arrives_and_a_second_time_changes_nothing() {
    save_old_key();
    let mut profile = Profile::new();
    profile.run().unwrap();
    let work = Value::from(profile.providers[0].id.as_str());
    for (plugin, key, value) in [
        (TRANSCRIPTION, "provider", work.clone()),
        (TRANSCRIPTION, "model", "large-v3".into()),
        (TRANSLATION, "enabled", true.into()),
        (TRANSLATION, "provider", work),
        (TRANSLATION, "classifier-model", "classifier".into()),
        (TRANSLATION, "model", "translator".into()),
        (TRANSLATION, "my-language", "Portuguese (Brazil)".into()),
        (TRANSLATION, "preview", false.into()),
        (TONE, "enabled", true.into()),
        (TONE, "guarded", false.into()),
        (TONE, "scenario", "Formal, always friendly".into()),
        (TONE, "threshold", 83.into()),
        (TONE, "mode", "block-and-rewrite".into()),
        (TONE, "allow-send-anyway", true.into()),
        (TONE, "rewrite-model", "rewriter".into()),
        (TONE, "rewrite-prompt", "Be kind".into()),
        (TONE, "preparation-model", "preparer".into()),
        // The address of its own became a provider, with its key.
        (TONE, "provider", profile.providers[1].id.as_str().into()),
    ] {
        assert_eq!(profile.setting(plugin, key), Some(value), "{plugin} {key}");
    }
    let of = |plugin, chat| profile.of_chat(plugin, chat);
    let text = |text: &str| Value::from(text);
    assert_eq!(of(TRANSCRIPTION, BIA), [("auto".into(), true.into())]);
    assert_eq!(
        of(TRANSLATION, ANA),
        [
            ("auto".to_owned(), true.into()),
            ("chat-language".to_owned(), text("Portuguese")),
            ("contact-language".to_owned(), text("English")),
        ]
    );
    assert_eq!(
        of(TRANSLATION, BIA),
        [("contact-language".to_owned(), text("French"))]
    );
    assert_eq!(of(TONE, ANA), [("guarded".to_owned(), true.into())]);
    assert_eq!(
        of(TONE, CARLA_LID),
        [
            ("chat-scenario".to_owned(), text("Strict")),
            ("guarded".to_owned(), true.into()),
        ]
    );
    let dump = profile.dump();
    for wanted in [
        r#"parlo.remote-transcription transcription.messages/ 73@lid m1"#,
        r#""text":"Said Ana""#,
        r#"translation.messages/French 15550000001@s.whatsapp.net m1"#,
        r#""calls":120"#,
        r#""languages":["English","French"]"#,
        r#"parlo.tone-guard tone-guard.compiled "#,
        r#"tone-guard.compiled-chats/ 15550000002@s.whatsapp.net"#,
        r#"provider: Tone guard https://openrouter.ai/api/v1"#,
    ] {
        assert!(
            dump.iter().any(|line| line.contains(wanted)),
            "{wanted} in {dump:#?}"
        );
    }

    profile.run().unwrap();
    assert_eq!(profile.dump(), dump);
    // The user chooses otherwise, and that stays.
    settings::set_setting(
        &profile.database(),
        TONE,
        "enabled",
        None,
        Some(&false.into()),
        |_| Ok(()),
    )
    .unwrap();
    profile.run().unwrap();
    assert_eq!(profile.setting(TONE, "enabled"), Some(false.into()));
}

#[test]
fn the_newest_translation_of_a_message_is_marked() {
    let profile = Profile::new();
    let archive = profile.open();
    let feature = left_to(TRANSLATION).unwrap();
    let item = feature.item("translation.messages").unwrap();
    let page = archive::page(archive.plugin_data(), ACCOUNT, TRANSLATION, item, 0, |_| {
        true
    });
    let rows: Vec<_> = page
        .unwrap()
        .rows
        .iter()
        .map(|row| {
            (
                row["target"].clone(),
                row["newest"].clone(),
                row["at"].clone(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("English".into(), false.into(), 5000.into()),
            ("French".into(), true.into(), 9000.into()),
            ("English".into(), false.into(), 6000.into()),
            ("English".into(), true.into(), 7000.into()),
        ]
    );
}

/// Ends Parlo after each step in turn, and lets the next start finish.
#[test]
fn killed_between_any_two_steps_nothing_is_lost_and_nothing_is_there_twice() {
    save_old_key();
    let mut whole = Profile::new();
    whole.run().unwrap();
    let whole_dump = whole.dump();
    let mut steps = 0;
    loop {
        let mut profile = Profile::new();
        fuse::light(steps);
        let ended = profile.run();
        let burnt = fuse::burnt();
        fuse::remove();
        // A provider reached Settings and was saved there, or did not.
        if steps % 2 == 0 {
            profile.providers.truncate(1);
        }
        for held in Outbox::open(profile.open().plugin_data()).tickets() {
            assert_eq!(held.state, Held::Parked, "after {steps}");
        }
        profile.run().unwrap();
        let (dump, made) = (profile.dump(), profile.providers.len());
        assert_eq!(dump, whole_dump, "after {steps} steps");
        assert_eq!(made, 2, "after {steps} steps");
        let key = keys::read(&profile.providers[1].id).unwrap().unwrap();
        assert_eq!(key.key.as_str(), SECRET);
        if ended.is_ok() && !burnt {
            break;
        }
        steps += 1;
        assert!(steps < 200, "it never ends");
    }
    assert!(steps > 20, "only {steps} steps");
}

/// Every place an adoption writes to that is not the keyring.
fn written(profile: &Profile) -> Vec<u8> {
    fn walk(folder: &Path, all: &mut Vec<u8>) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            if entry.path().is_dir() {
                walk(&entry.path(), all);
            } else {
                all.extend(std::fs::read(entry.path()).unwrap());
            }
        }
    }
    let mut all = Vec::new();
    walk(profile.folder.path(), &mut all);
    all.extend(profile.dump().join("\n").into_bytes());
    all
}

#[test]
fn a_key_moves_without_being_written_or_shown_and_the_old_one_stays() {
    save_old_key();
    let mut profile = Profile::new();
    snapshot::take(&profile.dirs()).unwrap();
    let feature = left_to(TONE).unwrap();
    let old = app::in_the_file(&profile.plugins(), TONE);
    let brings = app::brings(feature, &old, false, &profile.providers, 0, 2);
    let said = serde_json::to_string(&brings).unwrap();
    assert!(said.contains("The API key it kept for {address}"), "{said}");
    profile.run().unwrap();
    let made = &profile.providers[1];
    assert_eq!(
        (made.name.as_str(), made.kind),
        ("Tone guard", Kind::OpenRouter)
    );
    let saved = keys::read(&made.id).unwrap().unwrap();
    assert_eq!(
        (saved.origin.as_str(), saved.key.as_str()),
        ("https://openrouter.ai", SECRET)
    );
    let old = keys::read_named("tone-guard-api-key").unwrap().unwrap();
    assert_eq!(old.key.as_str(), SECRET, "a candidate deletes nothing");
    let written = written(&profile);
    for place in [said.as_bytes(), written.as_slice()] {
        let there = place
            .windows(SECRET.len())
            .any(|part| part == SECRET.as_bytes());
        assert!(!there);
    }
    // The user deletes the provider: it does not come back.
    profile.run().unwrap();
    profile.providers.truncate(1);
    profile.run().unwrap();
    assert_eq!(profile.providers.len(), 1);
}

#[test]
fn an_address_goes_to_the_provider_that_has_it_and_a_foreign_key_nowhere() {
    let openrouter = |name: &str| Provider {
        id: ProviderId::new(),
        name: name.into(),
        kind: Kind::OpenRouter,
        endpoint: "https://openrouter.ai/api/v1/".into(),
    };
    let translation = left_to(TRANSLATION).unwrap();
    let old = json!({"translation": {"provider": null, "base_url": ""}});
    let goes = |feature, old, providers: &[Provider]| -> Vec<String> {
        let goes = app::addresses(feature, old, providers).unwrap();
        goes.into_iter()
            .map(|(setting, goes)| match goes {
                app::Goes::To(provider) => format!("{setting} to {}", provider.name),
                app::Goes::New(provider) => format!("{setting} new {}", provider.name),
                app::Goes::Nowhere(address) => format!("{setting} nowhere {address}"),
            })
            .collect()
    };
    let nowhere = "provider nowhere https://openrouter.ai/api/v1";
    assert_eq!(goes(translation, &old, &[]), [nowhere]);
    assert_eq!(
        goes(translation, &old, &[openrouter("A")]),
        ["provider to A"]
    );
    let two = [openrouter("A"), openrouter("B")];
    assert_eq!(
        goes(translation, &old, &two),
        [nowhere],
        "either could be meant"
    );
    // One that was chosen since is not looked for.
    let chosen = json!({"translation": {"provider": "x", "base_url": ""}});
    assert!(goes(translation, &chosen, &two).is_empty());

    let transcription = left_to(TRANSCRIPTION).unwrap();
    let old = json!({"transcription_provider": "grok", "transcription_base_url": ""});
    assert_eq!(
        goes(transcription, &old, &[]),
        ["provider nowhere https://api.x.ai/v1"]
    );
    let old = json!({"transcription_provider": "none", "transcription_base_url": ""});
    assert!(goes(transcription, &old, &[]).is_empty());

    // The rewriting key was saved for another address than the one in force.
    let tone = left_to(TONE).unwrap();
    keys::save_named(
        "tone-guard-rewrite-api-key",
        "https://old.example\nsk-other",
    );
    let old = json!({"tone_guard": {"provider": null, "rewrite_provider": null,
        "rewrite_base_url": "https://new.example/v1"}});
    assert_eq!(
        goes(tone, &old, &[]),
        ["rewrite-provider nowhere https://new.example/v1"]
    );
}

#[test]
fn held_texts_become_held_sends_that_wait_for_the_user() {
    let profile = Profile::new();
    let archive = profile.open();
    let connection = archive.plugin_data();
    assert_eq!(
        count(connection, "SELECT count(*) FROM parlo_tone_guard"),
        0
    );
    let gone = "SELECT count(*) FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'parlo_%'";
    assert_eq!(count(connection, gone), 0);
    let outbox = Outbox::open(connection);
    let [blocked, checking] = outbox.tickets() else {
        panic!("{:?}", outbox.tickets());
    };
    assert_eq!(blocked.id, "tg-tg-1700000000000-1");
    assert_eq!((blocked.chat.as_str(), blocked.kind), (ANA, Send::Text));
    assert_eq!(blocked.text, "seu @5511 idiota");
    assert_eq!(blocked.typed, blocked.text);
    assert_eq!(blocked.mentions, ["5511@s.whatsapp.net"]);
    assert_eq!(blocked.quote.as_ref().unwrap().id, "q");
    assert_eq!(blocked.created_at, 1_700_000_000_000);
    assert_eq!(
        (checking.kind, checking.editing.as_deref()),
        (Send::Edit, Some("e"))
    );
    for (ticket, ids) in [
        (blocked, vec!["converted"]),
        (checking, vec!["converted", "interrupted"]),
    ] {
        assert_eq!(ticket.state, Held::Parked);
        let found: Vec<_> = ticket.findings.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(found, ids);
        assert!(ticket.findings[0].stops() && ticket.can_send());
        assert_eq!(ticket.parts.len(), 1);
    }
    let why: String = connection
        .query_row(
            "SELECT value FROM plugin_records WHERE plugin = ?1 AND key = 'held' AND ticket = ?2",
            [TONE, &blocked.id],
            |row| row.get(0),
        )
        .unwrap();
    let why: Value = serde_json::from_str(&why).unwrap();
    assert_eq!(why, json!({"reason": REASON, "scenario": "Casual"}));
}

#[test]
fn a_parlo_with_the_feature_in_between_leaves_no_text_twice_and_none_behind() {
    let profile = Profile::new();
    drop(profile.open());
    // It makes its tables and triggers again, and holds two more texts, one
    // under an id that is a ticket already: a copy of the archive came back.
    let archive = profile.open();
    let connection = archive.plugin_data();
    connection.execute_batch(TONE_SQL).unwrap();
    hold(
        connection,
        "tg-1700000000000-1",
        ANA,
        "seu @5511 idiota",
        true,
    );
    hold(connection, "tg-9-1", BIA, "a later one", true);
    drop(archive);
    let archive = profile.open();
    let texts: Vec<_> = Outbox::open(archive.plugin_data())
        .tickets()
        .iter()
        .map(|ticket| ticket.text.clone())
        .collect();
    assert_eq!(
        texts,
        ["seu @5511 idiota", "still being checked", "a later one"]
    );
    assert_eq!(
        count(
            archive.plugin_data(),
            "SELECT count(*) FROM parlo_tone_guard"
        ),
        0
    );
}

#[test]
fn a_held_text_with_broken_parts_is_kept_and_an_archive_with_broken_tables_opens() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("archive.db");
    let archive = Archive::open_encrypted_for_test(&file, &KEY).unwrap();
    archive.ensure_chat(ANA, "Ana").unwrap();
    // Before the feature had scenarios, with mentions that are no list, and a
    // row without an id.
    archive.plugin_data().execute_batch(TONE_SQL).unwrap();
    archive
        .plugin_data()
        .execute(
            "INSERT INTO parlo_tone_guard (id, chat, text, mentions, blocked, created_at)
             VALUES (NULL, ?1, 'kept', '{oops', 1, 99999999999999999)",
            [ANA],
        )
        .unwrap();
    drop(archive);
    let archive = Archive::open_encrypted_for_test(&file, &KEY).unwrap();
    let outbox = Outbox::open(archive.plugin_data());
    let [held] = outbox.tickets() else {
        panic!("{:?}", outbox.tickets());
    };
    assert_eq!((held.text.as_str(), held.mentions.len()), ("kept", 0));

    // Tables nobody knows this way.
    archive
        .plugin_data()
        .execute_batch(
            "DROP TABLE parlo_tone_guard;
             CREATE TABLE parlo_tone_guard (id TEXT, words TEXT);
             INSERT INTO parlo_tone_guard VALUES ('x', 'a text of another shape');
             CREATE TRIGGER parlo_tone_guard_chat_gone AFTER DELETE ON chats BEGIN
                 DELETE FROM parlo_tone_guard WHERE id = OLD.id; END;",
        )
        .unwrap();
    archive
        .plugin_data()
        .execute_batch(TRANSCRIPTION_SQL)
        .unwrap();
    drop(archive);
    let archive = Archive::open_encrypted_for_test(&file, &KEY).unwrap();
    let connection = archive.plugin_data();
    assert_eq!(
        count(connection, "SELECT count(*) FROM parlo_tone_guard"),
        1
    );
    assert_eq!(Outbox::open(connection).tickets().len(), 1);
    let refused = archive::adopt_chats(connection, left_to(TONE).unwrap(), &Value::Null, None);
    assert!(refused.is_err());
    // It costs the others nothing.
    let other = archive::adopt_chats(
        connection,
        left_to(TRANSCRIPTION).unwrap(),
        &Value::Null,
        None,
    );
    assert_eq!(other.unwrap(), State::Written);
    archive.delete_chat(ANA).unwrap();
}

#[test]
fn a_row_that_does_not_read_is_left_and_the_others_come() {
    let profile = Profile::new();
    let archive = profile.open();
    let connection = archive.plugin_data();
    connection
        .execute(
            "UPDATE transcriptions SET text = x'ff' WHERE chat = ?1",
            [ANA],
        )
        .unwrap();
    let feature = left_to(TRANSCRIPTION).unwrap();
    let item = &feature.items[0];
    let page = archive::page(connection, ACCOUNT, TRANSCRIPTION, item, 0, |_| true).unwrap();
    assert_eq!((page.rows.len(), page.withheld), (1, true));
    // One the plugin may not see is left too.
    let page = archive::page(connection, ACCOUNT, TRANSCRIPTION, item, 0, |_| false).unwrap();
    assert_eq!((page.rows.len(), page.withheld), (0, true));
    archive::finish(connection, feature, true, true).unwrap();
    assert_eq!(
        archive::state(connection, TRANSCRIPTION).unwrap(),
        Some(State::Partly)
    );
    assert_eq!(count(connection, "SELECT count(*) FROM transcriptions"), 2);
}

#[test]
fn what_is_long_comes_in_pages_without_a_gap() {
    let profile = Profile::new();
    let archive = profile.open();
    let connection = archive.plugin_data();
    for n in 0..450 {
        let id = format!("long-{n}");
        archive
            .insert_message(&message(BIA, &id, 10, false), None)
            .unwrap();
        connection
            .execute(
                "INSERT INTO transcriptions VALUES (?1, ?2, ?3, 'openai', 'w', 'a', 1)",
                [BIA, &id, &id],
            )
            .unwrap();
    }
    let item = &left_to(TRANSCRIPTION).unwrap().items[0];
    let (mut after, mut texts, mut pages) = (0, Vec::new(), 0);
    loop {
        let page =
            archive::page(connection, ACCOUNT, TRANSCRIPTION, item, after, |_| true).unwrap();
        pages += 1;
        texts.extend(
            page.rows
                .iter()
                .map(|row| row["text"].as_str().unwrap().to_owned()),
        );
        let Some(next) = page.after else { break };
        after = next;
    }
    assert_eq!((texts.len(), pages), (452, 3));
    texts.sort();
    texts.dedup();
    assert_eq!(texts.len(), 452);
}

#[test]
fn what_the_user_removes_meanwhile_takes_its_old_rows() {
    let profile = Profile::new();
    let archive = profile.open();
    let connection = archive.plugin_data();
    let rows = |table: &str, chat: &str| {
        count(
            connection,
            &format!("SELECT count(*) FROM {table} WHERE chat = '{chat}'"),
        )
    };
    let settle = || crate::plugins::data::lifecycle::settle(connection);
    archive.delete_message(ANA, "m2").unwrap();
    settle();
    assert_eq!(
        rows("parlo_translations_v2", ANA),
        2,
        "of the other message"
    );
    archive.clear_chat(BIA).unwrap();
    settle();
    assert_eq!(
        rows("auto_transcribe_chats", BIA),
        1,
        "a cleared chat keeps its switch"
    );
    assert_eq!(rows("parlo_tone_guard_scenarios", BIA), 1);
    archive.delete_chat(BIA).unwrap();
    // It comes back at once, and is a new one.
    archive.ensure_chat(BIA, "Bia").unwrap();
    settle();
    assert_eq!(rows("auto_transcribe_chats", BIA), 0);
    assert_eq!(rows("parlo_tone_guard_scenarios", BIA), 0);
    archive.delete_chat(ANA).unwrap();
    settle();
    assert_eq!(
        rows("transcriptions", ANA) + rows("parlo_translations_v2", ANA),
        0
    );

    // Its privacy id became a number, and nothing is lost by that.
    archive.put_lid("73", "15550000003").unwrap();
    settle();
    assert_eq!(rows("transcriptions", CARLA_LID), 1);
    let feature = left_to(TRANSCRIPTION).unwrap();
    let page = archive::page(
        connection,
        ACCOUNT,
        TRANSCRIPTION,
        &feature.items[0],
        0,
        |_| true,
    );
    assert_eq!(page.unwrap().rows[0]["message"]["chat"], CARLA);
    let old = json!({"tone_guard_chats": [CARLA_LID, BIA]});
    archive.delete_chat(BIA).unwrap();
    archive::adopt_chats(connection, left_to(TONE).unwrap(), &Value::Null, Some(&old)).unwrap();
    let (saved, _) = settings::settings(connection).unwrap();
    let chats: Vec<_> = saved
        .iter()
        .filter_map(|saved| saved.chat.as_deref())
        .collect();
    assert_eq!(
        chats,
        [CARLA, CARLA],
        "its scenario and its switch, and no removed chat's"
    );

    crate::plugins::data::lifecycle::account_unlinked(connection).unwrap();
    archive.clear().unwrap();
    for table in [
        "transcriptions",
        "auto_transcribe_chats",
        "parlo_translations_v2",
        "parlo_tone_guard_scenarios",
    ] {
        assert_eq!(
            count(connection, &format!("SELECT count(*) FROM {table}")),
            0,
            "{table}"
        );
    }
}

#[test]
fn the_official_zapfast_opens_and_uses_the_archive_afterwards() {
    let mut profile = Profile::new();
    profile.run().unwrap();
    // It knows neither the old tables nor the plugins', and no trigger of
    // either may run on its own.
    let path = profile.archive_file();
    let connection = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
    let key: String = KEY.iter().map(|byte| format!("{byte:02x}")).collect();
    connection
        .pragma_update(None, "key", format!("x'{key}'"))
        .unwrap();
    let foreign = "SELECT count(*) FROM sqlite_master
        WHERE type = 'trigger' AND tbl_name NOT LIKE 'plugin_%'";
    let fresh = Archive::in_memory().unwrap();
    assert_eq!(
        count(&connection, foreign),
        count(fresh.plugin_data(), foreign)
    );
    connection
        .execute("DELETE FROM messages WHERE chat = ?1 AND id = 'm1'", [ANA])
        .unwrap();
    connection
        .execute(
            "INSERT INTO chat_removals (chat, through) VALUES (?1, 99)",
            [BIA],
        )
        .unwrap();
    connection
        .execute("DELETE FROM chats WHERE id = ?1", [BIA])
        .unwrap();
    assert_eq!(
        connection
            .query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    drop(connection);
    // Back in Parlo, what went there is gone here.
    let archive = profile.open();
    let connection = archive.plugin_data();
    let transcripts = "SELECT count(*) FROM transcriptions";
    assert_eq!(count(connection, transcripts), 1);
    assert_eq!(
        count(connection, "SELECT count(*) FROM auto_transcribe_chats"),
        0
    );
}

#[test]
fn only_a_build_that_deletes_drops_the_old_tables_and_keys() {
    let mut profile = Profile::new();
    profile.run().unwrap();
    let archive = profile.open();
    let connection = archive.plugin_data();
    let tables = "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN
        ('transcriptions', 'auto_transcribe_chats', 'parlo_translations_v2', 'parlo_tone_guard',
         'parlo_tone_guard_scenarios')";
    assert_eq!(count(connection, tables), 5);
    connection
        .execute("DELETE FROM meta WHERE key LIKE 'parlo_legacy/%'", [])
        .unwrap();
    for feature in &FEATURES {
        archive::finish(connection, feature, false, true).unwrap();
    }
    // External tools, where this build has them, still read two of them.
    let read = super::WRITTEN.contains("external_tools");
    assert_eq!(count(connection, tables), if read { 2 } else { 0 });
    let read_ones = "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN
        ('transcriptions', 'auto_transcribe_chats')";
    assert_eq!(count(connection, read_ones), if read { 2 } else { 0 });
    keys::save_named("translation-api-key", "sk-old");
    let translation = left_to(TRANSLATION).unwrap();
    app::clean(&profile.database(), translation).unwrap();
    assert!(keys::read_named("translation-api-key").unwrap().is_none());
    let (_, state) = app::read(&profile.database(), TRANSLATION).unwrap();
    assert_eq!(state, Progress::Clean);
}

#[test]
fn the_settings_are_copied_before_a_save_drops_them_and_never_replaced() {
    let profile = Profile::new();
    let dirs = profile.dirs();
    snapshot::take(&dirs).unwrap();
    let kept = snapshot::read(&profile.plugins()).unwrap().unwrap();
    assert_eq!(kept.app.len(), 3);
    let old = old_settings(profile.providers[0].id.as_str());
    assert_eq!(kept.app[TONE]["tone_guard"], old["tone_guard"]);
    assert_eq!(kept.app[TRANSCRIPTION]["transcription_model"], "large-v3");
    assert_eq!(
        kept.accounts[ACCOUNT][TRANSLATION]["translation_chats"],
        old_account_settings()["translation_chats"]
    );
    let settings = Settings::load(&dirs.settings_file());
    settings.save(&dirs.settings_file()).unwrap();
    let saved = std::fs::read_to_string(dirs.settings_file()).unwrap();
    // For whoever goes back: the save kept every key as it was.
    let mut again: Value = serde_json::from_str(&saved).unwrap();
    for key in ["tone_guard", "translation", "transcription_model"] {
        assert_eq!(again[key], old[key]);
    }
    let account = dirs.account(&AccountId::parse(ACCOUNT).unwrap());
    let of_account = || -> Value {
        let settings = AccountSettings::load(&account.settings_file());
        settings.save(&account.settings_file()).unwrap();
        serde_json::from_slice(&std::fs::read(account.settings_file()).unwrap()).unwrap()
    };
    for (key, chats) in old_account_settings().as_object().unwrap() {
        assert_eq!(of_account()[key], *chats);
    }
    assert!(!snapshot::is_newer(&profile.plugins(), TONE));
    // An older Parlo in between changes one.
    again["tone_guard"] = json!({"enabled": false, "scenario": "another"});
    std::fs::write(dirs.settings_file(), again.to_string()).unwrap();
    snapshot::take(&dirs).unwrap();
    let after = snapshot::read(&profile.plugins()).unwrap().unwrap();
    assert_eq!((after.app, after.accounts), (kept.app, kept.accounts));
    assert!(
        snapshot::is_newer(&profile.plugins(), TONE),
        "and it is said"
    );
    assert!(!snapshot::is_newer(&profile.plugins(), TRANSLATION));

    // Said once.
    let paused = snapshot::paused(&profile.plugins(), |plugin| plugin == TRANSCRIPTION);
    assert_eq!(
        paused,
        [(TRANSLATION, "Translation"), (TONE, "Tone guard")],
        "one is a plugin already"
    );
    assert!(snapshot::paused(&profile.plugins(), |_| false).is_empty());
    snapshot::forget_account(&profile.plugins(), ACCOUNT);
    let left = snapshot::read(&profile.plugins()).unwrap().unwrap();
    assert!(left.accounts.is_empty() && left.app.len() == 3);
    for key in ["translation_chats", "tone_guard_chats"] {
        assert!(
            of_account()[key].is_null(),
            "an unlinked account's chats go"
        );
    }
}

/// The settings files keep the old keys, and are not taken over twice.
#[test]
fn what_was_moved_is_not_copied_again_at_the_next_start() {
    let mut profile = Profile::new();
    profile.run().unwrap();
    let dirs = profile.dirs();
    std::fs::write(
        dirs.settings_file(),
        old_settings(profile.providers[0].id.as_str()).to_string(),
    )
    .unwrap();
    snapshot::take(&dirs).unwrap();
    assert!(!snapshot::waits(&profile.plugins()));
    let dump = profile.dump();
    profile.run().unwrap();
    assert_eq!(profile.dump(), dump);
}

#[test]
fn settings_that_cannot_be_copied_are_copied_whole_or_parlo_does_not_start() {
    let profile = Profile::new();
    let dirs = profile.dirs();
    // The disk refuses the folder.
    std::fs::remove_dir_all(profile.plugins()).ok();
    std::fs::write(profile.plugins(), "").unwrap();
    snapshot::take(&dirs).unwrap();
    let account = dirs.account(&AccountId::parse(ACCOUNT).unwrap());
    // Both files lose the keys, as a save by another Parlo would have it.
    for file in [dirs.settings_file(), account.settings_file()] {
        std::fs::write(file, "{}").unwrap();
    }
    std::fs::remove_file(profile.plugins()).unwrap();
    snapshot::take(&dirs).unwrap();
    let kept = snapshot::read(&profile.plugins()).unwrap().unwrap();
    assert_eq!((kept.app.len(), kept.accounts.len()), (3, 1));
    let copy = dirs.settings_file().with_extension("before-plugins.json");
    assert!(!copy.exists(), "it did its part");

    // Neither works.
    let profile = Profile::new();
    let dirs = profile.dirs();
    std::fs::remove_dir_all(profile.plugins()).ok();
    std::fs::write(profile.plugins(), "").unwrap();
    std::fs::create_dir(dirs.settings_file().with_extension("before-plugins.json")).unwrap();
    let why = super::keep_settings(&dirs).unwrap_err().to_string();
    assert!(why.contains("could not be copied"), "{why}");
}

#[test]
fn a_damaged_copy_is_made_again_from_the_settings_files() {
    let profile = Profile::new();
    let dirs = profile.dirs();
    std::fs::create_dir_all(profile.plugins()).unwrap();
    std::fs::write(profile.plugins().join("legacy.json"), "{\"app\": {").unwrap();
    snapshot::take(&dirs).unwrap();
    let kept = snapshot::read(&profile.plugins()).unwrap().unwrap();
    assert_eq!((kept.app.len(), kept.accounts.len()), (3, 1));
}

/// Another number linked there later must not get its chats.
#[test]
fn an_account_unlinked_while_no_plugin_was_on_is_forgotten_by_the_database() {
    let mut profile = Profile::new();
    profile.run().unwrap();
    let left = "SELECT count(*) FROM plugin_legacy WHERE account <> ''";
    assert_ne!(count(&profile.database(), left), 0);
    snapshot::forget_account(&profile.plugins(), ACCOUNT);
    app::move_in(&profile.database(), &profile.plugins()).unwrap();
    assert_eq!(count(&profile.database(), left), 0);
    let done = snapshot::read(&profile.plugins()).unwrap().unwrap();
    assert!(done.gone.is_empty());
}

#[test]
fn an_old_key_that_is_not_text_is_none() {
    keys::save_named_bytes("not-text-api-key", &[0xff, 0xfe, 0x00]);
    assert!(app::old_key("not-text-api-key").unwrap().is_none());
}

#[test]
fn a_deleted_provider_is_not_made_again_at_the_next_start() {
    save_old_key();
    let mut profile = Profile::new();
    profile.run().unwrap();
    // Before a start saw it in Settings.
    let made = profile.providers.pop().unwrap();
    app::drop_made(&profile.database(), &made.id).unwrap();
    profile.run().unwrap();
    assert_eq!(profile.providers.len(), 1);
}

#[test]
fn what_was_left_out_is_offered_again_once_the_plugin_may_see_more() {
    let access = |scope: Value, locked_chats: bool| -> app::Access {
        serde_json::from_value(json!({"scope": scope, "locked_chats": locked_chats})).unwrap()
    };
    let every = || json!("every-account");
    let accounts = |ids: &[&str]| json!({ "accounts": ids });
    let mut profile = Profile::new();
    profile.run().unwrap();
    let database = profile.database();
    for (then, now, more) in [
        (access(every(), false), access(every(), true), true),
        (access(every(), true), access(every(), true), false),
        (access(every(), true), access(every(), false), false),
        (access(accounts(&["1"]), true), access(every(), true), true),
        (access(every(), true), access(accounts(&["1"]), true), false),
        (
            access(accounts(&["1"]), true),
            access(accounts(&["1", "2"]), true),
            true,
        ),
    ] {
        app::finish(&database, TRANSLATION, true, &then).unwrap();
        let answer = app::may_see_more(&database, TRANSLATION, &now).unwrap();
        assert_eq!(answer, more, "{then:?} {now:?}");
        // There was nothing left out.
        app::finish(&database, TRANSLATION, false, &then).unwrap();
        assert!(!app::may_see_more(&database, TRANSLATION, &now).unwrap());
    }
    let archive = profile.open();
    let connection = archive.plugin_data();
    let feature = left_to(TRANSLATION).unwrap();
    connection
        .execute(
            "UPDATE meta SET value = 'partly' WHERE key LIKE 'parlo_legacy/%'",
            [],
        )
        .unwrap();
    let rows = || {
        let item = &feature.items[2];
        let page = archive::page(connection, ACCOUNT, TRANSLATION, item, 0, |_| true);
        page.unwrap().rows.len()
    };
    assert_eq!(rows(), 0);
    archive::adopt_chats(connection, feature, &Value::Null, None).unwrap();
    assert_eq!(rows(), 4);
}

#[test]
fn a_profile_that_never_used_them_gets_no_copy_and_a_broken_file_does_not_stop_the_start() {
    let folder = tempfile::tempdir().unwrap();
    let dirs = AppDirs::under(folder.path());
    dirs.ensure().unwrap();
    let plugins = dirs.state.join("plugins");
    snapshot::take(&dirs).unwrap();
    assert!(!snapshot::waits(&plugins), "without a settings file");
    let mut unused = serde_json::to_value(Settings::default()).unwrap();
    for feature in &FEATURES {
        for (key, value) in (feature.unused)().as_object().unwrap() {
            unused[key] = value.clone();
        }
    }
    std::fs::write(dirs.settings_file(), unused.to_string()).unwrap();
    snapshot::take(&dirs).unwrap();
    assert!(!snapshot::waits(&plugins));

    std::fs::write(dirs.settings_file(), "{\"tone_guard\": {").unwrap();
    snapshot::take(&dirs).unwrap();
    assert!(
        snapshot::waits(&plugins),
        "the host starts to show what is held"
    );
    assert!(snapshot::paused(&plugins, |_| false).is_empty());
    // One of a newer Parlo stays as it is.
    let newer = r#"{"format": 9, "app": 1}"#;
    std::fs::write(plugins.join("legacy.json"), newer).unwrap();
    std::fs::write(dirs.settings_file(), old_settings("x").to_string()).unwrap();
    snapshot::take(&dirs).unwrap();
    assert_eq!(
        std::fs::read_to_string(plugins.join("legacy.json")).unwrap(),
        newer
    );
}

#[test]
fn old_values_of_another_kind_leave_the_default() {
    let profile = Profile::new();
    let mut old = old_settings("gone");
    old["tone_guard"]["threshold"] = json!("high");
    old["tone_guard"]["mode"] = json!("shout");
    old["tone_guard"]["enabled"] = json!("yes");
    old["tone_guard"]["scenario"] = json!(["a"]);
    old["translation"] = json!([1, 2]);
    std::fs::write(profile.dirs().settings_file(), old.to_string()).unwrap();
    snapshot::take(&profile.dirs()).unwrap();
    let database = profile.database();
    app::move_in(&database, &profile.plugins()).unwrap();
    for feature in &FEATURES {
        app::adopt(
            &database,
            feature,
            &declared(feature),
            &profile.providers,
            &profile.keyring,
        )
        .unwrap();
        let (kept, _) = app::read(&database, feature.plugin).unwrap();
        app::brings(feature, &kept, false, &profile.providers, 0, 0);
        let _: Vec<_> = feature
            .items
            .iter()
            .map(|item| item.of_app(&kept.app))
            .collect();
    }
    for key in ["threshold", "mode", "enabled", "scenario"] {
        assert_eq!(profile.setting(TONE, key), None, "{key}");
    }
    assert_eq!(
        profile.setting(TONE, "rewrite-model"),
        Some("rewriter".into())
    );
    assert_eq!(profile.setting(TRANSLATION, "enabled"), None);
}

#[test]
fn a_provider_two_settings_name_is_said_once() {
    let provider = Provider {
        name: "Mine".into(),
        endpoint: "https://api.example.com/v1".into(),
        ..Provider::default()
    };
    let mut old = app::Old {
        app: old_settings("gone"),
        ..Default::default()
    };
    old.app["tone_guard"]["provider"] = json!(provider.id.as_str());
    old.app["tone_guard"]["rewrite_provider"] = json!(provider.id.as_str());
    let brings = app::brings(left_to(TONE).unwrap(), &old, false, &[provider], 0, 0);
    let said = serde_json::to_string(&brings).unwrap();
    assert_eq!(said.matches("It sends to {provider}").count(), 1, "{said}");
}

#[test]
fn one_feature_and_more_are_told_of_in_their_own_words() {
    use crate::plugins::text::fork_words;
    use crate::plugins::window::now_plugins;
    let one = now_plugins(1);
    let more = now_plugins(3);
    assert!(one.contains("a plugin") && more.contains("They take over"));
    let said = |source| fork_words(crate::i18n::Locale::PortugueseBrazil, source).unwrap();
    assert!(said(one).starts_with("Agora é um plugin"));
    assert!(said(more).starts_with("Agora são plugins"));
}
