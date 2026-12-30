//! A profile the three old features leave behind, taken over by their real
//! packages.

use serde_json::{Value, json};

use super::pair::{TONE, TONE_PACKAGE, TRANSLATION, TRANSLATION_PACKAGE, provider};
use super::*;
use crate::llm_providers::Provider;
use crate::model::AccountId;
use crate::paths::AppDirs;
use crate::plugins::host::api::Api;
use crate::plugins::host::files::Row;
use crate::plugins::install::registry::Origin;
use crate::plugins::legacy;
use crate::plugins::outbox::State;
use crate::plugins::runtime::{Function, HostCall};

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
        self.shared
            .files()
            .run(move |files| files.propose_bundled(id));
        self.until("the consent", |stage| stage.app.plugins.question.is_some())
            .await;
        let question = self.app.plugins.question.take().unwrap();
        assert!(question.locked_chats, "as the feature did");
        self.shared.files().run(move |files| {
            files.answer(Some(Accepted {
                scope: Scope::EveryAccount,
                locked_chats,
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

    fn app_setting(&self, id: &str, key: &str) -> Option<Value> {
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
            },
        );
    });
    stage.until_adopted(TRANSCRIPTION).await;
    assert_eq!((stage.transcripts(PEER), stage.transcripts(LOCKED)), (1, 1));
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
    use std::io::{Read as _, Write as _};
    let mut old = zip::ZipArchive::new(std::io::Cursor::new(package)).unwrap();
    let mut new = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for at in 0..old.len() {
        let mut file = old.by_index(at).unwrap();
        let name = file.name().unwrap().into_owned();
        let mut content = Vec::new();
        file.read_to_end(&mut content).unwrap();
        if name == "parlo-plugin.toml" {
            let manifest = String::from_utf8(content).unwrap();
            let next = manifest.replacen("version = \"0.0.1\"", "version = \"0.0.2\"", 1);
            assert_ne!(next, manifest);
            content = next.into_bytes();
        }
        let options = zip::write::SimpleFileOptions::default();
        new.start_file(name, options).unwrap();
        new.write_all(&content).unwrap();
    }
    new.finish().unwrap().into_inner().leak()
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
    // The unit beside the number of days.
    stage.see_exactly("dias").await;
}
