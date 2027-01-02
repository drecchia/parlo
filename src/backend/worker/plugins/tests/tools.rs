//! The external tools with their real package: what the user asks a tool stays
//! private, whatever the plugin is doing just then.

use serde_json::{Value, json};

use super::adoption::{TOOLS, TOOLS_PACKAGE, TRANSCRIPTION, TRANSCRIPTION_PACKAGE};
use super::pair::provider;
use super::*;
use crate::plugins::exits::list;
use crate::plugins::exits::secrets::Entry;
use crate::plugins::legacy::tests::tools::old_tools;
use crate::plugins::manifest;
use crate::plugins::outbox::State;
use crate::plugins::runtime::Function;
use crate::plugins::source::tests::{CANDIDATE, built_for};

/// The choices of a chat, and what is said when nobody can read them.
const TICKED: &str = "allowed";
const NOT_READ: &str = "could not be read";

const WITH_TOOLS: Bundle = Bundle {
    packages: &[("external-tools.parlo-plugin", TOOLS_PACKAGE)],
    built_in: |_| false,
};

/// The transcription as the first release with plugins had it: it shares
/// nothing. It runs here as if it had been built for this API.
fn published() -> Bundle {
    let package = include_bytes!(
        "../../../../../tests/fixtures/plugins/parlo.remote-transcription-published.parlo-plugin"
    );
    let package: &[u8] = built_for(package, CANDIDATE, &manifest::API.to_string()).leak();
    Bundle {
        packages: vec![("transcription.parlo-plugin", package)].leak(),
        built_in: |_| false,
    }
}

/// Both, as the release after it has them.
const NEXT: Bundle = Bundle {
    packages: &[
        ("transcription.parlo-plugin", TRANSCRIPTION_PACKAGE),
        ("external-tools.parlo-plugin", TOOLS_PACKAGE),
    ],
    built_in: |_| false,
};

const ASKING: &str = "example.asks";
/// Takes the names in texts, and hears when its setting changes.
const ASKS: &str = r#"
manifest = 1
id = "example.asks"
name = "Asks"
version = "1.0.0"
description = "Takes questions"
license = "MIT"
authors = ["Ada"]
api = "0.1.0"

[[hooks]]
stage = "intercept@1"
kinds = ["text"]
when = { mention = true }
on-error = "park"
timeout = 60

[[settings]]
key = "names"
type = "string"
scope = "app"
label = "Names"

[[events]]
event = "settings.changed@1"
keys = ["names"]

[[contributes."composer.mention@1"]]
id = "ask"
"#;

impl Stage {
    /// A profile with tools, whose addresses answer nothing.
    pub(super) async fn with_old_tools(&mut self) {
        let nobody = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut settings = old_tools();
        settings["external_tools"][0]["target"] =
            json!(format!("http://{}/", nobody.local_addr().unwrap()));
        self.after_tools(settings).await;
    }

    /// When the plugin last heard that it was turned on.
    fn turned_on(&self) -> Option<String> {
        let app = Connection::open(self.folder.path().join("plugins.db")).unwrap();
        let sql = "SELECT value FROM plugin_records WHERE plugin = ?1 AND key = 'turned-on'";
        app.query_row(sql, [TOOLS], |row| row.get(0)).ok()
    }

    /// Agrees to what comes with this Parlo: a plugin, or its new version.
    pub(super) async fn agree(&mut self, id: &'static str, locked_chats: bool) {
        self.shared
            .files()
            .run(move |files| files.propose_bundled(id));
        self.until("the consent", |stage| stage.app.plugins.question.is_some())
            .await;
        self.app.plugins.question.take();
        self.shared.files().run(move |files| {
            files.answer(Some(Accepted {
                scope: Scope::EveryAccount,
                locked_chats,
                drop_waiting: false,
            }));
        });
    }

    /// The plugin of [`ASKS`], which does what the letter after "#" in its
    /// setting says, see `guard.wat`. It ran before, and nothing waits for it.
    async fn asks_names(&mut self, timeout: u32) {
        let manifest = ASKS.replace("timeout = 60", &format!("timeout = {timeout}"));
        let guard = wat::parse_str(include_str!("guard.wat")).unwrap();
        self.install_from(&super::packed(&manifest, &guard), ASKING)
            .await;
        self.until("its start", |stage| {
            let runs = stage.shared.engine().status(ASKING).is_some();
            runs && stage.worker.plugins.may_hold() && !stage.shared.is_renaming(ASKING)
        })
        .await;
    }

    async fn turns(&mut self, count: usize) {
        for _ in 0..count {
            self.turn(Vec::new()).await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

/// Which names are tools, the plugin says once it runs. Until then a text with
/// a name in it may be a question.
#[tokio::test]
async fn a_question_sent_before_the_plugin_named_its_tools_does_not_go_to_the_chat() {
    let mut stage = Stage::carrying(Limits::default(), WITH_TOOLS);
    stage.connect().await;
    stage.with_old_tools().await;
    stage.held.store(true, Ordering::Relaxed);
    stage.install_official(TOOLS).await;
    stage
        .until("the worker to hear of it", |stage| {
            stage.worker.plugins.may_hold()
        })
        .await;
    stage.send("mail ada@crm.com").await;
    stage.send("@CRM is it paid?").await;
    stage.send("@Bea see you").await;
    stage.turns(20).await;
    assert_eq!(stage.ours(), ["mail ada@crm.com"]);
    stage.held.store(false, Ordering::Relaxed);
    // The one that names no tool is an ordinary message after all.
    stage
        .until_sent(&["mail ada@crm.com", "@Bea see you"])
        .await;
    stage.open(PEER).await;
    stage.see("@CRM is it paid?").await;
    assert!(stage.held().is_empty());
}

/// The same for a tool the user has just added, until the plugin did what that
/// asks of it.
#[tokio::test]
async fn a_question_to_a_new_tool_does_not_go_to_the_chat() {
    let mut stage = Stage::carrying(Limits::default(), WITH_TOOLS);
    stage.connect().await;
    stage.with_old_tools().await;
    stage.install_official(TOOLS).await;
    stage.until_adopted(TOOLS).await;
    // Held up from here on, with its names from before and nothing owed.
    stage.held.store(true, Ordering::Relaxed);
    stage.restart().await;
    stage
        .until("the worker to hear of it", |stage| {
            stage.worker.plugins.may_hold()
        })
        .await;
    stage.send("@Bea see you").await;
    stage.until_sent(&["@Bea see you"]).await;

    let nobody = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = format!("http://{}/", nobody.local_addr().unwrap());
    let live = stage.shared.live(TOOLS).unwrap();
    let (added, item) = tokio::sync::oneshot::channel();
    stage.shared.files().run(move |files| {
        let mut settings = live.manifest.settings.iter();
        let tools = settings.find(|setting| setting.key == "tools").unwrap();
        files.edit_list(TOOLS, tools, None, false, |setting, tools| {
            let id = list::add(setting, tools)?;
            list::set(setting, tools, &id, "name", json!("New"))?;
            added.send(id).unwrap();
            Ok(())
        });
    });
    let id = item.await.unwrap();
    let entry = Entry::of_item(TOOLS, "tools", &id, "url");
    stage
        .shared
        .files()
        .run(move |files| files.preset_secret(&entry, &address).unwrap());
    stage
        .shared
        .setting_changed(TOOLS.to_owned(), "tools".to_owned(), None, Some(id));
    stage.send("@New is it paid?").await;
    stage.send("@Bea and now?").await;
    stage.turns(20).await;
    assert_eq!(stage.ours(), ["@Bea see you"]);
    stage.held.store(false, Ordering::Relaxed);
    stage.until_sent(&["@Bea see you", "@Bea and now?"]).await;
    stage.open(PEER).await;
    stage.see("@New is it paid?").await;
}

/// It ends with the change in hand, twice, and starts again: then it said its
/// names, and what waited leaves.
#[tokio::test]
async fn a_text_waits_no_longer_once_a_plugin_that_failed_is_back() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.asks_names(60).await;
    stage.send("@Bea one").await;
    stage.until_sent(&["@Bea one"]).await;
    stage.choose(ASKING, "names", json!("#t")).await;
    stage.send("@Bea two").await;
    assert_eq!(stage.ours(), ["@Bea one"]);
    stage.until_sent(&["@Bea one", "@Bea two"]).await;
    assert!(stage.logs().contains("The plugin ended"));
}

/// Nor does it wait for good when the plugin never comes to an end.
#[tokio::test]
async fn a_text_that_waited_too_long_for_a_plugin_is_on_a_card() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.asks_names(2).await;
    stage.choose(ASKING, "names", json!("#w")).await;
    stage.send("@Bea see you").await;
    stage
        .until("the card", |stage| {
            let held = stage.held();
            held.first().is_some_and(|held| held.state == State::Parked)
        })
        .await;
    assert!(stage.ours().is_empty());
    stage.open(PEER).await;
    stage.see("Asks: ").await;
}

/// The user sees why it waits, and what to do.
#[tokio::test]
async fn a_text_that_may_be_a_question_waits_when_the_plugin_cannot_start() {
    // Whatever it is given, its instance ends.
    let start = "(local.set $end (i32.add (local.get $call) (local.get $size)))";
    let wat = include_str!("guard.wat").replace(start, "(unreachable)");
    assert!(!wat.contains(start));
    let mut stage = Stage::new();
    stage.connect().await;
    let package = super::packed(ASKS, &wat::parse_str(&wat).unwrap());
    stage.install_from(&package, ASKING).await;
    stage
        .until("the worker to hear of it", |stage| {
            stage.worker.plugins.may_hold()
        })
        .await;
    for text in ["@CRM is it paid?", "@CRM and shipped?"] {
        stage.send(text).await;
        stage
            .until("the end of the wait", |stage| {
                let held = stage.held();
                held.last()
                    .is_some_and(|last| last.typed == text && last.state == State::Parked)
            })
            .await;
    }
    assert!(stage.ours().is_empty());
    stage.open(PEER).await;
    stage
        .see("Asks did not look at it: it could not get ready.")
        .await;
    // Nothing else is held up.
    stage.send("an ordinary one").await;
    stage
        .until("the send", |stage| stage.ours() == ["an ordinary one"])
        .await;
}

/// While something from before is left to file, the plugin hears of it at each
/// start. It was not off in between: a question that waits would end for that.
#[tokio::test]
async fn an_unfinished_takeover_does_not_look_like_off_and_on() {
    let mut stage = Stage::carrying(Limits::default(), WITH_TOOLS);
    stage.with_old_tools().await;
    stage.shared.account_is_late.store(true, Ordering::Relaxed);
    stage.install_official(TOOLS).await;
    stage
        .until("its first start", |stage| stage.turned_on().is_some())
        .await;
    let first = stage.turned_on();
    assert_eq!(stage.adoption_of(TOOLS), "written");
    stage.restart().await;
    stage.until_adopted(TOOLS).await;
    assert_eq!(stage.turned_on(), first);
}

/// What was made before a plugin shared anything is there for the others once
/// the user lets it share, and the one they have goes on until then.
#[tokio::test]
async fn transcripts_from_the_release_before_reach_the_tools_once_the_user_agrees() {
    let (provider, _) = provider();
    let mut stage = Stage::carrying(Limits::default(), published());
    stage.after_the_old_ones(provider).await;
    stage.install_official(TRANSCRIPTION).await;
    stage.until_adopted(TRANSCRIPTION).await;
    stage.open(PEER).await;
    stage.see("Said Ana").await;
    let kept = stage.transcripts(PEER);
    assert_eq!(kept, 1);

    stage.bundle = NEXT;
    stage.restart().await;
    stage
        .until("the update that asks", |stage| {
            let rows = &stage.app.plugins.listing.rows;
            rows.iter()
                .any(|row| row.id == TRANSCRIPTION && row.waiting.is_some())
        })
        .await;
    let provides = |stage: &Stage| {
        let live = stage.shared.live(TRANSCRIPTION);
        live.map(|live| live.manifest.provides.len())
    };
    stage
        .until("the one they have", |stage| provides(stage).is_some())
        .await;
    assert_eq!(provides(&stage), Some(0));
    stage.open(PEER).await;
    stage.see("Said Ana").await;
    stage.agree(TOOLS, false).await;
    stage
        .until("the tools", |stage| stage.shared.live(TOOLS).is_some())
        .await;
    let shared = json!({"prefix": "", "type": "parlo.transcript"});
    let found = stage.asks(TOOLS, Function::StoreList, shared.clone()).await;
    let found: Value = serde_json::from_str(&found.unwrap()).unwrap();
    assert_eq!(found["records"], json!([]), "nobody agreed to it yet");

    stage.agree(TRANSCRIPTION, true).await;
    stage
        .until("the update", |stage| provides(stage) == Some(1))
        .await;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let found = stage.asks(TOOLS, Function::StoreList, shared.clone()).await;
        let found = found.unwrap();
        if found.contains("Said Ana") {
            break;
        }
        assert!(Instant::now() < deadline, "never shared: {found}");
        stage.turns(10).await;
    }
    assert_eq!(stage.transcripts(PEER), kept);
    stage.see("Said Ana").await;
}

/// The mark beside a chat's name says that its people may ask. Clearing the
/// chat does not change that, and takes the plugin's rows between the messages.
#[tokio::test]
async fn a_cleared_chat_keeps_the_mark_beside_its_name() {
    let mut stage = Stage::new();
    stage.places().await;
    stage.open(PEER).await;
    stage.see("A row of its own").await;
    assert!(stage.worker.empty_chat(PEER, FIRST, false, true));
    stage.turns(5).await;
    assert!(!stage.sees("A row of its own").await);
    assert!(stage.app.plugins.draws_at(Anchor::ChatBadge));
}

impl Stage {
    /// Adds a tool as the button does.
    fn adds_a_tool(&self) {
        let live = self.shared.live(TOOLS).unwrap();
        self.shared.files().run(move |files| {
            let mut settings = live.manifest.settings.iter();
            let tools = settings.find(|setting| setting.key == "tools").unwrap();
            files.edit_list(TOOLS, tools, None, true, |setting, tools| {
                let id = list::add(setting, tools)?;
                list::set(setting, tools, &id, "name", json!("New"))
            });
        });
    }

    /// Ticks it in the chat with PEER.
    async fn ticks(&mut self, item: &str) {
        let mark = Op::Mark {
            plugin: TOOLS.into(),
            key: TICKED.into(),
            chat: PEER.into(),
            item: Some(item.into()),
            on: true,
        };
        let mark = Command::Plugin(Box::new(mark));
        self.worker.handle_command(mark).await;
    }

    /// Whether the app's settings can be read, or those of the chats.
    pub(super) fn can_read(&self, of_chats: bool, can: bool) {
        let (from, to) = if can {
            ("away", "value")
        } else {
            ("value", "away")
        };
        let sql = format!("ALTER TABLE plugin_settings RENAME COLUMN \"{from}\" TO \"{to}\"");
        if of_chats {
            let archive = self.worker.archive.plugin_data();
            return archive.execute_batch(&sql).unwrap();
        }
        let app = Connection::open(self.folder.path().join("plugins.db")).unwrap();
        app.busy_timeout(Duration::from_secs(10)).unwrap();
        app.execute_batch(&sql).unwrap();
    }

    fn tools(&self) -> usize {
        let app = Connection::open(self.folder.path().join("plugins.db")).unwrap();
        let sql = "SELECT value FROM plugin_settings WHERE plugin = ?1 AND key = 'tools'";
        let saved: String = app.query_row(sql, [TOOLS], |row| row.get(0)).unwrap();
        let saved: Value = serde_json::from_str(&saved).unwrap();
        saved.as_array().unwrap().len()
    }

    fn says(&self, text: &str) -> bool {
        self.app.toasts.iter().any(|one| one.message.contains(text))
    }
}

/// What the user does to a list nobody could read is done to what is saved of
/// it, or not at all: the others and their addresses stay.
#[tokio::test]
async fn a_list_that_could_not_be_read_is_not_written_over() {
    let mut stage = Stage::carrying(Limits::default(), WITH_TOOLS);
    stage.connect().await;
    stage.with_old_tools().await;
    stage.install_official(TOOLS).await;
    stage.until_adopted(TOOLS).await;
    let before = stage.tools();
    assert!(before > 0);

    stage.can_read(false, false);
    stage.shared.lose_settings();
    stage.adds_a_tool();
    stage
        .until("the refusal", |stage| stage.says(NOT_READ))
        .await;
    stage.can_read(false, true);
    assert_eq!(stage.tools(), before, "nothing was saved");

    stage.shared.lose_settings();
    stage.adds_a_tool();
    stage
        .until("the new one", |stage| stage.tools() == before + 1)
        .await;
}

/// The same for what is ticked in a chat.
#[tokio::test]
async fn ticks_that_could_not_be_read_are_not_written_over() {
    let mut stage = Stage::carrying(Limits::default(), WITH_TOOLS);
    stage.connect().await;
    stage.with_old_tools().await;
    stage.install_official(TOOLS).await;
    stage.until_adopted(TOOLS).await;
    let tools = stage.app_setting(TOOLS, "tools").unwrap();
    let ids: Vec<String> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["id"].as_str().unwrap().to_owned())
        .collect();
    stage.ticks(&ids[0]).await;
    let ticked = |stage: &Stage| -> Vec<bool> {
        let sql = "SELECT value FROM plugin_settings WHERE plugin = ?1 AND key = ?2 AND chat = ?3";
        let archive = stage.worker.archive.plugin_data();
        let saved: String = archive
            .query_row(sql, [TOOLS, TICKED, PEER], |row| row.get(0))
            .unwrap();
        let saved: Value = serde_json::from_str(&saved).unwrap();
        ids.iter().map(|id| saved.get(id).is_some()).collect()
    };
    assert_eq!(ticked(&stage), [true, false]);

    stage.can_read(true, false);
    stage.shared.lose_chat_settings();
    stage.ticks(&ids[1]).await;
    stage
        .until("the refusal", |stage| stage.says(NOT_READ))
        .await;
    stage.can_read(true, true);
    assert_eq!(ticked(&stage), [true, false]);

    stage.shared.lose_chat_settings();
    stage.ticks(&ids[1]).await;
    assert_eq!(ticked(&stage), [true, true]);

    // Nor is anything ticked from a list that is not known, or all would go.
    stage.can_read(false, false);
    stage.shared.lose_settings();
    stage.ticks(&ids[1]).await;
    assert_eq!(ticked(&stage), [true, true]);
}

/// Nor are the folders the user granted.
#[tokio::test]
async fn folders_that_could_not_be_read_are_not_written_over() {
    let mut stage = Stage::new();
    stage.connect().await;
    let rest = "on-error = \"park\"\ntimeout = 60\n\n[[capabilities]]\nkind = \"files:folders\"\n\n[[settings]]\nkey = \"folders\"\ntype = \"folder@1\"\nscope = \"app\"\nmultiple = true\nlabel = \"Folders\"";
    stage.guard(rest).await;
    let adds = |stage: &Stage, name: &'static str| {
        let live = stage.shared.live("example.guard").unwrap();
        stage.shared.files().run(move |files| {
            let setting = &live.manifest.settings[0];
            files.change_folders(&live.id, setting, |granted| granted.with(name.into()));
        });
    };
    let saved = |stage: &Stage| {
        let app = Connection::open(stage.folder.path().join("plugins.db")).unwrap();
        let sql = "SELECT value FROM plugin_settings WHERE key = 'folders'";
        let saved: Option<String> = app.query_row(sql, [], |row| row.get(0)).ok();
        saved.unwrap_or_default()
    };
    adds(&stage, "first");
    stage
        .until("the first", |stage| saved(stage).contains("first"))
        .await;
    stage.can_read(false, false);
    stage.shared.lose_settings();
    adds(&stage, "refused");
    stage
        .until("the refusal", |stage| stage.says(NOT_READ))
        .await;
    stage.can_read(false, true);
    adds(&stage, "second");
    stage
        .until("the second", |stage| saved(stage).contains("second"))
        .await;
    let saved = saved(&stage);
    assert!(
        saved.contains("first") && !saved.contains("refused"),
        "{saved}"
    );
}
