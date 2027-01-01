//! What the user sends while Parlo starts, as the window sends it: by the way
//! on which the worker hears of the plugins. Until it is known which of them
//! look at what is sent, nothing leaves, whichever is on first.

use serde_json::json;

use super::adoption::{TOOLS, TOOLS_PACKAGE};
use super::pair::{TONE, TONE_PACKAGE, TRANSLATION, TRANSLATION_PACKAGE, provider};
use super::*;
use crate::plugins::host::api::Api;
use crate::plugins::host::gate::Press;
use crate::plugins::install::Why as Off;
#[cfg(windows)]
use crate::plugins::install::tests::held;
use crate::plugins::outbox::{Confirmation, State, confirm, seen};
use crate::plugins::runtime::{Function, HostCall};
use crate::plugins::source::tests::{age, packed as built};

/// Looks at nothing that is sent, sends itself, and is on before the guard.
const SENDER: &str = "example.a";
const SENDS: &str = "[[capabilities]]\nkind = \"messages:send\"\n\
     [[capabilities]]\nkind = \"messages:read\"\n";
const GUARD: &str = "example.guard";
const CHECKS: &str = "[[hooks]]\nstage = \"guard@1\"\nkinds = [\"text\", \"edit\", \"media\"]\n\
     on-error = \"park\"\ntimeout = 60\n";
/// The guard has something against it.
const RUDE: &str = "rude #o";

/// Where the start stands still: before the list is read, when all that comes
/// before the guard is on, and before the list counts as read.
const PLACES: [&str; 3] = ["list", GUARD, "end"];

fn bundle(packages: Vec<(&'static str, &'static [u8])>) -> Bundle {
    Bundle {
        packages: packages.leak(),
        ..Bundle::default()
    }
}

/// The guard, and with `company` the one before it.
fn carried(version: &str, company: bool) -> Bundle {
    let code = wat::parse_str(include_str!("guard.wat")).unwrap();
    let mut packages: Vec<(&str, &[u8])> = vec![(
        "guard.parlo-plugin",
        built(GUARD, version, CHECKS, &code).leak(),
    )];
    if company {
        let sender = built(SENDER, version, SENDS, &code).leak();
        packages.push(("sender.parlo-plugin", sender));
    }
    bundle(packages)
}

impl Stage {
    /// Parlo ran with the guard, and nothing was sent.
    async fn with_a_guard(company: bool) -> Self {
        let limits = Limits {
            delays: [Duration::from_millis(5); 3],
            ..Limits::default()
        };
        let mut stage = Self::carrying(limits, carried("1.0.0", company));
        stage.connect().await;
        stage.agrees_to(GUARD).await;
        if company {
            stage.agrees_to(SENDER).await;
        }
        stage
    }

    async fn agrees_to(&mut self, id: &'static str) {
        self.agree(id, false).await;
        self.until("its code", |stage| {
            stage.shared.engine().status(id).is_some()
        })
        .await;
    }

    /// Starts Parlo again and has it stand still at `place`. The window told
    /// the accounts what it tells them before its first frame, and hears of
    /// what happened since in the next.
    async fn start_until(&mut self, place: &str, change: impl FnOnce(&Path)) {
        // Of this start alone: the one before may still stand at its own.
        self.pause = Arc::new(Pause {
            at: std::sync::Mutex::new(Some(place.to_owned())),
            reached: false.into(),
        });
        self.restart_after(change).await;
        self.connect().await;
        let shared = Arc::clone(&self.shared);
        self.app.tell_accounts(&shared);
        while !self.pause.reached.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    fn goes_on(&self) {
        *self.pause.at.lock().unwrap() = None;
    }

    /// Every part does all it can.
    async fn all_work(&mut self) {
        for _ in 0..10 {
            self.turn(Vec::new()).await;
        }
    }

    async fn user_sends(&mut self, text: &str) {
        self.app.actions.push(Action::SendText {
            chat: PEER.into(),
            text: text.into(),
            quoting: None,
        });
        self.all_work().await;
    }

    async fn until_parked_are(&mut self, count: usize) {
        self.until("the cards", |stage| {
            let held = stage.held();
            held.len() == count && held.iter().all(|ticket| ticket.state == State::Parked)
        })
        .await;
    }
}

#[tokio::test]
async fn a_text_waits_for_a_guard_that_starts() {
    for company in [false, true] {
        let mut stage = Stage::with_a_guard(company).await;
        for (before, place) in PLACES.into_iter().enumerate() {
            stage.held.store(true, Ordering::Relaxed);
            stage.start_until(place, |_| {}).await;
            stage.user_sends(RUDE).await;
            assert!(stage.ours().is_empty(), "{company} {place}: unknown");
            stage.goes_on();
            stage
                .until("the ticket", |stage| stage.held().len() == before + 1)
                .await;
            assert!(stage.ours().is_empty(), "{company} {place}: not asked");
            stage.held.store(false, Ordering::Relaxed);
            stage.until_parked_are(before + 1).await;
            assert!(stage.ours().is_empty(), "{company} {place}");
        }
    }
}

/// Also as the only plugin there is, which the window could take for none.
#[tokio::test]
async fn a_text_waits_for_the_user_when_the_guard_cannot_run() {
    for company in [false, true] {
        let mut stage = Stage::with_a_guard(company).await;
        // It carries none to mend it with.
        stage.bundle = Bundle::default();
        for (before, place) in PLACES.into_iter().enumerate() {
            let damage = |folder: &Path| {
                let packages = folder.join("plugins/packages").join(GUARD);
                for package in std::fs::read_dir(packages).unwrap() {
                    std::fs::write(package.unwrap().path(), "damaged").unwrap();
                }
            };
            stage.start_until(place, damage).await;
            stage.user_sends(RUDE).await;
            assert!(stage.ours().is_empty(), "{company} {place}: unknown");
            stage.goes_on();
            stage.until_parked_are(before + 1).await;
            assert!(stage.ours().is_empty(), "{company} {place}");
            assert!(stage.shared.live(GUARD).is_none());
        }
    }
}

/// The first start of a new Parlo, which brings new versions of both.
#[tokio::test]
async fn a_text_waits_for_a_guard_that_is_updated() {
    for place in PLACES {
        let mut stage = Stage::with_a_guard(true).await;
        stage.bundle = carried("1.1.0", true);
        stage.start_until(place, |_| {}).await;
        stage.user_sends(RUDE).await;
        assert!(stage.ours().is_empty(), "{place}: unknown");
        stage.goes_on();
        stage.until_parked_are(1).await;
        assert!(stage.ours().is_empty(), "{place}");
        let version = stage.shared.live(GUARD).unwrap().manifest.version.minor;
        assert_eq!(version, 1);
    }
}

/// The guard was built for the API before the freeze, and this Parlo has a new
/// one to put in its place, or has not.
#[tokio::test]
async fn a_text_waits_for_a_guard_of_an_earlier_api() {
    for replaced in [false, true] {
        for company in [false, true] {
            let mut stage = Stage::with_a_guard(company).await;
            if !replaced {
                stage.bundle = Bundle::default();
            }
            for (before, place) in PLACES.into_iter().enumerate() {
                let change = |folder: &Path| {
                    if replaced || before == 0 {
                        age(&folder.join("plugins"), |id| id == GUARD);
                    }
                };
                stage.start_until(place, change).await;
                stage.user_sends(RUDE).await;
                let left = stage.ours();
                assert!(left.is_empty(), "{replaced} {company} {place}: unknown");
                stage.goes_on();
                stage.until_parked_are(before + 1).await;
                assert!(stage.ours().is_empty(), "{replaced} {company} {place}");
                assert_eq!(stage.shared.live(GUARD).is_some(), replaced);
            }
        }
    }
}

/// Another program has the list open, so the one of before the freeze cannot be
/// replaced in this start. The next one does it.
#[cfg(windows)]
#[tokio::test]
async fn a_text_waits_for_a_guard_that_cannot_be_updated_now() {
    for company in [false, true] {
        let mut stage = Stage::with_a_guard(company).await;
        let mut list = None;
        let change = |folder: &Path| {
            let plugins = folder.join("plugins");
            age(&plugins, |id| id == GUARD);
            list = Some(held(&plugins.join("installed.json"), true));
        };
        stage.start_until("end", change).await;
        stage.user_sends(RUDE).await;
        stage.goes_on();
        stage.until_parked_are(1).await;
        assert!(stage.ours().is_empty(), "{company}");
        assert!(stage.shared.live(GUARD).is_none());

        drop(list);
        stage.start_until("end", |_| {}).await;
        stage.user_sends(RUDE).await;
        stage.goes_on();
        stage.until_parked_are(2).await;
        assert!(stage.ours().is_empty(), "{company}");
        assert!(stage.shared.live(GUARD).is_some());
    }
}

/// Another program has the guard's compiled code open. It is asked all the same.
#[cfg(windows)]
#[tokio::test]
async fn a_guard_runs_while_its_compiled_code_is_held() {
    let mut stage = Stage::with_a_guard(true).await;
    let only = |folder: &Path| {
        let mut entries = std::fs::read_dir(folder).unwrap();
        entries.next().unwrap().unwrap().path()
    };
    let mut code = None;
    let hold = |folder: &Path| {
        let compiled = only(&folder.join("compiled")).join(GUARD);
        code = Some(held(&only(&compiled), false));
    };
    stage.start_until("end", hold).await;
    stage.user_sends(RUDE).await;
    stage.goes_on();
    stage.until_parked_are(1).await;
    assert!(stage.ours().is_empty());
    let runs = |stage: &Stage| stage.shared.engine().status(GUARD).is_some();
    assert!(stage.shared.live(GUARD).is_some() && runs(&stage));
    drop(code);
}

/// Three texts ended it, so it is asked nothing more.
#[tokio::test]
async fn a_text_waits_for_the_user_when_the_guard_is_paused() {
    let mut stage = Stage::with_a_guard(true).await;
    for count in 1..=3 {
        stage.user_sends("bad #t").await;
        stage.until_parked_are(count).await;
    }
    stage
        .until("the pause", |stage| {
            let status = stage.shared.engine().status(GUARD);
            status.is_some_and(|status| status.hooks_suspended)
        })
        .await;
    stage.user_sends("fine #p").await;
    stage.until_parked_are(4).await;
    assert!(stage.ours().is_empty());
}

/// One the user turned off holds nothing once that is known.
#[tokio::test]
async fn a_text_does_not_wait_for_a_guard_that_is_off() {
    for company in [false, true] {
        let mut stage = Stage::with_a_guard(company).await;
        stage
            .shared
            .files()
            .run(|files| files.set_enabled(GUARD, false));
        stage
            .until("the switch", |stage| {
                let rows = &stage.app.plugins.listing.rows;
                rows.iter()
                    .any(|row| row.id == GUARD && row.off == Some(Off::Disabled))
            })
            .await;
        stage.start_until("end", |_| {}).await;
        stage.user_sends(RUDE).await;
        stage.goes_on();
        stage
            .until("the send", |stage| stage.ours() == [RUDE])
            .await;
        assert!(stage.held().is_empty());
    }
}

/// An edit and files take the same way.
#[tokio::test]
async fn an_edit_and_files_wait_for_a_guard_that_starts() {
    let mut stage = Stage::with_a_guard(true).await;
    let own = Message {
        content: Content::text("Teh message"),
        ..receipt_tests::own_message("own", FIRST + 90)
    };
    stage.worker.archive.insert_message(&own, None).unwrap();
    let path = stage.folder.path().join("notes.pdf");
    std::fs::write(&path, b"synthetic").unwrap();
    stage.start_until(GUARD, |_| {}).await;
    let edits = stage.worker.edit_sequence;
    for command in [
        Command::EditText {
            chat: PEER.into(),
            id: "own".into(),
            text: "The message #o".into(),
            mentions: Vec::new(),
        },
        Command::SendFiles {
            chat: PEER.into(),
            paths: vec![path],
            documents: true,
            view_once: false,
            caption: Some(RUDE.into()),
            mentions: Vec::new(),
            quoting: None,
        },
    ] {
        stage.app.accounts[0].backend.send(command);
    }
    stage.all_work().await;
    assert_eq!(stage.worker.edit_sequence, edits, "the edit left");
    stage.goes_on();
    // What left has no card.
    stage.until_parked_are(2).await;
    assert_eq!(stage.worker.edit_sequence, edits);
}

/// A message that comes meanwhile is heard of by each, whichever is on first.
#[tokio::test]
async fn a_message_waits_for_the_last_plugin_that_starts() {
    const LAST: &str = "example.letters";
    let code = wat::parse_str(include_str!("guard.wat")).unwrap();
    let sender = built(SENDER, "1.0.0", SENDS, &code).leak();
    let guest = include_str!("../../../../plugins/runtime/tests/guest.wat");
    let last = packed(LETTERS, &wat::parse_str(guest).unwrap()).leak();
    let both = bundle(vec![
        ("sender.parlo-plugin", sender),
        ("letters.parlo-plugin", last),
    ]);
    let mut stage = Stage::carrying(Limits::default(), both);
    stage.agrees_to(SENDER).await;
    stage.agrees_to(LAST).await;
    stage.start_until(LAST, |_| {}).await;
    stage.all_work().await;
    // It writes into its log when it hears of it.
    let said = Message {
        content: Content::text("@w"),
        ..message(PEER, "late", FIRST + 100)
    };
    assert!(stage.worker.archive_message(said, None, None, false));
    stage.all_work().await;
    assert!(stage.shared.live(SENDER).is_some() && stage.shared.live(LAST).is_none());
    stage.goes_on();
    stage
        .until("the message", |stage| stage.logs().contains("null"))
        .await;
}

/// A click on a card from the run before, and what a plugin sends that is on
/// already.
#[tokio::test]
async fn a_held_text_and_a_plugins_own_wait_for_a_guard_that_starts() {
    let mut stage = Stage::with_a_guard(true).await;
    stage.user_sends(RUDE).await;
    stage.until_parked_are(1).await;
    for place in ["list", GUARD] {
        stage.start_until(place, |_| {}).await;
        let held = stage.worker.plugins.tickets().first().cloned();
        // What the window shows of it comes with the first frames.
        stage.all_work().await;
        let held = held.or_else(|| stage.held().first().cloned()).unwrap();
        let press = Op::Card {
            ticket: held.id.clone(),
            press: Press::Send(vec![(GUARD.to_owned(), "rude".to_owned())]),
        };
        let backend = &stage.app.accounts[0].backend;
        backend.send(Command::Plugin(Box::new(press)));
        stage.all_work().await;
        assert!(stage.ours().is_empty(), "{place}: the card");
        if place == "list" {
            // This click is lost with this Parlo.
            continue;
        }

        let account = stage.app.accounts[0].id.0.clone();
        let text = crate::plugins::types::Content::Text { text: RUDE.into() };
        let confirmation = Confirmation {
            plugin: SENDER.into(),
            cause: "f1".into(),
            from: ChatRef {
                account: "other".into(),
                chat: "from".into(),
            },
            messages: [("a".to_owned(), seen(&text, None).unwrap())].into(),
            to: vec![PEER.into()],
        };
        let now = jiff::Timestamp::now().as_millisecond();
        confirm(stage.worker.archive.plugin_data(), &confirmation, now).unwrap();
        let api = Api::new(
            Arc::downgrade(&stage.shared),
            stage.shared.live(SENDER).unwrap(),
        );
        let request = json!({
            "chat": { "account": account, "chat": PEER }, "client-token": "t", "cause": "f1",
            "parts": [{
                "kind": "text", "text": RUDE,
                "of": { "account": "other", "chat": "from", "id": "a" },
            }],
        });
        let answer = tokio::spawn(api.call(HostCall {
            function: Function::OutboxSend,
            request: request.to_string().into(),
            instance: 0,
            from: None,
        }));
        stage.all_work().await;
        assert!(stage.ours().is_empty(), "the plugin's own");
        stage.goes_on();
        // The user's goes, as they said; the plugin's waits for them.
        stage
            .until("the user's text", |stage| stage.ours() == [RUDE])
            .await;
        stage.until("the answer", |_| answer.is_finished()).await;
        answer.await.unwrap().unwrap();
        stage.until_parked_are(1).await;
        assert_eq!(stage.ours(), [RUDE]);
    }
}

/// Stands for the plugin of this id that comes with Parlo, the first of them.
const FORWARD: &str = "parlo.cross-account-forward";

fn with_forward(name: &'static str, package: &'static [u8]) -> Bundle {
    let code = wat::parse_str(include_str!("guard.wat")).unwrap();
    let forward = built(FORWARD, "1.0.0", SENDS, &code).leak();
    bundle(vec![("forward.parlo-plugin", forward), (name, package)])
}

#[tokio::test]
async fn the_tone_guard_judges_what_was_sent_while_another_was_on_already() {
    let (provider, asked) = provider();
    let mut stage = Stage::carrying(
        Limits::default(),
        with_forward("tone-guard.parlo-plugin", TONE_PACKAGE),
    );
    stage.connect().await;
    stage.after_the_old_ones(provider.clone()).await;
    stage.agrees_to(FORWARD).await;
    stage.install_official(TONE).await;
    stage.until_adopted(TONE).await;
    let held = stage.held().len();

    stage.start_until(TONE, |_| {}).await;
    stage.app.settings.llm_providers = vec![provider];
    stage.user_sends("isto é ruim").await;
    assert!(stage.shared.live(FORWARD).is_some());
    assert!(stage.ours().is_empty(), "it left unchecked");
    stage.goes_on();
    stage.until_parked_are(held + 1).await;
    assert!(stage.ours().is_empty());
    let judged = |(path, body): &(String, serde_json::Value)| {
        path.contains("decisions") && body.to_string().contains("ruim")
    };
    assert!(asked.lock().unwrap().iter().any(judged));
}

#[tokio::test]
async fn a_text_is_translated_that_was_sent_while_another_was_on_already() {
    let (provider, _) = provider();
    let mut stage = Stage::carrying(
        Limits::default(),
        with_forward("translation.parlo-plugin", TRANSLATION_PACKAGE),
    );
    stage.connect().await;
    stage.after_the_old_ones(provider.clone()).await;
    stage.agrees_to(FORWARD).await;
    stage.install_official(TRANSLATION).await;
    stage.until_adopted(TRANSLATION).await;

    stage.start_until(TRANSLATION, |_| {}).await;
    stage.app.settings.llm_providers = vec![provider];
    stage.user_sends("bom dia").await;
    assert!(stage.shared.live(FORWARD).is_some());
    assert!(stage.ours().is_empty(), "it left as it was typed");
    stage.goes_on();
    stage.open(PEER).await;
    stage.see("BOM DIA").await;
    assert!(stage.ours().iter().all(|text| text == "BOM DIA"));
}

/// A question to a tool is private: the contact must not get it.
#[tokio::test]
async fn a_question_to_a_tool_stays_private_while_another_was_on_already() {
    let mut stage = Stage::carrying(
        Limits::default(),
        with_forward("external-tools.parlo-plugin", TOOLS_PACKAGE),
    );
    stage.connect().await;
    stage.with_old_tools().await;
    stage.agrees_to(FORWARD).await;
    stage.install_official(TOOLS).await;
    stage.until_adopted(TOOLS).await;

    stage.start_until(TOOLS, |_| {}).await;
    stage.user_sends("@CRM is it paid?").await;
    stage.user_sends("see you").await;
    assert!(stage.shared.live(FORWARD).is_some());
    assert!(stage.ours().is_empty(), "the contact got the question");
    stage.goes_on();
    stage
        .until("the other text", |stage| stage.ours() == ["see you"])
        .await;
    stage.open(PEER).await;
    stage.see("@CRM is it paid?").await;
    assert_eq!(stage.ours(), ["see you"]);
}

/// Of the press, and not of when it was known what plugins there are.
#[tokio::test]
async fn a_text_that_waited_for_the_start_has_the_time_of_the_press() {
    let mut stage = Stage::with_a_guard(false).await;
    stage.held.store(true, Ordering::Relaxed);
    stage.start_until("list", |_| {}).await;
    stage.user_sends(RUDE).await;
    let pressed = jiff::Timestamp::now().as_millisecond();
    tokio::time::sleep(Duration::from_millis(300)).await;
    stage.goes_on();
    stage
        .until("the ticket", |stage| stage.held().len() == 1)
        .await;
    let made = stage.held()[0].created_at;
    assert!(made <= pressed, "{} ms late", made - pressed);
    stage.held.store(false, Ordering::Relaxed);
}
