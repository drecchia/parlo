//! A profile the three old features leave behind, taken over by their real
//! packages.

use serde_json::{Value, json};

use super::pair::{TONE, TONE_PACKAGE, TRANSLATION, TRANSLATION_PACKAGE, provider};
use super::*;
use crate::llm_providers::Provider;
use crate::model::{AccountId, Page};
use crate::paths::AppDirs;
use crate::plugins::doors;
use crate::plugins::host::api::Api;
use crate::plugins::host::files::Row;
use crate::plugins::host::gate::Press;
use crate::plugins::install::registry::Origin;
use crate::plugins::legacy;
use crate::plugins::outbox::State;
use crate::plugins::runtime::{Function, HostCall};
use crate::plugins::source::tests::rewritten;

pub(super) const TRANSCRIPTION: &str = legacy::tests::TRANSCRIPTION;
pub(super) const TRANSCRIPTION_PACKAGE: &[u8] = include_bytes!(
    "../../../../../tests/fixtures/plugins/parlo.remote-transcription-0.0.1.parlo-plugin"
);

pub(super) const TOOLS: &str = legacy::tools::PLUGIN;
pub(super) const TOOLS_PACKAGE: &[u8] =
    include_bytes!("../../../../../tests/fixtures/plugins/parlo.external-tools-0.0.1.parlo-plugin");

pub(super) const HISTORY: &str = legacy::history::PLUGIN;
pub(super) const HISTORY_PACKAGE: &[u8] = include_bytes!(
    "../../../../../tests/fixtures/plugins/parlo.message-history-0.0.1.parlo-plugin"
);

/// The message history, as it comes inside Parlo.
const WITH_HISTORY: Bundle = Bundle {
    packages: &[("message-history.parlo-plugin", HISTORY_PACKAGE)],
    built_in: |_| false,
};

/// The external tools, as they come inside Parlo.
const WITH_TOOLS: Bundle = Bundle {
    packages: &[("external-tools.parlo-plugin", TOOLS_PACKAGE)],
    built_in: |_| false,
};

/// The three, as they come inside Parlo.
const OFFICIAL: Bundle = Bundle {
    packages: &[
        ("transcription.parlo-plugin", TRANSCRIPTION_PACKAGE),
        ("translation.parlo-plugin", TRANSLATION_PACKAGE),
        ("tone-guard.parlo-plugin", TONE_PACKAGE),
    ],
    built_in: |_| false,
};

const HTTP: &str = legacy::jobs::PLUGIN;
/// The HTTP API, as it comes inside Parlo.
const WITH_HTTP: Bundle = Bundle {
    packages: &[(
        "http-api.parlo-plugin",
        include_bytes!("../../../../../tests/fixtures/plugins/parlo.http-api-0.0.1.parlo-plugin"),
    )],
    built_in: |_| false,
};

const MCP: &str = "parlo.mcp";
/// The MCP server, as it comes inside Parlo.
const WITH_MCP: Bundle = Bundle {
    packages: &[(
        "mcp.parlo-plugin",
        include_bytes!("../../../../../tests/fixtures/plugins/parlo.mcp-0.0.1.parlo-plugin"),
    )],
    built_in: |_| false,
};

const CARLA: &str = "15550003333@s.whatsapp.net";
const GLOBAL: &str = "Formal, always friendly";
/// What the branches digest: "The engine weaves patterns", and each scenario
/// with the classifier `judge`.
const TEXT_DIGEST: &str = "8816c1d01dadb31958fff278";
const GLOBAL_DIGEST: &str = "8c1780fca780ba392c8ef857fcb05944";
const CASUAL_DIGEST: &str = "1fa94066c222fb9e2df2baaedd16457b";
const HELD: &str = "seu @5511 idiota";

impl Stage {
    /// What the start of Parlo copies of a profile's settings.
    fn keep_settings(&self, dirs: &AppDirs) {
        legacy::keep_settings(dirs).unwrap();
        let plugins = self.folder.path().join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::copy(
            dirs.state.join("plugins/legacy.json"),
            plugins.join("legacy.json"),
        )
        .unwrap();
    }

    /// Parlo with the message history ran here, and this one starts after it:
    /// a message was edited twice, another was deleted.
    async fn after_the_old_history(&mut self) {
        let old = tempfile::tempdir().unwrap();
        let dirs = AppDirs::under(old.path());
        dirs.ensure().unwrap();
        let settings = json!({"message_history": true, "message_history_days": 36_500});
        std::fs::write(dirs.settings_file(), settings.to_string()).unwrap();
        self.keep_settings(&dirs);
        self.old(legacy::tests::history::SQL);
        for (id, number, kind, text) in [
            ("m1", 1, "edited", "The engine weaves cotton"),
            ("m1", 2, "edited", "The engine weaves linen"),
            ("m2", 1, "deleted", "A note on Bernoulli"),
        ] {
            let content = json!({"kind": "text", "text": text});
            let connection = self.worker.archive.plugin_data();
            connection
                .execute(
                    "INSERT INTO message_revisions (chat, id, number, kind, content, at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    rusqlite::params![PEER, id, number, kind, content.to_string(), FIRST + 90],
                )
                .unwrap();
        }
        self.restart().await;
    }

    /// Parlo with the external tools ran here, and this one starts after it.
    async fn after_the_old_tools(&mut self) {
        self.after_tools(legacy::tests::tools::old_tools()).await;
    }

    pub(super) async fn after_tools(&mut self, settings: Value) {
        let old = tempfile::tempdir().unwrap();
        let dirs = AppDirs::under(old.path());
        dirs.ensure().unwrap();
        std::fs::write(dirs.settings_file(), settings.to_string()).unwrap();
        self.keep_settings(&dirs);
        legacy::tests::tools::fill_tools(self.worker.archive.plugin_data(), PEER, LOCKED);
        self.restart().await;
    }

    /// Parlo with the old features ran here, and this one starts after it.
    pub(super) async fn after_the_old_ones(&mut self, provider: Provider) {
        let account = self.app.accounts[0].id.clone();
        let old = tempfile::tempdir().unwrap();
        let dirs = AppDirs::under(old.path());
        dirs.ensure().unwrap();
        let of_account = dirs.account(&AccountId::parse(&account.0).unwrap());
        of_account.ensure().unwrap();
        let mut settings = legacy::tests::old_settings(provider.id.as_str());
        let guard = &mut settings["tone_guard"];
        guard["provider"] = json!(provider.id.as_str());
        guard["classifier_model"] = json!("judge");
        guard["threshold_model"] = json!("judge");
        guard["compiled"]["source"] = json!(GLOBAL_DIGEST);
        guard["compiled"]["model"] = json!("judge");
        std::fs::write(dirs.settings_file(), settings.to_string()).unwrap();
        let chats = json!({
            "translation_chats": {PEER: {"on": true, "contact": "English", "mine": "Portuguese"}},
            "tone_guard_chats": [PEER],
        });
        std::fs::write(of_account.settings_file(), chats.to_string()).unwrap();
        self.keep_settings(&dirs);

        self.worker.archive.ensure_chat(CARLA, "Carla").unwrap();
        let first = message(CARLA, "m1", FIRST);
        self.worker.archive.insert_message(&first, None).unwrap();
        let voice = self.voice("v1", FIRST + 120, false);
        self.worker.archive.insert_message(&voice, None).unwrap();
        let connection = self.worker.archive.plugin_data();
        legacy::tests::fill(connection, [PEER, LOCKED, CARLA]);
        connection
            .execute_batch("UPDATE transcriptions SET message = 'v1' WHERE text = 'Said Ana';")
            .unwrap();
        connection
            .execute(
                "UPDATE parlo_translations_v2 SET source = ?1",
                [TEXT_DIGEST],
            )
            .unwrap();
        // The chat translates to Portuguese: one text was, one was in it.
        connection
            .execute_batch(
                "UPDATE parlo_translations_v2 SET target = 'Portuguese'
                 WHERE target = 'French' OR message = 'm2';",
            )
            .unwrap();
        let mut casual = legacy::tests::compiled("Casual");
        casual["source"] = json!(CASUAL_DIGEST);
        casual["model"] = json!("judge");
        connection
            .execute(
                "UPDATE parlo_tone_guard_scenarios SET compiled = ?1 WHERE scenario = 'Casual'",
                [casual.to_string()],
            )
            .unwrap();
        self.worker.archive =
            Archive::open_encrypted_for_test(&self.folder.path().join("archive.db"), &KEY).unwrap();
        self.restart().await;
        self.app.settings.llm_providers = vec![provider];
    }

    /// Allows it as it is offered, and answers what the consent listed.
    pub(super) async fn install_official(&mut self, id: &'static str) -> String {
        self.install_seeing(id, true).await
    }

    async fn install_seeing(&mut self, id: &'static str, locked_chats: bool) -> String {
        // The user clicks in a window, whose first frame tells the accounts.
        self.turn(Vec::new()).await;
        self.shared
            .files()
            .run(move |files| files.propose_bundled(id));
        self.until("the consent", |stage| stage.app.plugins.question.is_some())
            .await;
        let question = self.app.plugins.question.take().unwrap();
        assert_eq!(question.locked_chats, Some(true), "as the feature did");
        self.shared.files().run(move |files| {
            files.answer(Some(Accepted {
                scope: Scope::EveryAccount,
                locked_chats,
                drop_waiting: false,
            }));
        });
        self.until("the plugin", |stage| stage.shared.live(id).is_some())
            .await;
        json!(question.brings).to_string()
    }

    /// Where its adoption is, as the plugins' database says.
    pub(super) fn adoption_of(&self, id: &str) -> String {
        let connection = Connection::open(self.folder.path().join("plugins.db"));
        connection
            .unwrap()
            .query_row(
                "SELECT state FROM plugin_legacy WHERE plugin = ?1 AND account = ''",
                [id],
                |row| row.get(0),
            )
            .unwrap_or_default()
    }

    pub(super) async fn until_adopted(&mut self, id: &str) {
        self.until("the end of the adoption", |stage| {
            stage.adoption_of(id) == "finished"
        })
        .await;
    }

    /// A copy of the tone guard in the development folder, allowed.
    async fn install_copy(&mut self) {
        let folder = self.folder.path().join("plugins/development/copy");
        unpack(TONE_PACKAGE, &folder);
        self.shared.files().run(move |files| files.propose(&folder));
        self.until("the consent", |stage| stage.app.plugins.question.is_some())
            .await;
        let question = self.app.plugins.question.take().unwrap();
        assert_eq!(question.brings, []);
        let origin = Origin::Development("copy".into());
        self.shared.files().run(|files| {
            files.answer(Some(Accepted {
                scope: Scope::EveryAccount,
                locked_chats: false,
                drop_waiting: false,
            }));
        });
        self.until("the copy", |stage| {
            let runs = |row: &Row| row.id == TONE && row.origin == origin && row.off.is_none();
            stage.shared.live(TONE).is_some() && stage.app.plugins.listing.rows.iter().any(runs)
        })
        .await;
    }

    /// What the plugin that runs hears when it asks for the old rows.
    async fn asks_for_rows(&mut self, id: &str) -> Result<String, Error> {
        let request = json!({"item": "tone-guard.compiled"});
        self.asks(id, Function::LegacyRead, request).await
    }

    pub(super) async fn asks(
        &mut self,
        id: &str,
        function: Function,
        request: Value,
    ) -> Result<String, Error> {
        let live = self.shared.live(id).unwrap();
        let api = Api::new(Arc::downgrade(&self.shared), live);
        let mut answer = api.call(HostCall {
            function,
            request: request.to_string().into(),
            instance: 0,
            from: None,
        });
        loop {
            if let Ok(answer) = tokio::time::timeout(Duration::from_millis(5), &mut answer).await {
                return answer;
            }
            self.turn(Vec::new()).await;
        }
    }

    /// How many transcripts the plugin keeps of a chat.
    pub(super) fn transcripts(&self, chat: &str) -> i64 {
        let connection = self.worker.archive.plugin_data();
        let kept = "SELECT count(*) FROM plugin_records WHERE chat = ?1 AND key = 'transcript'";
        connection
            .query_row(kept, [chat], |row| row.get(0))
            .unwrap_or_default()
    }

    fn old(&self, sql: &str) {
        let connection = self.worker.archive.plugin_data();
        connection.execute_batch(sql).unwrap();
    }

    pub(super) fn app_setting(&self, id: &str, key: &str) -> Option<Value> {
        let live = self.shared.live(id).unwrap();
        self.shared
            .with_saved(&live, None, |saved| saved(key).app.cloned())
    }
}

#[tokio::test]
async fn who_used_the_old_features_goes_on_with_the_plugins() {
    let (provider, asked) = provider();
    let id = provider.id.as_str().to_owned();
    let mut stage = Stage::carrying(Limits::default(), OFFICIAL);
    stage.connect().await;
    stage.after_the_old_ones(provider).await;

    // With no plugin yet, the texts it held are there, and wait.
    stage
        .until("the held texts", |stage| stage.held().len() == 2)
        .await;
    stage.open(PEER).await;
    stage.see("Held by the tone guard").await;
    stage.see(HELD).await;

    let brings = stage.install_official(TONE).await;
    assert!(brings.contains("goes on as you had it"), "{brings}");
    assert!(brings.contains("On this computer"), "{brings}");
    stage.until_adopted(TONE).await;
    assert_eq!(stage.app_setting(TONE, "scenario"), Some(json!(GLOBAL)));
    assert_eq!(stage.app_setting(TONE, "provider"), Some(json!(id)));

    let brings = stage.install_official(TRANSLATION).await;
    assert!(brings.contains("goes on as you had it"), "{brings}");
    stage.until_adopted(TRANSLATION).await;
    stage.see("Salut").await;

    let brings = stage.install_official(TRANSCRIPTION).await;
    assert!(!brings.contains("every new voice message"), "{brings}");
    stage.until_adopted(TRANSCRIPTION).await;
    stage.see("Said Ana").await;

    // What was translated is not translated again.
    stage.see("Salut").await;
    let of = |body: &Value| body["model"].as_str().unwrap().to_owned();
    for (_, body) in &*asked.lock().unwrap() {
        assert_eq!(of(body), "preparer", "nothing else was asked");
    }

    // The questions came along: a text is only judged.
    stage.send("bom dia").await;
    stage
        .until("the send", |stage| stage.ours().len() == 1)
        .await;
    {
        let asked = asked.lock().unwrap();
        // Only the one scenario that never was is compiled.
        for (_, body) in asked.iter().filter(|(_, body)| of(body) == "preparer") {
            assert!(body.to_string().contains("Strict"), "{body}");
        }
        assert!(asked.iter().any(|(path, _)| path.contains("decisions")));
    }
    // What was held still is, whatever the plugins did, also after a restart.
    stage.restart().await;
    stage
        .until("the held texts", |stage| stage.held().len() == 2)
        .await;
    let held = stage.held();
    assert!(held.iter().all(|ticket| ticket.state == State::Parked));
    assert_eq!(stage.ours().len(), 1);
    stage.open(PEER).await;
    stage.see("Said Ana").await;
    stage.see("Salut").await;
    stage.see(HELD).await;
}

/// What was translated before is not translated again, and paid for, because
/// its chat is open while the plugin still files the old translations.
#[tokio::test]
async fn an_old_translation_is_not_asked_for_again_while_it_is_filed() {
    let (provider, asked) = provider();
    let mut stage = Stage::carrying(Limits::default(), OFFICIAL);
    stage.connect().await;
    stage.after_the_old_ones(provider).await;
    // Never translated: it shows when the plugin was asked for the others.
    let new = Message {
        content: Content::text("bom dia"),
        ..message(PEER, "new", FIRST + 180)
    };
    stage.worker.archive.insert_message(&new, None).unwrap();
    stage.open_at(PEER, "new").await;
    // The first rows wait for every account, and one does not come yet.
    stage.shared.account_is_late.store(true, Ordering::Relaxed);
    stage.install_official(TRANSLATION).await;
    stage.see("BOM DIA").await;
    assert_eq!(stage.adoption_of(TRANSLATION), "written");

    stage.shared.account_is_late.store(false, Ordering::Relaxed);
    stage.until_adopted(TRANSLATION).await;
    stage.see("Salut").await;
    for (_, body) in &*asked.lock().unwrap() {
        assert!(!body.to_string().contains("engine weaves"), "{body}");
    }
}

/// One that cannot be read keeps no message from being translated.
#[tokio::test]
async fn a_message_whose_old_translation_cannot_be_read_is_asked_for() {
    let (provider, _) = provider();
    let mut stage = Stage::carrying(Limits::default(), OFFICIAL);
    stage.connect().await;
    stage.after_the_old_ones(provider).await;
    stage.old("ALTER TABLE parlo_translations_v2 RENAME COLUMN created_at TO away;");
    stage.open(PEER).await;
    stage.shared.account_is_late.store(true, Ordering::Relaxed);
    stage.install_official(TRANSLATION).await;
    // It is asked for first, and passed over.
    assert!(!stage.sees("THE ENGINE WEAVES PATTERNS").await);
    stage.shared.account_is_late.store(false, Ordering::Relaxed);
    stage.see("THE ENGINE WEAVES PATTERNS").await;
    assert_eq!(stage.adoption_of(TRANSLATION), "written");
}

/// The page says what comes along where it asks to turn one on.
#[tokio::test]
async fn the_page_lists_what_comes_along_and_a_refusal_leaves_it() {
    let (provider, _) = provider();
    let mut stage = Stage::carrying(Limits::default(), OFFICIAL);
    stage.after_the_old_ones(provider).await;
    stage.open_page().await;
    stage
        .shared
        .files()
        .run(|files| files.propose_bundled(TRANSLATION));
    stage.see_in_view("Comes along from before").await;
    stage.see("goes on as you had it, with its settings").await;
    stage.see("Messages it already worked on: 3").await;
    // The answers are the last on the page.
    for _ in 0..100 {
        stage
            .turn(vec![
                Input::PointerMoved(egui::pos2(800.0, 500.0)),
                Input::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -40.0),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: egui::Modifiers::NONE,
                },
            ])
            .await;
    }
    stage.see_exactly("Allow and turn on").await;
    stage.click_on("Not now").await;
    assert!(!stage.sees("Comes along from before").await);
    assert!(stage.shared.live(TRANSLATION).is_none());
    let brings = stage.install_official(TRANSLATION).await;
    assert!(brings.contains("goes on as you had it"), "{brings}");
}

/// The same id from elsewhere sees nothing of it, and it stays for the
/// official one.
#[tokio::test]
async fn a_copy_from_elsewhere_takes_nothing_over() {
    let (provider, _) = provider();
    let mut stage = Stage::carrying(Limits::default(), OFFICIAL);
    stage.connect().await;
    stage.after_the_old_ones(provider).await;
    // A file, as a repository, cannot have the id at all.
    let file = stage.folder.path().join("copy.parlo-plugin");
    std::fs::write(&file, TONE_PACKAGE).unwrap();
    stage.shared.files().run(move |files| files.propose(&file));
    stage.open_page().await;
    stage
        .see("belongs to the plugins that come with Parlo")
        .await;
    assert!(stage.app.plugins.question.is_none());

    stage.install_copy().await;
    let refused = stage.asks_for_rows(TONE).await.unwrap_err();
    assert_eq!(refused.code, code::CAPABILITY_DENIED);
    assert_eq!(stage.app_setting(TONE, "scenario"), None);
    assert_ne!(stage.adoption_of(TONE), "finished");
    let scenarios = "SELECT count(*) FROM parlo_tone_guard_scenarios";
    let connection = stage.worker.archive.plugin_data();
    let left: i64 = connection
        .query_row(scenarios, [], |row| row.get(0))
        .unwrap();
    assert_eq!(left, 2);
}

/// Nor one that takes the place of the official one before that was done.
#[tokio::test]
async fn a_copy_gets_nothing_of_what_the_official_one_had_left() {
    let (provider, _) = provider();
    let mut stage = Stage::carrying(Limits::default(), OFFICIAL);
    stage.after_the_old_ones(provider).await;
    // Nothing compiles, so it is on and did nothing yet.
    stage.held.store(true, Ordering::Relaxed);
    stage.install_official(TONE).await;
    assert!(stage.asks_for_rows(TONE).await.is_ok());
    stage.install_copy().await;
    let refused = stage.asks_for_rows(TONE).await.unwrap_err();
    assert_eq!(refused.code, code::CAPABILITY_DENIED);
    stage.held.store(false, Ordering::Relaxed);
    assert_eq!(stage.adoption_of(TONE), "written");
}

/// A Parlo with a newer plugin replaces it without a question, and that one
/// files what the older had left.
#[tokio::test]
async fn an_update_goes_on_with_what_was_not_filed() {
    let (provider, _) = provider();
    let mut stage = Stage::carrying(Limits::default(), OFFICIAL);
    stage.after_the_old_ones(provider).await;
    stage.held.store(true, Ordering::Relaxed);
    stage.install_official(TRANSCRIPTION).await;
    assert_eq!(stage.adoption_of(TRANSCRIPTION), "written");
    // One that was told it is on, and ended before it filed anything.
    stage
        .shared
        .files()
        .run(|files| files.ready_owed(TRANSCRIPTION, None));
    stage.bundle = Bundle {
        packages: vec![("newer.parlo-plugin", newer(TRANSCRIPTION_PACKAGE))].leak(),
        ..OFFICIAL
    };
    stage.restart().await;
    stage.held.store(false, Ordering::Relaxed);
    stage
        .until("the newer one", |stage| {
            let newer = |row: &Row| row.version.to_string() == "0.0.2";
            stage.app.plugins.listing.rows.iter().any(newer)
        })
        .await;
    stage.until_adopted(TRANSCRIPTION).await;
    stage.open(PEER).await;
    stage.see("Said Ana").await;
}

/// Leaving locked chats out is not for ever.
#[tokio::test]
async fn what_was_left_out_comes_once_the_user_lets_the_plugin_see_it() {
    let (provider, _) = provider();
    let mut stage = Stage::carrying(Limits::default(), OFFICIAL);
    stage.after_the_old_ones(provider).await;
    stage.old(&format!(
        "INSERT INTO transcriptions VALUES ('{LOCKED}', 'm1', 'Said Grace', 'openai', 'w', 'a', 1);"
    ));
    stage.install_seeing(TRANSCRIPTION, false).await;
    stage
        .until("the end of the adoption", |stage| {
            stage.adoption_of(TRANSCRIPTION) == "partly"
        })
        .await;
    assert_eq!((stage.transcripts(PEER), stage.transcripts(LOCKED)), (1, 0));
    // External tools (`src/archive/tool_transcriptions.rs` of that feature)
    // read these by name: a change here has to change there.
    let list = std::fs::read(stage.folder.path().join("plugins/installed.json")).unwrap();
    let list: Value = serde_json::from_slice(&list).unwrap();
    let entry = &list["plugins"][0];
    assert_eq!(entry["id"], TRANSCRIPTION);
    assert!(entry["removing"].is_null());
    assert_eq!(entry["grant"]["scope"], "every-account");
    assert_eq!(entry["grant"]["locked-chats"], false);
    let record: String = stage
        .worker
        .archive
        .plugin_data()
        .query_row(
            "SELECT value FROM plugin_records WHERE plugin = ?1 AND key = 'transcript'
                AND chat = ?2 AND message = 'v1'",
            [TRANSCRIPTION, PEER],
            |row| row.get(0),
        )
        .unwrap();
    let record: Value = serde_json::from_str(&record).unwrap();
    assert_eq!(record["text"], "Said Ana");
    stage.shared.files().run(|files| {
        files.set_access(
            TRANSCRIPTION,
            Accepted {
                scope: Scope::EveryAccount,
                locked_chats: true,
                drop_waiting: false,
            },
        );
    });
    stage.until_adopted(TRANSCRIPTION).await;
    assert_eq!((stage.transcripts(PEER), stage.transcripts(LOCKED)), (1, 1));
}

/// All there was before are settings, so it never asks for rows, and the chats
/// of the account are not known yet when it starts.
#[tokio::test]
async fn a_plugin_that_takes_over_only_settings_waits_for_the_accounts_too() {
    let mut stage = Stage::carrying(Limits::default(), WITH_MCP);
    stage.connect().await;
    let old = tempfile::tempdir().unwrap();
    let dirs = AppDirs::under(old.path());
    dirs.ensure().unwrap();
    let settings = json!({"mcp_server": false, "mcp_allow_write": true});
    std::fs::write(dirs.settings_file(), settings.to_string()).unwrap();
    stage.keep_settings(&dirs);
    stage.restart().await;
    stage.connect().await;
    stage.worker.privacy_ready = false;
    stage.worker.plugins.forget_locks();
    stage.agree(MCP, false).await;
    stage
        .until("the plugin", |stage| stage.shared.live(MCP).is_some())
        .await;
    assert_eq!(stage.app_setting(MCP, "allow-write"), Some(json!(true)));

    let live = stage.shared.live(MCP).unwrap();
    let api = Api::new(Arc::downgrade(&stage.shared), live);
    let mut answer = api.call(HostCall {
        function: Function::LegacyFinish,
        request: json!({"skipped": false}).to_string().into(),
        instance: 0,
        from: None,
    });
    let early = tokio::time::timeout(Duration::from_millis(50), &mut answer).await;
    assert!(early.is_err(), "{early:?}");
    stage.worker.privacy_ready = true;
    stage.worker.emit_chats();
    stage.until_adopted(MCP).await;
}

/// A query that fails is not the end of the rows.
#[tokio::test]
async fn an_account_that_cannot_be_read_has_its_turn_at_the_next_start() {
    let (provider, _) = provider();
    let mut stage = Stage::carrying(Limits::default(), OFFICIAL);
    stage.after_the_old_ones(provider).await;
    stage.old("ALTER TABLE transcriptions RENAME COLUMN model TO away;");
    stage.install_official(TRANSCRIPTION).await;
    stage
        .until("the trouble", |stage| {
            stage.logs().contains("could not be read (failed)")
        })
        .await;
    stage.sees("Said Ana").await;
    assert_eq!(stage.adoption_of(TRANSCRIPTION), "written");
    stage.old("ALTER TABLE transcriptions RENAME COLUMN away TO model;");
    stage.restart().await;
    stage.until_adopted(TRANSCRIPTION).await;
    assert_eq!(stage.transcripts(PEER), 1);
}

#[tokio::test]
async fn rows_the_plugin_skipped_are_not_said_to_be_taken_over() {
    let (provider, _) = provider();
    let mut stage = Stage::carrying(Limits::default(), OFFICIAL);
    stage.after_the_old_ones(provider).await;
    stage.held.store(true, Ordering::Relaxed);
    stage.install_official(TRANSCRIPTION).await;
    let item = json!({"item": "transcription.messages"});
    let page = stage.asks(TRANSCRIPTION, Function::LegacyRead, item).await;
    let page: Value = serde_json::from_str(&page.unwrap()).unwrap();
    let rest = json!({"item": "transcription.messages", "cursor": page["cursor"]});
    let rest = stage.asks(TRANSCRIPTION, Function::LegacyRead, rest).await;
    assert!(rest.is_ok());
    let skipped = json!({"skipped": true});
    let done = stage.asks(TRANSCRIPTION, Function::LegacyFinish, skipped);
    done.await.unwrap();
    assert_eq!(stage.adoption_of(TRANSCRIPTION), "partly");
    stage.held.store(false, Ordering::Relaxed);
}

/// Deleted before a start saw it among the providers.
#[tokio::test]
async fn a_provider_made_from_an_old_key_stays_deleted() {
    let (provider, _) = provider();
    let mut stage = Stage::carrying(Limits::default(), OFFICIAL);
    stage.after_the_old_ones(provider).await;
    let made = Provider {
        name: "Tone guard".into(),
        ..Provider::default()
    };
    let id = made.id.clone();
    // As the adoption of a profile with a key of its own leaves it.
    stage.install_official(TONE).await;
    stage.until_adopted(TONE).await;
    let database = Connection::open(stage.folder.path().join("plugins.db")).unwrap();
    let written = json!([["provider", made]]).to_string();
    let kept = "UPDATE plugin_legacy SET providers = ?1 WHERE plugin = 'parlo.tone-guard'
        AND account = ''";
    database.execute(kept, [written]).unwrap();
    stage.restart().await;
    let there = |stage: &Stage| {
        let providers = &stage.app.settings.llm_providers;
        providers.iter().any(|provider| provider.id == id)
    };
    stage.until("the provider", there).await;
    stage
        .app
        .settings
        .llm_providers
        .retain(|provider| provider.id != id);
    stage
        .until("the end of it", |_| {
            let left = "SELECT count(providers) FROM plugin_legacy WHERE account = ''";
            let left: i64 = database.query_row(left, [], |row| row.get(0)).unwrap();
            left == 0
        })
        .await;
    stage.restart().await;
    stage
        .until("the plugin", |stage| stage.shared.live(TONE).is_some())
        .await;
    stage.sees("Ada").await;
    assert!(!there(&stage));
}

/// The same package with the next version.
fn newer(package: &[u8]) -> &'static [u8] {
    let next = rewritten(package, |name, content| {
        if name != "parlo-plugin.toml" {
            return content;
        }
        let manifest = String::from_utf8(content).unwrap();
        let next = manifest.replacen("version = \"0.0.1\"", "version = \"0.0.2\"", 1);
        assert_ne!(next, manifest);
        next.into_bytes()
    });
    next.leak()
}

/// Until it is known what the user had, nothing it would look at just leaves.
#[tokio::test]
async fn a_guard_whose_old_settings_did_not_come_holds() {
    let (provider, _) = provider();
    let mut stage = Stage::carrying(Limits::default(), OFFICIAL);
    stage.connect().await;
    stage.after_the_old_ones(provider).await;
    let database = Connection::open(stage.folder.path().join("plugins.db")).unwrap();
    // As one that is damaged: what is asked of it is not there.
    database
        .execute_batch("DROP TABLE IF EXISTS plugin_legacy; CREATE TABLE plugin_legacy (a);")
        .unwrap();
    stage.install_official(TONE).await;
    stage.see("The settings Tone guard had before").await;
    stage.open(PEER).await;
    stage
        .until("the worker to hear of it", |stage| {
            stage.worker.plugins.may_hold()
        })
        .await;
    stage.send("bom dia").await;
    stage.see("its settings could not be read").await;
    assert!(stage.ours().is_empty());

    // Turned off and on, it takes them over after all.
    database.execute_batch("DROP TABLE plugin_legacy;").unwrap();
    for on in [false, true] {
        stage
            .shared
            .files()
            .run(move |files| files.set_enabled(TONE, on));
        stage
            .until("the switch", |stage| {
                stage.shared.live(TONE).is_some() == on
            })
            .await;
    }
    stage.until_adopted(TONE).await;
    assert_eq!(stage.app_setting(TONE, "scenario"), Some(json!(GLOBAL)));
}

/// The same for the chats of one account: which of them it guarded is not
/// known, so it does not look as if none were.
#[tokio::test]
async fn an_account_whose_old_chats_did_not_come_holds_its_texts() {
    let (provider, _) = provider();
    let mut stage = Stage::carrying(Limits::default(), OFFICIAL);
    stage.connect().await;
    stage.after_the_old_ones(provider).await;
    stage.old("ALTER TABLE parlo_tone_guard_scenarios RENAME COLUMN scenario TO away;");
    stage.install_official(TONE).await;
    stage.see("The settings Tone guard had before").await;
    assert_eq!(stage.app_setting(TONE, "scenario"), Some(json!(GLOBAL)));
    stage.open(PEER).await;
    stage
        .until("the worker to hear of it", |stage| {
            stage.worker.plugins.may_hold()
        })
        .await;
    let before = stage.held().len();
    stage.send("bom dia").await;
    stage.see("its settings could not be read").await;
    assert!(stage.ours().is_empty());
    assert_eq!(stage.held().len(), before + 1);

    // Turned off and on, it takes them over after all.
    stage.old("ALTER TABLE parlo_tone_guard_scenarios RENAME COLUMN away TO scenario;");
    for on in [false, true] {
        stage
            .shared
            .files()
            .run(move |files| files.set_enabled(TONE, on));
        stage
            .until("the switch", |stage| {
                stage.shared.live(TONE).is_some() == on
            })
            .await;
    }
    stage.until_adopted(TONE).await;
    let chat = ChatRef {
        account: stage.app.accounts[0].id.0.clone(),
        chat: PEER.into(),
    };
    let live = stage.shared.live(TONE).unwrap();
    let guarded = stage
        .shared
        .with_saved(&live, Some(&chat), |saved| saved("guarded").chat.cloned());
    assert_eq!(guarded, Some(json!(true)));
    assert!(stage.ours().is_empty(), "what waited still does");
}

#[tokio::test]
async fn who_used_the_external_tools_goes_on_with_them() {
    let mut stage = Stage::carrying(Limits::default(), WITH_TOOLS);
    stage.connect().await;
    stage.after_the_old_tools().await;
    // Asked before, with nobody there to answer: that is over.
    let mut asked = message(PEER, "m3", FIRST + 90);
    asked.content = Content::text("@CRM is it shipped?");
    stage.worker.archive.insert_message(&asked, None).unwrap();

    let brings = stage.install_official(TOOLS).await;
    assert!(brings.contains("goes on as you had it"), "{brings}");
    assert!(brings.contains("switched on in"), "{brings}");
    stage.until_adopted(TOOLS).await;
    let list = stage
        .asks(TOOLS, Function::StoreSetting, json!({"key": "tools"}))
        .await
        .unwrap();
    assert!(!list.contains("synthetic"), "the plugin sees no address");
    let list: Value = serde_json::from_str(&list).unwrap();
    assert_eq!(list[0]["name"], " CRM ");
    assert_eq!(list[0]["url"], json!({"secret": "set"}));
    assert_eq!(list[1]["bot"], "helper");
    assert_eq!(stage.app_setting(TOOLS, "mentions"), Some(json!(true)));

    for _ in 0..2 {
        stage.open(PEER).await;
        stage.see("Paid on Friday").await;
        stage.see("is it paid?").await;
        // The one that waited is history too.
        stage.see("and shipped?").await;
        let connection = stage.worker.archive.plugin_data();
        let of = |sql: &str| -> i64 {
            connection
                .query_row(sql, [TOOLS], |row| row.get(0))
                .unwrap()
        };
        let notes = "SELECT count(*) FROM plugin_records WHERE plugin = ?1
            AND value LIKE '%CRM%' AND value LIKE '%\"query\"%'";
        assert_eq!(of(notes), 3, "two questions and an answer");
        let waiting = "SELECT count(*) FROM plugin_records WHERE plugin = ?1
            AND value LIKE '%\"waiting\"%'";
        assert_eq!(of(waiting), 0);
        let orca = "SELECT count(*) FROM plugin_records WHERE plugin = ?1
            AND key = 'orca/helper' AND value = '\"orca-7\"'";
        assert_eq!(of(orca), 1);
        let allowed = "SELECT count(*) FROM plugin_settings WHERE plugin = ?1
            AND key = 'allowed' AND chat <> ''";
        assert_eq!(of(allowed), 2);
        assert!(stage.held().is_empty() && stage.ours().is_empty());
        stage.restart().await;
        stage
            .until("the plugin", |stage| stage.shared.live(TOOLS).is_some())
            .await;
    }
}

/// As the feature did, the plugin offers an earlier version in the message's
/// menu, and shows it under the message once asked: nothing shows by itself.
#[tokio::test]
async fn who_used_the_message_history_finds_the_versions_in_the_menu() {
    let mut stage = Stage::carrying(Limits::default(), WITH_HISTORY);
    stage.connect().await;
    stage.after_the_old_history().await;
    stage.install_official(HISTORY).await;
    stage.until_adopted(HISTORY).await;
    for _ in 0..2 {
        stage.open(PEER).await;
        assert!(!stage.sees("weaves linen").await);
        for (id, heading) in [("m1", "Previous version"), ("m2", "Original")] {
            stage.open_menu(PEER, id).await;
            stage.see("Show original message").await;
            stage.click_on("Show original message").await;
            stage.see(heading).await;
        }
        stage.see("See all versions").await;
        stage.see("A note on Bernoulli").await;
        stage.app.locale = crate::i18n::Locale::PortugueseBrazil;
        stage.see("Versão anterior").await;
        stage.restart().await;
        stage
            .until("the plugin", |stage| stage.shared.live(HISTORY).is_some())
            .await;
    }
}

/// What a feature that became a plugin is called is what its plugin is.
#[tokio::test]
async fn an_old_feature_goes_by_the_plugins_name_in_the_readers_language() {
    let mut stage = Stage::carrying(Limits::default(), WITH_HISTORY);
    stage.after_the_old_history().await;
    stage.open_page().await;
    stage.app.locale = crate::i18n::Locale::PortugueseBrazil;
    stage.app.plugins.paused = vec![(HISTORY, "Message history")];
    stage.shared.files().run(|files| files.list_again());
    stage.see("Plugins: Histórico de mensagens.").await;
    stage
        .shared
        .files()
        .run(|files| files.propose_bundled(HISTORY));
    stage.see("Histórico de mensagens continua").await;
    assert!(!stage.sees("Message history continua").await);
    stage.install_official(HISTORY).await;
    stage.configure(HISTORY);
    // The unit beside the number of days.
    stage.see_exactly("dias").await;
}

impl Stage {
    /// Parlo with the HTTP API ran here, with two messages in its line: the
    /// first was about to leave. This one starts after it.
    async fn after_the_old_queue(&mut self) {
        // At any hour of the day.
        let pace = json!({"quiet_start": "00:00", "quiet_end": "00:00", "rest": false,
            "saturday": null, "sunday": null});
        self.after_the_old_http(json!({"http_api": false, "http_api_pacing": pace}))
            .await;
    }

    async fn after_the_old_http(&mut self, settings: Value) {
        let old = tempfile::tempdir().unwrap();
        let dirs = AppDirs::under(old.path());
        dirs.ensure().unwrap();
        std::fs::write(dirs.settings_file(), settings.to_string()).unwrap();
        self.keep_settings(&dirs);
        self.old(legacy::jobs::tests::SQL);
        let now = jiff::Timestamp::now().as_millisecond();
        self.old(&format!(
            "INSERT INTO http_api_jobs (id, chat, kind, body, state, created_at, updated_at)
             VALUES ('a', '{PEER}', 'text', 'The engine weaves cotton', 'queued', {at}, {at}),
                ('b', '{PEER}', 'text', 'The engine weaves linen', 'queued', {at}, {at});
             INSERT INTO http_api_plans VALUES ('a', 2, {at}, {ready}, 1, 2, 3, 4, 5, 6, 1000,
                1000, 0, 0, 0, 0, 0, NULL, 0);",
            at = now - 120_000,
            ready = now - 60_000,
        ));
        self.restart().await;
    }

    /// The question of the HTTP API's package.
    async fn asked_for_http(&mut self) -> Box<crate::plugins::host::files::Question> {
        // As in `install_seeing`.
        self.turn(Vec::new()).await;
        self.shared
            .files()
            .run(move |files| files.propose_bundled(HTTP));
        self.until("the consent", |stage| stage.app.plugins.question.is_some())
            .await;
        self.app.plugins.question.take().unwrap()
    }

    async fn allow_http(&mut self, drop_waiting: bool) {
        self.shared.files().run(move |files| {
            files.answer(Some(Accepted {
                scope: Scope::EveryAccount,
                locked_chats: false,
                drop_waiting,
            }));
        });
        self.until("the plugin", |stage| stage.shared.live(HTTP).is_some())
            .await;
    }

    /// How a job went, as `outbox.status` tells the plugin.
    async fn job(&mut self, id: &str) -> Value {
        let account = self.app.accounts[0].id.0.clone();
        let of = json!({"account": account, "client-token": id});
        let answer = self.asks(HTTP, Function::OutboxStatus, of).await;
        serde_json::from_str(&answer.unwrap()).unwrap()
    }
}

/// What programs had queued leaves once, after the user allowed it and not
/// before, in its order and at its pace.
#[tokio::test]
async fn what_programs_had_queued_goes_on_once_the_user_allows_it() {
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    stage.connect().await;
    stage.after_the_old_queue().await;
    let question = stage.asked_for_http().await;
    assert!(question.has_waiting);
    let brings = json!(question.brings).to_string();
    assert!(brings.contains("\"count\":\"2\""), "{brings}");
    // Its address opens with it.
    assert!(!brings.contains("does nothing by itself"), "{brings}");
    assert!(brings.contains("Once allowed, it is on"), "{brings}");
    for _ in 0..20 {
        stage.turn(Vec::new()).await;
    }
    assert!(stage.ours().is_empty() && stage.held().is_empty());

    stage.allow_http(false).await;
    // It was ready to leave; the next starts its own preparation after it.
    stage
        .until("the first", |stage| !stage.ours().is_empty())
        .await;
    assert_eq!(stage.ours().len(), 1);
    let waits = stage.job("b").await;
    assert_eq!(waits["parts"][0]["state"], "waiting", "{waits}");

    // A restart makes none of them again.
    stage.restart().await;
    stage
        .until("the plugin", |stage| stage.shared.live(HTTP).is_some())
        .await;
    stage
        .until("the line", |stage| !stage.held().is_empty())
        .await;
    for _ in 0..20 {
        stage.turn(Vec::new()).await;
    }
    assert_eq!(stage.ours().len(), 1);
    let held = stage.held();
    assert_eq!(held.iter().filter(|held| held.id == "http-b").count(), 1);
}

#[tokio::test]
async fn what_programs_had_queued_is_cancelled_when_the_user_says_so() {
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    stage.connect().await;
    stage.after_the_old_queue().await;
    stage.asked_for_http().await;
    stage.allow_http(true).await;
    let ended = "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'plugin_ticket_ends')";
    stage
        .until("the end of them", |stage| {
            let connection = stage.worker.archive.plugin_data();
            connection.query_row(ended, [], |row| row.get(0)).unwrap()
        })
        .await;
    for id in ["a", "b"] {
        let job = stage.job(id).await;
        assert_eq!(job["parts"][0]["state"], "cancelled", "{job}");
    }
    assert!(stage.ours().is_empty() && stage.held().is_empty());
}

const CALLS: &str = legacy::calls::PLUGIN;
/// The call transcription, as it comes inside Parlo.
const WITH_CALLS: Bundle = Bundle {
    packages: &[(
        "call-transcription.parlo-plugin",
        include_bytes!(
            "../../../../../tests/fixtures/plugins/parlo.call-transcription-0.0.1.parlo-plugin"
        ),
    )],
    built_in: |_| false,
};

/// Agreeing to the plugin is not agreeing to record: nothing listens before
/// the user has read Parlo's own notice, whenever that is.
#[tokio::test]
async fn who_recorded_calls_before_reads_the_notice_before_the_next_is_recorded() {
    let mut stage = Stage::carrying(Limits::default(), WITH_CALLS);
    stage.connect().await;
    let old = tempfile::tempdir().unwrap();
    let dirs = AppDirs::under(old.path());
    dirs.ensure().unwrap();
    let settings = json!({"call_transcription": {"enabled": true, "channels": "stereo"}});
    std::fs::write(dirs.settings_file(), settings.to_string()).unwrap();
    stage.keep_settings(&dirs);
    stage.restart().await;

    let brings = stage.install_official(CALLS).await;
    assert!(brings.contains("It records no call until"), "{brings}");
    stage.see("will listen to your calls").await;
    stage.see("Tell everyone on the call").await;
    stage.see("It recorded calls before").await;
    assert_eq!(stage.app_setting(CALLS, "channels"), Some(json!("stereo")));
    assert_eq!(stage.app_setting(CALLS, "enabled"), None);

    // Closed without an answer, Parlo asks again.
    stage.restart().await;
    stage.see("will listen to your calls").await;
    assert_eq!(stage.app_setting(CALLS, "enabled"), None);
    stage.click_on("Turn on").await;
    stage
        .until("the switch", |stage| {
            stage.app_setting(CALLS, "enabled") == Some(json!(true))
        })
        .await;
    stage.restart().await;
    stage
        .until("the plugin", |stage| stage.shared.live(CALLS).is_some())
        .await;
    assert!(!stage.sees("will listen to your calls").await);
    assert_eq!(stage.app_setting(CALLS, "enabled"), Some(json!(true)));
}

/// A hook that lets everything pass, and nothing else.
const GUARD_MANIFEST: &str = r#"
manifest = 1
id = "example.guard"
name = "Guard"
version = "1.0.0"
description = "Looks at texts"
license = "MIT"
authors = ["Ada"]
api = "0.1.0"

[[hooks]]
stage = "guard@1"
kinds = ["text"]
on-error = "park"
timeout = 5
"#;

const COMMAND: &str = "example.command";
const COMMAND_MANIFEST: &str = r#"
manifest = 1
id = "example.command"
name = "Command"
version = "1.0.0"
description = "Answers a command"
license = "MIT"
authors = ["Ada"]
api = "0.1.0"

[[capabilities]]
kind = "messages:send"
"#;

/// `parlo <command>` runs the command's plugin and those with a hook. What the
/// others had waiting stays as it is, and leaves once Parlo is open.
#[tokio::test]
async fn a_command_runs_neither_the_other_plugins_nor_what_they_had_waiting() {
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    // No connection yet: both wait.
    stage.after_the_old_queue().await;
    stage.asked_for_http().await;
    stage.allow_http(false).await;
    stage
        .until("the line", |stage| stage.held().len() == 2)
        .await;
    let code = wat::parse_str(include_str!("guard.wat")).unwrap();
    for (manifest, id) in [
        (GUARD_MANIFEST, "example.guard"),
        (COMMAND_MANIFEST, COMMAND),
    ] {
        stage.install_from(&packed(manifest, &code), id).await;
    }

    stage.command = Some(COMMAND);
    stage.connect().await;
    stage.restart().await;
    stage
        .until("the command's plugin", |stage| {
            !stage.shared.is_opening() && stage.shared.live(COMMAND).is_some()
        })
        .await;
    assert!(stage.shared.live("example.guard").is_some());
    assert!(stage.shared.live(HTTP).is_none());
    let account = stage.app.accounts[0].id.0.clone();
    let send = json!({"chat": {"account": account, "chat": PEER}, "client-token": "mine",
        "parts": [{"kind": "text", "text": "From the command"}]});
    // Its account opens after it.
    while let Err(why) = stage
        .asks(COMMAND, Function::OutboxSend, send.clone())
        .await
    {
        assert!(why.retryable, "{}", why.code);
        stage.turn(Vec::new()).await;
    }
    for _ in 0..60 {
        stage.turn(Vec::new()).await;
    }
    assert!(stage.ours().is_empty(), "{:?}", stage.ours());
    let held = stage.held();
    let http = held.iter().filter(|held| held.id.starts_with("http-"));
    assert_eq!(http.count(), 2, "they are neither sent nor ended");

    // With a window again, the first leaves: it was ready all along.
    stage.command = None;
    stage.restart().await;
    stage
        .until("the first", |stage| !stage.ours().is_empty())
        .await;
    assert_eq!(stage.job("a").await["ticket"], "http-a");
}

impl Stage {
    /// How many rows this query counts in the archive.
    fn counts(&self, sql: &str) -> i64 {
        let connection = self.worker.archive.plugin_data();
        connection.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    /// The adoption is over, and then an older Parlo ran for a while: clients
    /// queued a message with a key and left, and another was sent.
    async fn an_older_parlo_in_between(&mut self) {
        self.until_adopted(HTTP).await;
        let now = jiff::Timestamp::now().as_millisecond();
        self.old(&format!(
            "INSERT INTO http_api_jobs (id, chat, kind, body, state, idempotency_key, message_id,
                created_at, updated_at)
             VALUES ('c', '{PEER}', 'text', 'The engine weaves silk', 'queued', 'key-c', NULL,
                    {at}, {at}),
                ('d', '{PEER}', 'text', 'The engine weaves wool', 'sent', 'key-d', 'OLD', {at},
                    {at});
             INSERT INTO http_api_sends (at, chat, job) VALUES ({at}, '{PEER}', 'd');",
            at = now - 30_000,
        ));
        self.restart().await;
        self.until("the plugin", |stage| stage.shared.live(HTTP).is_some())
            .await;
    }
}

/// Once is not for ever: whoever goes back to an older Parlo and comes again
/// finds what programs queued there, under the keys they gave.
#[tokio::test]
async fn what_an_older_parlo_queued_since_is_taken_over_at_the_next_start() {
    for drop_waiting in [false, true] {
        let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
        stage.after_the_old_queue().await;
        stage.asked_for_http().await;
        stage.allow_http(drop_waiting).await;
        stage.an_older_parlo_in_between().await;
        stage
            .until("the keys", |stage| {
                let keys = "SELECT count(*) FROM plugin_records
                    WHERE key IN ('key/key-c', 'key/key-d')";
                stage.counts(keys) == 2
            })
            .await;
        // What the user said was of what waited then, and this is new.
        let waits = stage.job("c").await;
        assert_eq!(waits["parts"][0]["state"], "waiting", "{waits}");
        let sent = stage.job("d").await;
        assert_eq!(sent["parts"][0]["state"], "sent", "{sent}");
        let ledger = "SELECT count(*) FROM plugin_pacing_sends WHERE ticket = 'http-d'";
        assert_eq!(stage.counts(ledger), 1);
        // An older Parlo that is started again sends none of it.
        let queued = "SELECT count(*) FROM http_api_jobs WHERE state = 'queued'";
        assert_eq!(stage.counts(queued), 0);
        stage.until_adopted(HTTP).await;
        // And once more changes nothing.
        stage.restart().await;
        stage
            .until("the line", |stage| {
                stage.held().iter().any(|t| t.id == "http-c")
            })
            .await;
        let http = |stage: &Stage| {
            let held = stage.held();
            held.iter().filter(|held| held.id == "http-c").count()
        };
        assert_eq!(http(&stage), 1);
    }
}

impl Stage {
    /// What the page says of the listener, once it is settled.
    async fn door_is(&mut self, wanted: fn(&doors::State) -> bool) {
        self.until("the listener", |stage| {
            wanted(&stage.shared.door_state(HTTP, "api"))
        })
        .await;
    }

    fn changes_listener(&self, port: u16) {
        let config = doors::Config {
            port: Some(port),
            ..doors::Config::default()
        };
        self.shared.set_door(HTTP, "api", config);
    }
}

impl Stage {
    /// As an older Parlo left it, with the switch beside it off.
    fn closes_listener(&self, port: u16) {
        let config = doors::Config {
            on: false,
            port: Some(port),
            ..doors::Config::default()
        };
        self.shared.set_door(HTTP, "api", config);
    }
}

fn key(key: egui::Key, modifiers: egui::Modifiers) -> Vec<Input> {
    vec![Input::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }]
}

impl Stage {
    /// Types a port on the page of the HTTP API, and stays in its field.
    async fn type_port(&mut self, port: &str) {
        self.configure(HTTP);
        let label = self.see_in_view("Port").await;
        self.click(egui::pos2(1050.0, label.center().y + 8.0)).await;
        self.turn(key(egui::Key::A, egui::Modifiers::COMMAND)).await;
        self.turn(vec![Input::Text(port.to_owned())]).await;
    }
}

fn free_port() -> u16 {
    let free = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    free.local_addr().unwrap().port()
}

/// An address that stays closed says so in the row, and opens from there.
#[tokio::test]
async fn an_address_that_stays_closed_is_opened_from_the_row() {
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    stage.asked_for_http().await;
    stage.allow_http(false).await;
    let port = free_port();
    stage.closes_listener(port);
    let closed = doors::State::Closed(doors::Closed::AsBefore);
    stage
        .until("the end", |stage| {
            stage.shared.door_state(HTTP, "api") == closed
        })
        .await;
    stage.open_page().await;
    stage
        .see(&format!("The address 127.0.0.1:{port} is closed"))
        .await;
    stage.click_on("Open").await;
    stage
        .door_is(|state| matches!(state, doors::State::Listening(_)))
        .await;
    stage.turn(Vec::new()).await;
    assert!(!stage.sees("is closed, as before").await);
}

/// An older Parlo had a switch beside the listener too. Who left that one off
/// finds the plugin off, is told why, and turns it on with one click.
#[tokio::test]
async fn one_whose_own_switch_is_gone_says_so_and_takes_one_click() {
    const SAYS: &str = "That switch is gone, so now the plugin itself is off.";
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    stage.asked_for_http().await;
    stage.allow_http(false).await;
    stage.closes_listener(free_port());
    stage
        .door_is(|state| matches!(state, doors::State::Closed(_)))
        .await;
    stage.restart().await;
    stage.open_page().await;
    stage.see(SAYS).await;
    assert!(stage.shared.live(HTTP).is_none());
    let title = stage.see_exactly("HTTP API 0.0.1").await;
    stage.click(egui::pos2(1007.0, title.center().y)).await;
    stage
        .door_is(|state| matches!(state, doors::State::Listening(_)))
        .await;
    stage.see_exactly("HTTP API 0.0.1").await;
    assert!(!stage.sees(SAYS).await);
}

/// A key that leads to the chats leaves what was typed there, and only there.
#[tokio::test]
async fn a_port_left_typed_is_not_saved_on_its_own_page_only() {
    const NOT_SAVED: &str = "What you changed here is not saved.";
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    stage.asked_for_http().await;
    stage.allow_http(false).await;
    stage.type_port("9123").await;
    stage
        .turn(key(egui::Key::K, egui::Modifiers::COMMAND))
        .await;
    assert_eq!(stage.app.page, Page::Chats);
    for _ in 0..4 {
        stage.turn(Vec::new()).await;
    }
    stage.app.actions.push(Action::Open(Page::Plugins));
    stage.see("9123").await;
    stage.configure("acme.other");
    stage.see_exactly(NOT_SAVED).await;
    stage.click_on("Leave without saving").await;
    stage.see("This plugin is not installed").await;
    assert!(!stage.sees(NOT_SAVED).await);
    stage.open_page().await;
    stage.configure(HTTP);
    stage.see_in_view("Port").await;
    assert!(!stage.sees("9123").await);
    assert_eq!(stage.shared.door_config(HTTP, "api").unwrap().port, None);
}

/// What was typed is saved when its field is left, also by a key that leaves
/// the page with it.
#[tokio::test]
async fn a_port_typed_and_left_by_a_key_is_saved() {
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    stage.asked_for_http().await;
    stage.allow_http(false).await;
    let rail = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
    for (port, left) in [
        (9123, key(egui::Key::Escape, egui::Modifiers::NONE)),
        (9124, key(egui::Key::Num5, rail)),
    ] {
        stage.type_port(&port.to_string()).await;
        stage.turn(left).await;
        stage
            .until("the port", |stage| {
                stage.shared.door_config(HTTP, "api").unwrap().port == Some(port)
            })
            .await;
    }
}

/// The clients keep their address, their token and what they could send, also
/// when the keyring was locked at the moment the user allowed the plugin.
#[tokio::test]
async fn what_the_http_api_gave_its_clients_stays_however_late_the_keyring_opens() {
    const TOKEN: &str = "0123456789abcdef0123456789abcdef";
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    let vault = Arc::new(Vault::default());
    vault.set("http-api-token", TOKEN.as_bytes()).unwrap();
    stage.vault = Some(Arc::clone(&vault));
    let pace = json!({"per_day": 450, "rest": true, "sleep": true, "quiet_start": "00:00",
        "quiet_end": "00:00"});
    let settings = json!({"http_api": true, "http_api_address": "127.0.0.1",
        "http_api_port": port, "http_api_pacing": pace});
    stage.after_the_old_http(settings).await;
    let brings = json!(stage.asked_for_http().await.brings).to_string();
    for said in ["\"450\"", "app lock", "08:00 to 22:00"] {
        assert!(brings.contains(said), "{said}: {brings}");
    }

    vault.locked.store(true, Ordering::Relaxed);
    stage.allow_http(false).await;
    stage
        .until("its code", |stage| {
            stage.shared.engine().status(HTTP).is_some()
        })
        .await;
    stage
        .door_is(|state| *state == doors::State::Failed(doors::Fault::Keyring))
        .await;
    // What the page would save now, without knowing what is taken over.
    stage.changes_listener(1);
    vault.locked.store(false, Ordering::Relaxed);
    assert_eq!(vault.kept.lock().unwrap().len(), 1, "no token is made");
    stage.shared.files().run(|files| files.settle_doors());
    stage
        .door_is(|state| matches!(state, doors::State::Listening(_)))
        .await;
    let config = stage.shared.door_config(HTTP, "api").unwrap();
    assert_eq!(config.port, Some(port), "the clients know this one");
    let token = |stage: &Stage| stage.shared.door_token(HTTP, "api").unwrap().to_string();
    assert_eq!(token(&stage), TOKEN);
    stage.until_adopted(HTTP).await;
    assert!(stage.shared.door_rules(HTTP).despite_lock);
    stage
        .until("the line", |stage| !stage.held().is_empty())
        .await;
    let kept: (String, String) = {
        let connection = stage.worker.archive.plugin_data();
        let row = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?));
        connection
            .query_row("SELECT caps, settings FROM plugin_pacing", [], row)
            .unwrap()
    };
    assert_eq!(kept.0, "[450,450,450,false]");
    assert!(kept.1.contains("\"quiet_start\":\"22:00\""), "{}", kept.1);

    // Later on the old token is nobody's any more, whatever became of the new
    // one.
    let mine = |entry: &str| entry != "http-api-token";
    vault.kept.lock().unwrap().retain(|entry, _| !mine(entry));
    stage.restart().await;
    stage
        .door_is(|state| matches!(state, doors::State::Listening(_)))
        .await;
    assert_ne!(token(&stage), TOKEN);
}

/// What programs queued was accepted: it ends when the user turns the plugin
/// off, not because this start could not run it.
#[tokio::test]
async fn what_waits_outlives_a_start_that_cannot_run_its_plugin() {
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    stage.after_the_old_queue().await;
    stage.asked_for_http().await;
    stage.allow_http(false).await;
    stage.until_adopted(HTTP).await;
    stage
        .until("the line", |stage| stage.held().len() == 2)
        .await;
    let code = wat::parse_str(include_str!("guard.wat")).unwrap();
    // So that the account's worker has plugins at all.
    let guard = packed(GUARD_MANIFEST, &code);
    stage.install_from(&guard, "example.guard").await;

    stage.bundle = Bundle::default();
    stage
        .restart_after(|folder| {
            let packages = folder.join("plugins/packages");
            std::fs::remove_dir_all(packages.join(HTTP)).unwrap();
        })
        .await;
    stage.connect().await;
    stage
        .until("the other plugin", |stage| {
            !stage.shared.is_opening() && stage.shared.live("example.guard").is_some()
        })
        .await;
    assert!(stage.shared.live(HTTP).is_none());
    for _ in 0..60 {
        stage.turn(Vec::new()).await;
    }
    assert!(stage.ours().is_empty());
    assert_eq!(stage.held().len(), 2, "they wait for it");

    stage.bundle = WITH_HTTP;
    stage.restart().await;
    stage
        .until("the first", |stage| !stage.ours().is_empty())
        .await;
    // And now the user says so.
    stage
        .shared
        .files()
        .run(|files| files.set_enabled(HTTP, false));
    stage
        .until("their end", |stage| {
            stage.held().iter().all(|held| held.id != "http-b")
        })
        .await;
}

/// Nor when it was an update that turned it off, here or in an older Parlo.
#[tokio::test]
async fn what_waits_outlives_an_update_that_turns_its_plugin_off() {
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    stage.after_the_old_queue().await;
    stage.asked_for_http().await;
    stage.allow_http(false).await;
    stage.until_adopted(HTTP).await;
    stage
        .until("the line", |stage| stage.held().len() == 2)
        .await;
    let code = wat::parse_str(include_str!("guard.wat")).unwrap();
    // So that the account's worker has plugins at all.
    let guard = packed(GUARD_MANIFEST, &code);
    stage.install_from(&guard, "example.guard").await;

    let closes = |folder: &Path| {
        let app = Connection::open(folder.join("plugins.db")).unwrap();
        let sql = "UPDATE plugin_settings SET value = '{\"on\":false}' WHERE key = '@listener/api'";
        assert_eq!(app.execute(sql, []).unwrap(), 1);
    };
    let forgets = |folder: &Path| {
        let list = folder.join("plugins/installed.json");
        let text = std::fs::read_to_string(&list).unwrap();
        let mut read: Value = serde_json::from_str(&text).unwrap();
        for entry in read["plugins"].as_array_mut().unwrap() {
            entry.as_object_mut().unwrap().remove("own-switch-off");
        }
        std::fs::write(&list, read.to_string()).unwrap();
    };
    for change in [&closes as &dyn Fn(&Path), &forgets] {
        stage.restart_after(change).await;
        stage.connect().await;
        stage
            .until("the other plugin", |stage| {
                !stage.shared.is_opening() && stage.shared.live("example.guard").is_some()
            })
            .await;
        assert!(stage.shared.live(HTTP).is_none());
        for _ in 0..60 {
            stage.turn(Vec::new()).await;
        }
        assert!(stage.ours().is_empty());
        assert_eq!(stage.held().len(), 2, "they wait for it");
    }
    stage
        .shared
        .files()
        .run(|files| files.set_enabled(HTTP, true));
    stage
        .until("the first", |stage| !stage.ours().is_empty())
        .await;
}

/// A command ends before every account is open: what it did not see is not
/// done with.
#[tokio::test]
async fn a_run_of_one_command_finishes_no_adoption() {
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    stage.after_the_old_queue().await;
    stage.command = Some(HTTP);
    stage.restart().await;
    stage.asked_for_http().await;
    stage.allow_http(false).await;
    let filed = |stage: &Stage| {
        let connection = stage.worker.archive.plugin_data();
        let state = "SELECT value FROM meta WHERE key = 'parlo_legacy/parlo.http-api'";
        let state = connection.query_row(state, [], |row| row.get::<_, String>(0));
        state.is_ok_and(|state| state == "finished")
    };
    stage.until("this account", filed).await;
    for _ in 0..20 {
        stage.turn(Vec::new()).await;
    }
    assert_eq!(stage.adoption_of(HTTP), "written");
    stage.command = None;
    stage.restart().await;
    stage.until_adopted(HTTP).await;
}

/// Right after a start an account may have no number and not be open yet. What
/// it keeps is there all the same: nobody is told that it has nothing.
#[tokio::test]
async fn an_account_that_cannot_be_read_yet_is_not_said_to_be_empty() {
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    stage.asked_for_http().await;
    stage.allow_http(false).await;
    stage.app.accounts[0].link = crate::backend::LinkStatus::Unlinked {
        qr: None,
        pair_code: None,
        pairing_phone: None,
    };
    stage.worker.privacy_ready = false;
    stage.worker.plugins.forget_locks();
    let state = async |stage: &mut Stage| {
        for _ in 0..3 {
            stage.turn(Vec::new()).await;
        }
        let said = stage.asks(HTTP, Function::ChatsAccounts, json!({})).await;
        let said: Value = serde_json::from_str(&said.unwrap()).unwrap();
        let account = &said["accounts"][0];
        (account["state"].clone(), account["open"].clone())
    };
    assert_eq!(state(&mut stage).await, (json!("starting"), json!(false)));
    stage.worker.privacy_ready = true;
    stage.worker.emit_chats();
    assert_eq!(
        state(&mut stage).await,
        (json!("needs-linking"), json!(true))
    );
}

impl Stage {
    /// The HTTP API with two messages that wait, and then a start that cannot
    /// run it.
    async fn without_its_http_api(&mut self, is_readable: bool) {
        self.after_the_old_queue().await;
        self.asked_for_http().await;
        self.allow_http(false).await;
        self.until_adopted(HTTP).await;
        self.until("the line", |stage| stage.held().len() == 2)
            .await;
        self.cannot_run_it(is_readable).await;
    }

    async fn cannot_run_it(&mut self, is_readable: bool) {
        self.restart_after(|folder| {
            let list = folder.join("plugins/installed.json");
            if !is_readable {
                return std::fs::write(list, "{").unwrap();
            }
            let mut entries: Value =
                serde_json::from_slice(&std::fs::read(&list).unwrap()).unwrap();
            entries["plugins"][0]["crashed"] = json!(true);
            std::fs::write(list, entries.to_string()).unwrap();
        })
        .await;
        self.until("the end of the start", |stage| {
            !stage.shared.is_opening() && !stage.worker.plugins.is_unsure()
        })
        .await;
        assert!(self.shared.live(HTTP).is_none());
    }
}

/// With no other plugin on, which would have the accounts heard.
#[tokio::test]
async fn what_the_user_types_does_not_wait_for_a_plugin_that_cannot_run() {
    for (is_readable, confirmed) in [(true, false), (true, true), (false, true)] {
        let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
        stage.without_its_http_api(true).await;
        if confirmed {
            let until = jiff::Timestamp::now().as_millisecond() + 3_600_000;
            stage.old(&format!(
                "UPDATE plugin_tickets SET sender =
                    json_set(sender, '$.way', json('{{\"confirmed\":{{\"until\":{until}}}}}'))"
            ));
        }
        stage.cannot_run_it(is_readable).await;
        stage.connect().await;
        stage.open(PEER).await;
        stage.send("mine").await;
        if !is_readable {
            // Nobody knows whether a plugin would look at it first.
            let held = stage.until_parked().await;
            let accepted = held.findings.iter();
            let accepted = accepted
                .map(|finding| (finding.by.clone(), finding.id.clone()))
                .collect();
            stage.press(&held, Press::Send(accepted)).await;
        }
        stage
            .until("the user's text", |stage| stage.ours() == ["mine"])
            .await;
        stage
            .until("the end of it", |stage| stage.held().len() == 2)
            .await;
    }
}

/// Also when it is the only one, and nothing of it runs.
#[tokio::test]
async fn to_turn_off_a_plugin_that_crashed_ends_what_it_had_waiting() {
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    stage.without_its_http_api(true).await;
    stage.connect().await;
    stage
        .shared
        .files()
        .run(|files| files.set_enabled(HTTP, false));
    stage
        .until("their end", |stage| stage.held().is_empty())
        .await;
    stage
        .shared
        .files()
        .run(|files| files.set_enabled(HTTP, true));
    stage
        .until("the plugin", |stage| stage.shared.live(HTTP).is_some())
        .await;
    for _ in 0..60 {
        stage.turn(Vec::new()).await;
    }
    assert!(stage.ours().is_empty());
}

impl Stage {
    /// Parlo runs once without this account, which is logged out or not opened,
    /// and the user does this in the page.
    async fn runs_without_its_account(
        &mut self,
        then: impl FnOnce(&mut crate::plugins::host::files::Files) + Send + 'static,
    ) {
        let (pause, limits) = (Arc::clone(&self.pause), self.limits.clone());
        let (bundle, vault) = (self.bundle, self.vault.clone());
        self.restart_after(move |folder| {
            let held = Arc::default();
            // Nobody does what the account's worker is asked.
            let (mut other, shared, _commands, _to_app) =
                app(folder, &held, &pause, &limits, bundle, None, vault.as_ref());
            other.attach(&egui::Context::default());
            let (done, over) = std::sync::mpsc::channel();
            shared.files().run(move |files| {
                then(files);
                let _ = done.send(());
            });
            over.recv_timeout(Duration::from_secs(60)).unwrap();
            std::thread::spawn(move || shared.close()).join().unwrap();
        })
        .await;
    }

    /// The HTTP API runs, and has the account.
    async fn has_http_again(&mut self) {
        self.until("the plugin", |stage| {
            stage.shared.live(HTTP).is_some()
                && !stage.shared.is_opening()
                && !stage.worker.plugins.is_unsure()
        })
        .await;
        for _ in 0..60 {
            self.turn(Vec::new()).await;
        }
    }

    async fn has_two_waiting(&mut self) {
        self.after_the_old_queue().await;
        self.asked_for_http().await;
        self.allow_http(false).await;
        self.until_adopted(HTTP).await;
        self.until("the line", |stage| stage.held().len() == 2)
            .await;
    }
}

/// To turn a plugin off ends what it has waiting, also in an account that opens
/// days later. What it queues after it was turned on again stays.
#[tokio::test]
async fn what_waits_ends_though_its_account_was_closed_when_the_plugin_was_turned_off() {
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    stage.has_two_waiting().await;
    stage
        .runs_without_its_account(|files| files.set_enabled(HTTP, false))
        .await;
    stage
        .runs_without_its_account(|files| files.set_enabled(HTTP, true))
        .await;
    stage.has_http_again().await;
    assert!(stage.held().is_empty(), "{:?}", stage.held());
    for job in ["a", "b"] {
        let ended = stage.job(job).await;
        assert_eq!(ended["parts"][0]["state"], "cancelled", "{ended}");
    }

    let account = stage.app.accounts[0].id.0.clone();
    let send = json!({"chat": {"account": account, "chat": CARLA}, "client-token": "new",
        "parts": [{"kind": "text", "text": "The engine weaves wool"}]});
    stage.worker.archive.ensure_chat(CARLA, "Carla").unwrap();
    stage
        .asks(HTTP, Function::OutboxSend, send)
        .await
        .map_err(|why| why.code)
        .unwrap();
    for _ in 0..2 {
        stage.restart().await;
        stage.has_http_again().await;
        let state = stage.job("new").await["parts"][0]["state"].clone();
        assert_eq!(state, "waiting");
    }
}

/// Also by removing it, and when it is there again.
#[tokio::test]
async fn what_waits_ends_though_its_account_was_closed_when_the_plugin_was_removed() {
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    stage.has_two_waiting().await;
    stage
        .runs_without_its_account(|files| files.uninstall(HTTP, false))
        .await;
    stage
        .until("the end of the removal", |stage| {
            !stage.shared.is_opening() && !stage.shared.is_removing()
        })
        .await;
    stage.asked_for_http().await;
    stage.allow_http(false).await;
    stage.connect().await;
    stage.has_http_again().await;
    assert!(stage.ours().is_empty());
    assert!(stage.held().is_empty(), "{:?}", stage.held());
}

/// So does to begin with no plugin, when the list cannot be read.
#[tokio::test]
async fn what_waits_ends_though_its_account_was_closed_when_the_list_was_given_up() {
    let mut stage = Stage::carrying(Limits::default(), WITH_HTTP);
    stage.has_two_waiting().await;
    stage
        .restart_after(|folder| {
            std::fs::write(folder.join("plugins/installed.json"), "{").unwrap();
        })
        .await;
    stage
        .runs_without_its_account(|files| files.start_over())
        .await;
    stage.asked_for_http().await;
    stage.allow_http(false).await;
    stage.connect().await;
    stage.has_http_again().await;
    assert!(stage.ours().is_empty());
    assert!(stage.held().is_empty(), "{:?}", stage.held());
}

impl Stage {
    /// The tone guard with what its old feature had chosen.
    async fn with_the_tone_guard() -> Self {
        let (provider, _) = provider();
        let mut stage = Self::carrying(Limits::default(), OFFICIAL);
        stage.after_the_old_ones(provider).await;
        stage.install_official(TONE).await;
        stage.until_adopted(TONE).await;
        stage
    }

    fn of_peer(&self, key: &str) -> Value {
        json!({"key": key, "chat": {"account": self.app.accounts[0].id.0, "chat": PEER}})
    }

    /// What `store.setting` answers, or the code of its error.
    async fn setting(&mut self, key: &str) -> Result<Value, String> {
        let request = self.of_peer(key);
        let answer = self.asks(TONE, Function::StoreSetting, request).await;
        answer
            .map(|value| serde_json::from_str(&value).unwrap())
            .map_err(|why| {
                assert!(why.retryable);
                why.code
            })
    }

    async fn sets(&mut self, key: &str, value: &str) -> Result<(), String> {
        let mut request = self.of_peer(key);
        request["value"] = value.into();
        let answer = self.asks(TONE, Function::StoreSetSetting, request).await;
        answer.map(drop).map_err(|why| why.code)
    }

    fn damages(&self, plugin: &str, key: &str) {
        self.old(&format!(
            "DELETE FROM plugin_settings WHERE plugin = '{plugin}' AND key = '{key}';
             INSERT INTO plugin_settings (plugin, key, chat, value)
             VALUES ('{plugin}', '{key}', '{PEER}', '{{\"secret');"
        ));
    }

    async fn starts_again(&mut self) {
        let account = self.app.accounts[0].id.0.clone();
        self.restart().await;
        self.until("the plugin", |stage| {
            stage.shared.live(TONE).is_some()
                && stage.shared.is_open(&account)
                && !stage.shared.is_opening()
                && !stage.worker.plugins.is_unsure()
        })
        .await;
    }
}

const UNAVAILABLE: &str = code::UNAVAILABLE;

/// A value that does not read is unknown to the plugin it is of, by its key
/// alone, and nobody else notices.
#[tokio::test]
async fn a_damaged_value_is_the_matter_of_its_own_key() {
    let mut stage = Stage::with_the_tone_guard().await;
    assert_eq!(stage.setting("guarded").await, Ok(json!(true)));
    stage.damages("example.other", "x");
    stage.damages(TONE, "chat-scenario");
    stage.starts_again().await;
    assert_eq!(stage.setting("guarded").await, Ok(json!(true)));
    let damaged = stage.setting("chat-scenario").await;
    assert_eq!(damaged, Err(UNAVAILABLE.to_owned()));
    // It says which, and nothing of what was in it or of whom it is.
    stage
        .until("the line in the log", |stage| {
            stage.logs().contains("chat-scenario")
        })
        .await;
    let logs = stage.logs();
    assert!(!logs.contains("secret") && !logs.contains(PEER), "{logs}");

    // Another value takes its place, for good.
    stage.sets("chat-scenario", "Be brief").await.unwrap();
    for _ in 0..2 {
        assert_eq!(stage.setting("chat-scenario").await, Ok(json!("Be brief")));
        stage.starts_again().await;
    }

    // What the app's value decides is known without the chat's.
    stage.damages(TONE, "guarded");
    stage.starts_again().await;
    let on = |files: &mut crate::plugins::host::files::Files, on: bool| {
        files.set_setting(TONE, "guarded", json!(on));
    };
    stage.shared.files().run(move |files| on(files, false));
    stage
        .until("the switch", |stage| {
            stage.app_setting(TONE, "guarded") == Some(json!(false))
        })
        .await;
    let damaged = stage.setting("guarded").await;
    assert_eq!(damaged, Err(UNAVAILABLE.to_owned()));
    stage.shared.files().run(move |files| on(files, true));
    stage
        .until("the switch", |stage| {
            stage.app_setting(TONE, "guarded") == Some(json!(true))
        })
        .await;
    assert_eq!(stage.setting("guarded").await, Ok(json!(true)));
}

/// While the database does not answer, what was set since is known, and it is
/// asked once, however many ask the host.
#[tokio::test]
async fn what_was_set_since_a_failed_read_is_known() {
    let mut stage = Stage::with_the_tone_guard().await;
    let rename = |stage: &Stage, from: &str, to: &str| {
        stage.old(&format!(
            "ALTER TABLE plugin_settings RENAME COLUMN \"{from}\" TO \"{to}\""
        ));
    };
    rename(&stage, "value", "away");
    let again = Command::Plugin(Box::new(Op::Adopt));
    stage.worker.handle_command(again).await;
    let waiting = stage.inbox.len();
    for _ in 0..5 {
        let lost = stage.setting("guarded").await;
        assert_eq!(lost, Err(UNAVAILABLE.to_owned()));
    }
    let lost = stage.sets("chat-scenario", "Be brief").await;
    assert_eq!(lost, Err(UNAVAILABLE.to_owned()));
    assert_eq!(stage.inbox.len(), waiting + 1, "one is enough");

    rename(&stage, "away", "value");
    let set = Op::SetSetting {
        plugin: TONE.into(),
        key: "chat-scenario".into(),
        chat: PEER.into(),
        value: json!("The user's"),
        reply: None,
    };
    let set = Command::Plugin(Box::new(set));
    stage.worker.handle_command(set).await;
    let users = Ok(json!("The user's"));
    assert_eq!(stage.setting("chat-scenario").await, users);
    let lost = stage.setting("guarded").await;
    assert_eq!(lost, Err(UNAVAILABLE.to_owned()), "that is not known yet");

    stage.turn(Vec::new()).await;
    assert_eq!(stage.setting("guarded").await, Ok(json!(true)));
    assert_eq!(stage.setting("chat-scenario").await, users);
}

/// A plugin that could not get ready for want of its settings does once they
/// are there.
#[tokio::test]
async fn a_plugin_gets_ready_once_its_settings_are_read() {
    let mut stage = Stage::with_the_tone_guard().await;
    let app = |stage: &Stage, from: &str, to: &str| {
        let database = Connection::open(stage.folder.path().join("plugins.db")).unwrap();
        database.busy_timeout(Duration::from_secs(10)).unwrap();
        database
            .execute_batch(&format!(
                "ALTER TABLE plugin_settings RENAME COLUMN \"{from}\" TO \"{to}\""
            ))
            .unwrap();
    };
    // An account that is logged out says nothing of its settings in this run.
    stage.shared.add_closed_account();
    for on in [false, true] {
        if on {
            app(&stage, "value", "away");
            stage.shared.lose_settings();
        }
        stage
            .shared
            .files()
            .run(move |files| files.set_enabled(TONE, on));
        stage
            .until("the switch", |stage| {
                stage.shared.live(TONE).is_some() == on
            })
            .await;
    }
    let given_up = |stage: &Stage| {
        let status = stage.shared.engine().status(TONE);
        status.is_some_and(|status| status.ready_given_up)
    };
    stage.until("the end of its tries", |s| given_up(s)).await;
    app(&stage, "away", "value");
    let lost = stage.setting("guarded").await;
    assert_eq!(lost, Err(UNAVAILABLE.to_owned()));
    stage.until("its next try", |stage| !given_up(stage)).await;
    stage
        .until("the plugin to be ready", |stage| {
            let list = stage.folder.path().join("plugins/installed.json");
            !std::fs::read_to_string(list).unwrap().contains("\"ready\"")
        })
        .await;
}

/// The same for those of the app.
#[tokio::test]
async fn a_setting_of_the_app_that_could_not_be_read_is_not_said_to_be_unset() {
    let (provider, _) = provider();
    let mut stage = Stage::carrying(Limits::default(), OFFICIAL);
    stage.after_the_old_ones(provider).await;
    stage.install_official(TONE).await;
    stage.until_adopted(TONE).await;
    stage.shared.lose_settings();
    let scenario = json!({"key": "scenario"});
    let set = json!({"key": "scenario", "value": "Be brief"});
    let lost = stage.asks(TONE, Function::StoreSetSetting, set).await;
    assert_eq!(lost.unwrap_err().code, code::UNAVAILABLE);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match stage
            .asks(TONE, Function::StoreSetting, scenario.clone())
            .await
        {
            Ok(value) => break assert_eq!(value, json!(GLOBAL).to_string()),
            Err(error) => assert_eq!(error.code, code::UNAVAILABLE),
        }
        assert!(Instant::now() < deadline);
    }
}
