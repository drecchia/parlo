//! What the user is told and asked when a plugin cannot look at what is sent,
//! and what a plugin cannot do without the user.

use serde_json::{Value, json};

use super::*;
use crate::plugins::host::api::Api;
use crate::plugins::host::gate::Press;
use crate::plugins::outbox::State;
use crate::plugins::runtime::{Function, HostCall};

const GUARD: &str = "example.guard";

impl Stage {
    /// Asks again while the account is not open yet, as a plugin does.
    pub(super) async fn ask_until_open(
        &mut self,
        api: &Api,
        function: Function,
        request: Value,
    ) -> Result<Value, Error> {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match self.ask(api, function, request.clone()).await {
                Err(error) if error.code == code::UNAVAILABLE && Instant::now() < deadline => {
                    assert!(error.retryable);
                    self.turn(Vec::new()).await;
                }
                answer => return answer,
            }
        }
    }

    async fn ask(&mut self, api: &Api, function: Function, request: Value) -> Result<Value, Error> {
        let mut answer = api.call(HostCall {
            function,
            request: request.to_string().into(),
            instance: 0,
            from: None,
        });
        loop {
            let soon = Duration::from_millis(5);
            if let Ok(answer) = tokio::time::timeout(soon, &mut answer).await {
                return answer.map(|answer| serde_json::from_str(&answer).unwrap());
            }
            self.turn(Vec::new()).await;
        }
    }

    fn here(&self, chat: &str) -> ChatRef {
        ChatRef {
            account: self.app.accounts[0].id.0.clone(),
            chat: chat.into(),
        }
    }
}

/// A guard whose package is damaged on the disk, from the next start on.
#[tokio::test]
async fn a_guard_that_cannot_run_still_counts() {
    for (on_error, goes) in [("park", false), ("pass", true)] {
        let mut stage = Stage::new();
        stage.connect().await;
        stage
            .guard(&format!("on-error = \"{on_error}\"\ntimeout = 60"))
            .await;
        let mut damaged = 0;
        let mut folders = vec![stage.folder.path().join("plugins")];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|end| end == "parlo-plugin") {
                    std::fs::write(path, b"damaged").unwrap();
                    damaged += 1;
                }
            }
        }
        assert_eq!(damaged, 1);
        stage.restart().await;
        stage.connect().await;
        stage.open(PEER).await;
        stage
            .until("the end of the start", |stage| {
                !stage.shared.is_opening() && !stage.worker.plugins.is_unsure()
            })
            .await;
        assert!(stage.shared.live(GUARD).is_none());
        stage.send("fine #p").await;
        if goes {
            stage.until_sent(&["fine #p"]).await;
            stage.see("Not checked by Guard since").await;
        } else {
            stage.see("Guard did not look at it: it is on").await;
            assert!(stage.ours().is_empty());
        }
    }
}

#[tokio::test]
async fn safe_mode_says_that_checks_are_off_and_lets_the_user_decide() {
    let mut stage = Stage::new();
    stage.connect().await;
    // Even one that lets go what it could not look at.
    stage.guard("on-error = \"pass\"\ntimeout = 60").await;
    stage.open(PEER).await;
    stage.shared.put_away(GUARD, true);
    stage.send("fine #p").await;
    stage.see("every plugin is off in this run").await;
    assert!(stage.ours().is_empty());
    let held = stage.until_parked().await;
    let accepted = held
        .findings
        .iter()
        .map(|finding| (finding.by.clone(), finding.id.clone()))
        .collect();
    stage.press(&held, Press::Send(accepted)).await;
    stage.until_sent(&["fine #p"]).await;
}

/// A switch that cannot be read is not one that is off.
#[tokio::test]
async fn a_guard_whose_switch_cannot_be_read_holds() {
    let mut stage = Stage::new();
    stage.connect().await;
    let switch = "on-error = \"park\"\ntimeout = 60\nwhen = { setting = \"on\" }\n\n[[settings]]\nkey = \"on\"\ntype = \"bool\"\nscope = \"app\"\ndefault = false\nlabel = \"On\"";
    stage.guard(switch).await;
    stage.choose(GUARD, "on", json!(false)).await;
    stage.open(PEER).await;
    stage.send("off").await;
    stage.until_sent(&["off"]).await;
    // It is asked again, and would say that the switch is off.
    let app = Connection::open(stage.folder.path().join("plugins.db")).unwrap();
    app.execute_batch("ALTER TABLE plugin_settings RENAME COLUMN value TO away")
        .unwrap();
    stage.shared.lose_settings();
    stage.send("unknown").await;
    stage.see("its settings could not be read").await;
    assert_eq!(stage.ours(), ["off"]);
}

/// Consent says "only while this is on", so the plugin does not turn it on.
#[tokio::test]
async fn a_plugin_does_not_change_what_limits_it_by_itself() {
    let mut stage = Stage::new();
    stage.connect().await;
    let settings = "on-error = \"park\"\ntimeout = 60\nwhen = { setting = \"on\" }\n\n[[settings]]\nkey = \"on\"\ntype = \"bool\"\nscope = \"chat\"\ndefault = false\nlabel = \"On\"\n\n[[settings]]\nkey = \"note\"\ntype = \"string\"\nscope = \"chat\"\nlabel = \"Note\"\n\n[[contributes.\"dialog@1\"]]\nid = \"a\"";
    stage.guard(settings).await;
    let live = stage.shared.live(GUARD).unwrap();
    let api = Api::new(Arc::downgrade(&stage.shared), Arc::clone(&live));
    let here = stage.here(PEER);
    let set = |key: &str, value: Value, cause: Option<&str>| json!({"key": key, "chat": here, "value": value, "cause": cause});
    let function = Function::StoreSetSetting;
    // What limits nothing it may change as before.
    stage
        .ask(&api, function, set("note", json!("a"), None))
        .await
        .unwrap();
    let elsewhere = stage.here("another@s.whatsapp.net");
    stage.shared.clicked(GUARD, "one", Some(elsewhere));
    for cause in [None, Some("made up"), Some("one")] {
        let refused = stage
            .ask(&api, function, set("on", json!(true), cause))
            .await;
        assert_eq!(refused.unwrap_err().code, code::NEEDS_GESTURE, "{cause:?}");
    }
    stage.shared.clicked(GUARD, "two", Some(here.clone()));
    for value in [true, false, true] {
        stage
            .ask(&api, function, set("on", json!(value), Some("two")))
            .await
            .unwrap();
        // In force once it answers.
        let saved = stage
            .shared
            .with_saved(&live, Some(&here), |saved| saved("on").chat.cloned());
        assert_eq!(saved, Some(json!(value)));
    }

    // One click opens one dialog, once.
    let open = json!({
        "anchor": "dialog@1", "key": here, "title": "T", "cause": "two",
        "tree": {"type": "Text", "markup": "a"},
    });
    stage
        .ask(&api, Function::UiOpen, open.clone())
        .await
        .unwrap();
    assert!(stage.shared.dialog().is_some());
    let close = json!({"anchor": "dialog@1", "key": here});
    stage.ask(&api, Function::UiClose, close).await.unwrap();
    let again = stage.ask(&api, Function::UiOpen, open).await;
    assert_eq!(again.unwrap_err().code, code::NEEDS_GESTURE);
}

/// The plugin runs on threads of its own, so it may answer a click before the
/// worker that handed it over goes on.
#[tokio::test]
async fn a_plugin_may_answer_a_click_at_once() {
    let mut stage = Stage::new();
    stage.connect().await;
    let settings = "on-error = \"park\"\ntimeout = 60\nwhen = { setting = \"on\" }\n\n[[settings]]\nkey = \"on\"\ntype = \"bool\"\nscope = \"chat\"\ndefault = false\nlabel = \"On\"";
    stage.guard(settings).await;
    let live = stage.shared.live(GUARD).unwrap();
    let here = stage.here(PEER);
    let request = json!({"key": "on", "chat": here, "value": true, "cause": "now"});
    let api = Api::new(Arc::downgrade(&stage.shared), live);
    let mut answering = None;
    stage.shared.gestured(GUARD, Some(here), || {
        let answer = std::thread::spawn(move || {
            futures_util::FutureExt::now_or_never(api.call(HostCall {
                function: Function::StoreSetSetting,
                request: request.to_string().into(),
                instance: 0,
                from: None,
            }))
        });
        std::thread::sleep(Duration::from_millis(50));
        answering = Some(answer);
        Some("now".to_owned())
    });
    // Not refused: it is with the worker, or done.
    let answer = answering.unwrap().join().unwrap();
    assert!(!matches!(answer, Some(Err(_))), "{answer:?}");
}

/// Send neither comes nor goes: nothing moves into another button's place.
#[tokio::test]
async fn the_buttons_of_a_card_keep_their_places() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard("on-error = \"park\"\ntimeout = 60").await;
    stage.open(PEER).await;
    stage.send("hangs #w").await;
    let mut places = Vec::new();
    for state in [State::Checking, State::Parked] {
        if state == State::Parked {
            stage
                .shared
                .files()
                .run(|files| files.set_enabled(GUARD, false));
            stage.until_parked().await;
        }
        // A check that takes a moment is shown only then.
        stage.see_exactly("Edit").await;
        assert_eq!(stage.held()[0].state, state);
        let send = stage.see_exactly("Send").await.left();
        places.push((send, stage.see_exactly("Edit").await.left()));
        assert_eq!(stage.held()[0].state, state, "it was there all along");
    }
    assert_eq!(places[0], places[1]);
    assert!(places[0].0 < places[0].1);
}

/// Under Parlo's lock a screen reader hears that a text waits, not why.
#[tokio::test]
async fn why_a_text_waits_is_not_read_aloud_under_the_lock() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard("on-error = \"park\"\ntimeout = 60").await;
    stage.open(PEER).await;
    stage.app.settings.app_lock_hash = Some("made up".into());
    stage.app.lock_app();
    assert!(stage.app.app_lock.is_locked());
    stage.send("rude #o").await;
    stage
        .until("the announcement", |stage| {
            let spoken = stage.app.announcer.spoken();
            assert_eq!(stage.app.open_chat.as_deref(), Some(PEER));
            spoken.iter().any(|said| said.contains("not sent"))
        })
        .await;
    let spoken = stage.app.announcer.spoken();
    assert!(
        !spoken.iter().any(|said| said.contains("rude")),
        "{spoken:?}"
    );
}

/// A guard with a switch of its own, which starts off.
const SWITCHED: &str = "on-error = \"park\"\ntimeout = 60\nwhen = { setting = \"on\" }\n\n[[settings]]\nkey = \"on\"\ntype = \"bool\"\nscope = \"app\"\ndefault = false\nlabel = \"Checks it\"";

impl Stage {
    pub(super) async fn again(&mut self, change: impl FnOnce(&Path)) {
        self.restart_after(change).await;
        self.connect().await;
        self.open(PEER).await;
        self.until("the end of the start", |stage| {
            !stage.shared.is_opening() && !stage.worker.plugins.is_unsure()
        })
        .await;
    }

    fn switch(&self, on: bool) {
        self.shared
            .files()
            .run(move |files| files.set_enabled(GUARD, on));
    }
}

/// Its switch was saved in another run, and every plugin was off at the start.
#[tokio::test]
async fn a_guard_turned_on_later_knows_what_its_settings_are() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(SWITCHED).await;
    stage.choose(GUARD, "on", json!(true)).await;
    stage.switch(false);
    stage
        .until("the end", |stage| stage.shared.live(GUARD).is_none())
        .await;
    stage.again(|_| {}).await;
    stage.switch(true);
    stage
        .until("the guard", |stage| {
            stage.shared.live(GUARD).is_some() && stage.worker.plugins.may_hold()
        })
        .await;
    stage.send("rude #o").await;
    stage.until_parked().await;
    assert!(stage.ours().is_empty());
}

/// Nobody can say whether there was a guard, so the user does.
#[tokio::test]
async fn a_list_that_cannot_be_read_holds_what_is_sent() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard("on-error = \"pass\"\ntimeout = 60").await;
    stage
        .again(|folder| std::fs::write(folder.join("plugins/installed.json"), "{").unwrap())
        .await;
    stage.send("fine #p").await;
    stage.see("Parlo cannot read its list of plugins").await;
    assert!(stage.ours().is_empty());
    let held = stage.until_parked().await;
    let accepted = held
        .findings
        .iter()
        .map(|finding| (finding.by.clone(), finding.id.clone()))
        .collect();
    stage.press(&held, Press::Send(accepted)).await;
    stage.until_sent(&["fine #p"]).await;

    // With an empty list it is known that there is none.
    stage.shared.files().run(|files| files.start_over());
    stage
        .until("the new list", |stage| !stage.shared.wants_accounts())
        .await;
    stage.send("after").await;
    stage.until_sent(&["fine #p", "after"]).await;
}

#[tokio::test]
async fn the_page_says_what_a_guard_does_not_check() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(SWITCHED).await;
    stage.open_page().await;
    let idle = "On, but it checks nothing until you turn on “Checks it” in its settings.";
    stage.see(idle).await;
    stage.choose(GUARD, "on", json!(true)).await;
    assert!(!stage.sees(idle).await);
    // Turned off by a click only once it is said what that ends.
    stage.configure(GUARD);
    stage.click_in_view("Uninstall…").await;
    let ends = "It no longer checks before you send: Texts you send";
    stage.see(ends).await;
    stage.click_on("Cancel").await;
    assert!(!stage.sees(ends).await);
    assert!(stage.shared.live(GUARD).is_some());
}

#[tokio::test]
async fn a_guard_that_took_parlo_down_is_shown_on_and_tried_again() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard("on-error = \"park\"\ntimeout = 60").await;
    stage
        .again(|folder| {
            let list = folder.join("plugins/installed.json");
            let mut entries: Value =
                serde_json::from_slice(&std::fs::read(&list).unwrap()).unwrap();
            entries["plugins"][0]["crashed"] = json!(true);
            std::fs::write(&list, entries.to_string()).unwrap();
        })
        .await;
    assert!(stage.shared.live(GUARD).is_none());
    stage.open_page().await;
    stage.see("What it checks waits for you").await;
    stage.click_on("Try again").await;
    stage
        .until("the guard", |stage| stage.shared.live(GUARD).is_some())
        .await;
}

/// An answer counts for the question it was given to, and one question does
/// not take the place of another.
#[tokio::test]
async fn a_click_never_answers_another_question() {
    let mut stage = Stage::new();
    let guest = wat::parse_str(include_str!("guard.wat")).unwrap();
    let ids = ["example.first", "example.second"];
    for id in ids {
        let manifest = format!(
            "manifest = 1\nid = \"{id}\"\nname = \"{id}\"\nversion = \"1.0.0\"\ndescription = \"a\"\nlicense = \"MIT\"\napi = \"0.1.0\""
        );
        let folder = stage.folder.path().join("plugins/development").join(id);
        unpack(&packed(&manifest, &guest), &folder);
        stage
            .shared
            .files()
            .run(move |files| files.propose(&folder));
    }
    let yes = || {
        Some(Accepted {
            scope: Scope::EveryAccount,
            locked_chats: false,
            drop_waiting: false,
        })
    };
    stage
        .until("a question", |stage| stage.app.plugins.question.is_some())
        .await;
    // The second had all the time to take its place.
    stage.sees("nothing").await;
    let first = stage.app.plugins.question.take().unwrap();
    assert_eq!(first.id, ids[0]);
    let first = first.number;
    stage
        .shared
        .files()
        .run(move |files| files.answer_to(first, None));
    stage
        .until("the other", |stage| stage.app.plugins.question.is_some())
        .await;
    let second = stage.app.plugins.question.take().unwrap();
    assert_eq!(second.id, ids[1]);
    let second = second.number;
    // A second click on the first one's button.
    stage
        .shared
        .files()
        .run(move |files| files.answer_to(first, yes()));
    stage.sees("nothing").await;
    assert!(ids.iter().all(|id| stage.shared.live(id).is_none()));
    stage
        .shared
        .files()
        .run(move |files| files.answer_to(second, yes()));
    stage
        .until("the plugin", |stage| stage.shared.live(ids[1]).is_some())
        .await;
}

/// Which plugins are at the other end is said before the user allows one, and
/// on the row of each.
#[tokio::test]
async fn both_ends_of_a_pair_are_named() {
    const WRITER: &str = "example.writer";
    const READER: &str = "example.reader";
    const OTHER: &str = "example.other";
    const IS_READ: &str = "Reader reads the transcriptions of voice messages this one makes";
    const READS: &str = "This one reads the transcriptions of voice messages Writer makes";
    let guest = wat::parse_str(include_str!("guard.wat")).unwrap();
    let package = |id: &str, name: &str, shared: &str| {
        let optional = if shared == "consumes" {
            "optional = true"
        } else {
            ""
        };
        let manifest = format!(
            "manifest = 1\nid = \"{id}\"\nname = \"{name}\"\nversion = \"1.0.0\"\n\
             description = \"a\"\nlicense = \"MIT\"\napi = \"0.1.0\"\n\
             [[capabilities]]\nkind = \"messages:read\"\n[[{shared}]]\ntype = \"parlo.transcript\"\n{optional}"
        );
        packed(&manifest, &guest)
    };
    let mut stage = Stage::new();
    let folder = stage.folder.path().join("plugins/development");
    let writer = package(WRITER, "Writer", "provides");
    unpack(&writer, &folder.join(WRITER));
    let reader = package(READER, "Reader", "consumes");
    stage.install_from(&reader, READER).await;
    stage.open_page().await;
    assert!(!stage.sees("reads the transcriptions").await, "it is alone");

    let path = folder.join(WRITER);
    stage.shared.files().run(move |files| files.propose(&path));
    stage.see("share what it finds with other plugins").await;
    stage.see(IS_READ).await;
    assert!(stage.shared.live(WRITER).is_none(), "before the answer");
    stage.click_on("Allow and turn on").await;
    stage
        .until("the writer", |stage| stage.shared.live(WRITER).is_some())
        .await;
    stage.configure(WRITER);
    stage.see_in_view(IS_READ).await;
    stage.configure(READER);
    stage.see_in_view(READS).await;
    stage.configure(WRITER);
    stage.see_in_view(IS_READ).await;

    stage
        .shared
        .files()
        .run(|files| files.set_enabled(READER, false));
    stage
        .until("the end", |stage| stage.shared.live(READER).is_none())
        .await;
    assert!(!stage.sees(IS_READ).await, "nobody reads them now");

    let path = folder.join(OTHER);
    unpack(&package(OTHER, "Other", "consumes"), &path);
    stage.shared.files().run(move |files| files.propose(&path));
    stage.see("Allow and turn on").await;
    stage.see(READS).await;
}

/// With the last plugin the account's worker is told to let go, which can come
/// before it hears that the plugin is off.
#[tokio::test]
async fn a_click_that_waits_is_not_lost_in_silence_with_the_last_plugin() {
    let mut stage = Stage::new();
    stage.open(PEER).await;
    stage.install().await;
    stage.held.store(true, Ordering::Relaxed);
    stage.restart().await;
    stage
        .until("the plugin", |stage| stage.shared.live(PLUGIN).is_some())
        .await;
    stage.open(PEER).await;
    stage.open_menu(PEER, "m1").await;
    let item = stage.see(ITEM).await;
    stage.click(item.center()).await;
    let detach = Command::Plugin(Box::new(Op::Detach));
    stage.worker.handle_command(detach).await;
    stage.see("may not have done what you asked").await;
    stage.held.store(false, Ordering::Relaxed);
}

/// Compiling takes seconds; the menus are there before.
#[tokio::test]
async fn a_click_before_the_code_is_ready_is_kept() {
    let mut stage = Stage::new();
    stage.open(PEER).await;
    stage.install().await;
    for done in [true, false] {
        stage.held.store(true, Ordering::Relaxed);
        stage.restart().await;
        stage
            .until("the plugin", |stage| stage.shared.live(PLUGIN).is_some())
            .await;
        stage.open(PEER).await;
        stage.open_menu(PEER, "m1").await;
        let item = stage.see(ITEM).await;
        stage.click(item.center()).await;
        assert!(stage.shared.engine().status(PLUGIN).is_none());
        if done {
            stage.held.store(false, Ordering::Relaxed);
            stage.see("Clicks on this message: 1").await;
            continue;
        }
        // It never comes to it, and the user hears of that.
        stage
            .shared
            .files()
            .run(|files| files.set_enabled(PLUGIN, false));
        stage.see("may not have done what you asked").await;
        stage.held.store(false, Ordering::Relaxed);
    }
}

/// With the last plugin turned off the account is let go of, and that may come
/// before the word that the plugin is gone.
#[tokio::test]
async fn a_click_that_is_kept_is_not_lost_in_silence_with_the_account() {
    let mut stage = Stage::new();
    stage.open(PEER).await;
    stage.install().await;
    stage.held.store(true, Ordering::Relaxed);
    stage.restart().await;
    stage
        .until("the plugin", |stage| stage.shared.live(PLUGIN).is_some())
        .await;
    stage.open(PEER).await;
    stage.open_menu(PEER, "m1").await;
    let item = stage.see(ITEM).await;
    stage.click(item.center()).await;
    assert!(stage.shared.engine().status(PLUGIN).is_none());
    stage
        .worker
        .handle_command(Command::Plugin(Box::new(Op::Detach)))
        .await;
    stage.see("may not have done what you asked").await;
    stage.held.store(false, Ordering::Relaxed);
}

/// Beside what it draws and on a card, as on the page in Settings.
#[tokio::test]
async fn a_plugin_goes_by_its_name_in_the_readers_language() {
    use super::pair::{TONE, TONE_PACKAGE};
    let mut stage = Stage::new();
    stage.app.locale = crate::i18n::Locale::PortugueseBrazil;
    stage.connect().await;
    stage.install_from(TONE_PACKAGE, TONE).await;
    stage.choose(TONE, "enabled", json!(true)).await;
    stage.choose(TONE, "guarded", json!(true)).await;
    stage.open(PEER).await;
    stage.see_exactly("Guarda de tom").await;
    assert!(!stage.sees("Tone guard").await);

    stage.shared.put_away(TONE, true);
    stage.send("bom dia").await;
    stage.see("Guarda de tom não olhou").await;
    assert!(!stage.sees("Tone guard").await);
}

/// A value that does not read leaves open whether its own plugin checks, and
/// says nothing of the others.
#[tokio::test]
async fn a_damaged_value_holds_only_what_its_own_plugin_checks() {
    for (plugin, goes) in [("example.other", true), (GUARD, false)] {
        let mut stage = Stage::new();
        stage.connect().await;
        stage.guard(SWITCHED).await;
        stage.choose(GUARD, "on", json!(true)).await;
        stage.choose(GUARD, "on", json!(false)).await;
        stage
            .again(|folder| {
                let app = Connection::open(folder.join("plugins.db")).unwrap();
                app.execute(
                    "INSERT OR REPLACE INTO plugin_settings (plugin, key, chat, value)
                     VALUES (?1, 'on', '', '{')",
                    [plugin],
                )
                .unwrap();
            })
            .await;
        stage.send("fine").await;
        if goes {
            stage.until_sent(&["fine"]).await;
        } else {
            stage.see("its settings could not be read").await;
            assert!(stage.ours().is_empty());
        }
    }
}
