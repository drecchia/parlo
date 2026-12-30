//! The sound of a call ends for a plugin the moment it stops, however that is,
//! and the call itself goes on.

use serde_json::json;

use super::*;
use crate::plugins::host::gate::calls::Call;
use crate::plugins::runtime::Function;

const EAR: &str = "example.ear";
const OTHER: &str = "example.other";

/// Its guest does what the letter after "@" in a message says.
fn listener(id: &str, version: &str) -> Vec<u8> {
    let guest = include_str!("../../../../plugins/runtime/tests/guest.wat");
    packed(&manifest_of(id, version), &wat::parse_str(guest).unwrap())
}

fn manifest_of(id: &str, version: &str) -> String {
    format!(
        r#"
manifest = 1
id = "{id}"
name = "Ear"
version = "{version}"
description = "Listens to calls"
license = "MIT"
authors = ["Ada"]
api = "0.1.0"

[[capabilities]]
kind = "calls:audio"
setting = "listen"

[[events]]
event = "message.stored"

[[settings]]
key = "listen"
type = "bool"
scope = "app"
default = false
label = "Listen to calls"

[[contributes."call-band@1"]]
id = "heard"
"#
    )
}

/// What the devices and the engine of a call hold.
struct Line {
    generation: u64,
    device_mic: async_channel::Sender<Vec<i16>>,
    engine_mic: async_channel::Receiver<Vec<i16>>,
    engine_speaker: async_channel::Sender<Vec<i16>>,
    device_speaker: async_channel::Receiver<Vec<i16>>,
}

impl Line {
    /// Both sides say something, and hear each other.
    async fn talk(&self) {
        self.device_mic.send(vec![1; 320]).await.unwrap();
        assert_eq!(self.engine_mic.recv().await.unwrap(), vec![1; 320]);
        self.engine_speaker.send(vec![2; 320]).await.unwrap();
        assert_eq!(self.device_speaker.recv().await.unwrap(), vec![2; 320]);
    }

    fn is(&self, chat: &str) -> Call {
        Call {
            generation: self.generation,
            id: format!("call-{}", self.generation),
            chat: Some(chat.to_owned()),
            began: FIRST + 600,
            from_me: false,
            video: false,
            group: false,
            link: false,
            rings: false,
            active: true,
            muted: false,
            outcome: None,
        }
    }
}

impl Stage {
    async fn listens(&mut self, id: &'static str) {
        self.install_from(&listener(id, "0.0.1"), id).await;
        self.shared
            .files()
            .run(move |files| files.set_setting(id, "listen", json!(true)));
        self.until("its code", |stage| {
            let on = stage.app_setting(id, "listen") == Some(json!(true));
            on && stage.shared.engine().status(id).is_some()
        })
        .await;
        // The worker hears of it in the next frame.
        for _ in 0..3 {
            self.turn(Vec::new()).await;
        }
    }

    /// A call is set up here, and both sides talk.
    async fn call_up(&mut self, generation: u64, chat: &str) -> Line {
        let (device_mic, microphone) = async_channel::bounded(4);
        let (speaker, device_speaker) = async_channel::bounded(8);
        let ends = self.shared.tap_call(generation, chat, microphone, speaker);
        let line = Line {
            generation,
            device_mic,
            engine_mic: ends.0,
            engine_speaker: ends.1,
            device_speaker,
        };
        self.worker
            .plugins
            .call(&self.worker.archive, line.is(chat));
        line.talk().await;
        line
    }

    async fn stops_by(&mut self, how: How) {
        let files = self.shared.files();
        match how {
            How::Off | How::OffAlone => files.run(|files| files.set_enabled(EAR, false)),
            How::Removed => files.run(|files| files.uninstall(EAR, false)),
            How::Updated | How::Broken => {
                let folder = self.folder.path().join("plugins/development").join(EAR);
                let wasm = folder.join("plugin.wasm");
                let code = std::fs::read(&wasm).unwrap();
                unpack(&listener(EAR, "0.0.2"), &folder);
                if how == How::Broken {
                    // Half of it: it is a package, and no program.
                    std::fs::write(&wasm, &code[..code.len() / 2]).unwrap();
                }
                self.shared.files().run(move |files| files.propose(&folder));
            }
            How::Suspended => {
                for number in 0..3 {
                    let said = Message {
                        content: Content::text("@t"),
                        ..message(PEER, &format!("t{number}"), FIRST + 100 + number)
                    };
                    assert!(self.worker.archive_message(said, None, None, false));
                }
            }
            How::ElsewhereOnly => files.run(|files| {
                let access = Accepted {
                    scope: Scope::Accounts(["9".to_owned()].into()),
                    locked_chats: false,
                    drop_waiting: false,
                };
                files.set_access(EAR, access);
            }),
        }
        self.until("the end of it", |stage| {
            let live = stage.shared.live(EAR);
            let status = stage.shared.engine().status(EAR).unwrap_or_default();
            match how {
                How::Off | How::OffAlone | How::Removed | How::Broken => live.is_none(),
                How::Updated => {
                    live.is_some_and(|live| live.manifest.version.to_string() == "0.0.2")
                }
                How::Suspended => status.events_suspended,
                // The page is told after it counts. Else what it said before
                // would read as the access that is given back later.
                How::ElsewhereOnly => {
                    live.is_some_and(|live| live.grant().scope != Scope::EveryAccount)
                        && !stage.shows_every_account()
                }
            }
        })
        .await;
    }

    async fn runs_again(&mut self, how: How) {
        match how {
            How::Off | How::OffAlone => self
                .shared
                .files()
                .run(|files| files.set_enabled(EAR, true)),
            How::Removed | How::Broken => {
                // From the development folder once more.
                let package = listener(EAR, "0.0.3");
                let folder = self.folder.path().join("plugins/development").join(EAR);
                unpack(&package, &folder);
                // One that is still being removed is refused.
                while self.app.plugins.question.is_none() && self.shared.live(EAR).is_none() {
                    let folder = folder.clone();
                    self.shared.files().run(move |files| files.propose(&folder));
                    for _ in 0..5 {
                        self.turn(Vec::new()).await;
                    }
                }
                if self.app.plugins.question.take().is_some() {
                    self.shared.files().run(|files| {
                        files.answer(Some(Accepted {
                            scope: Scope::EveryAccount,
                            locked_chats: false,
                            drop_waiting: false,
                        }));
                    });
                }
            }
            How::Updated => {}
            How::Suspended => self.shared.resume(EAR),
            How::ElsewhereOnly => self.gives_the_account_back(),
        }
        self.until("it again", |stage| {
            let status = stage.shared.engine().status(EAR);
            stage.shared.live(EAR).is_some()
                && stage.shows_every_account()
                && status.is_some_and(|status| !status.events_suspended)
        })
        .await;
        for _ in 0..5 {
            self.turn(Vec::new()).await;
        }
    }

    fn gives_the_account_back(&self) {
        self.shared.files().run(|files| {
            let access = Accepted {
                scope: Scope::EveryAccount,
                locked_chats: false,
                drop_waiting: false,
            };
            files.set_access(EAR, access);
        });
    }

    /// Whether the page says that the plugin works in every account.
    fn shows_every_account(&self) -> bool {
        let rows = &self.app.plugins.listing.rows;
        rows.iter()
            .any(|row| row.id == EAR && row.scope == Scope::EveryAccount)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    Off,
    /// And no other plugin is on.
    OffAlone,
    Removed,
    Updated,
    Broken,
    Suspended,
    /// The user takes the account of the call away from it.
    ElsewhereOnly,
}

#[tokio::test]
async fn a_plugin_that_stops_hears_no_more_of_the_call_however_it_stops() {
    for how in [
        How::Off,
        How::OffAlone,
        How::Removed,
        How::Updated,
        How::Broken,
        How::Suspended,
        How::ElsewhereOnly,
    ] {
        let mut stage = Stage::with(Limits {
            delays: [Duration::from_millis(5); 3],
            ..Limits::default()
        });
        stage.listens(EAR).await;
        if how != How::OffAlone {
            stage.listens(OTHER).await;
        }
        let line = stage.call_up(1, PEER).await;
        assert_eq!(stage.shared.sound_waits(1, EAR), Some(640), "{how:?}");

        stage.stops_by(how).await;
        assert_eq!(stage.shared.sound_waits(1, EAR), None, "{how:?}: at once");
        line.talk().await;
        stage.runs_again(how).await;
        line.talk().await;
        assert_eq!(stage.shared.sound_waits(1, EAR), None, "{how:?}: again");
        assert!(stage.shared.hears_call(1, EAR).is_none(), "{how:?}");
        // Both of them trapped.
        if !matches!(how, How::OffAlone | How::Suspended) {
            assert_eq!(stage.shared.sound_waits(1, OTHER), Some(3 * 640), "{how:?}");
        }

        // The next call is another matter.
        let next = stage.call_up(2, PEER).await;
        assert_eq!(stage.shared.sound_waits(2, EAR), Some(640), "{how:?}");
        drop(next);
    }
}

/// The user goes by what the page shows: with the access on it, the next call
/// is heard, however long the change waited before it counted.
#[tokio::test]
async fn a_call_is_heard_as_soon_as_the_page_shows_the_access_given_back() {
    let mut stage = Stage::new();
    stage.listens(EAR).await;
    stage.stops_by(How::ElsewhereOnly).await;
    let (go_on, held) = std::sync::mpsc::channel::<()>();
    stage.shared.files().run(move |_| {
        let _ = held.recv();
    });
    stage.gives_the_account_back();
    for _ in 0..20 {
        stage.turn(Vec::new()).await;
    }
    assert!(!stage.shows_every_account(), "not before it counts");
    let line = stage.call_up(1, PEER).await;
    assert_eq!(stage.shared.sound_waits(1, EAR), None);
    drop(line);

    go_on.send(()).unwrap();
    stage
        .until("the access on the page", Stage::shows_every_account)
        .await;
    let _line = stage.call_up(2, PEER).await;
    assert_eq!(stage.shared.sound_waits(2, EAR), Some(640));
}

/// With no plugin left the account's worker tells nobody of its calls. One that
/// ended meanwhile must not be there for a plugin that is turned on later.
#[tokio::test]
async fn a_call_that_ends_while_no_plugin_is_on_leaves_nothing() {
    let mut stage = Stage::new();
    stage.listens(EAR).await;
    let line = stage.call_up(1, PEER).await;
    stage.stops_by(How::OffAlone).await;
    for _ in 0..3 {
        stage.turn(Vec::new()).await;
    }
    let mut over = line.is(PEER);
    (over.active, over.muted) = (false, true);
    over.outcome = Some(crate::model::CallStatus::Answered);
    stage.worker.plugins.call_over(&stage.worker.archive, over);
    drop(line);
    stage.runs_again(How::OffAlone).await;
    assert!(!stage.shared.knows_of_a_call(), "nothing of it is left");
}

/// Whoever calls for the first time has no chat here before the call is over.
#[tokio::test]
async fn a_first_call_is_heard_and_can_own_what_a_plugin_keeps() {
    const NEW: &str = "15550009999@s.whatsapp.net";
    const UNKNOWN: &str = "990001112223@lid";
    let mut stage = Stage::new();
    stage.listens(EAR).await;
    let line = stage.call_up(1, NEW).await;
    assert_eq!(stage.shared.sound_waits(1, EAR), Some(640));
    let account = stage.app.accounts[0].id.0.clone();
    let call = json!({"account": account, "chat": NEW, "call": "call-1"});
    let put = json!({"ops": [{"op": "put", "owner": call, "key": "kept", "value": 1}]});
    let kept = stage.asks(EAR, Function::StoreBatch, put).await;
    assert_eq!(kept.map_err(|why| why.code), Ok("{}".to_owned()));
    let at = json!({"owner": call, "key": "kept"});
    let kept = stage.asks(EAR, Function::StoreGet, at).await;
    assert_eq!(kept.map_err(|why| why.code), Ok("1".to_owned()));
    let tree = json!({"anchor": "call-band@1", "key": {"call": call}, "keep": "session",
        "tree": {"v": 1, "root": {"kind": "text", "text": "Hi"}}});
    let drawn = stage.asks(EAR, Function::UiSet, tree).await;
    assert_ne!(
        drawn.err().map(|why| why.code),
        Some(code::OUT_OF_SCOPE.to_owned())
    );
    drop(line);

    // A privacy id whose number nobody knows can be that of the locked chat.
    let line = stage.call_up(2, UNKNOWN).await;
    assert_eq!(stage.shared.sound_waits(2, EAR), None);
    drop(line);
    drop(stage.call_up(3, LOCKED).await);
    assert_eq!(stage.shared.sound_waits(3, EAR), None);
    stage.worker.archive.set_locked(LOCKED, false).unwrap();
    stage.worker.emit_chats();
    for _ in 0..3 {
        stage.turn(Vec::new()).await;
    }
    let _line = stage.call_up(4, UNKNOWN).await;
    assert_eq!(stage.shared.sound_waits(4, EAR), Some(640));

    // Locked while it is up.
    let line = stage.call_up(5, PEER).await;
    assert_eq!(stage.shared.sound_waits(5, EAR), Some(640));
    stage.worker.archive.set_locked(PEER, true).unwrap();
    stage.worker.emit_chats();
    for _ in 0..3 {
        stage.turn(Vec::new()).await;
    }
    assert_eq!(stage.shared.sound_waits(5, EAR), None);
    line.talk().await;
}

/// One without a switch of its own for it hears calls while it is on, once the
/// user has read the notice: each time they turn it on.
#[tokio::test]
async fn a_plugin_that_hears_calls_while_it_is_on_waits_for_the_notice() {
    const TITLE: &str = "will listen to your calls";
    let mut stage = Stage::new();
    stage.connect().await;
    let package = listener_without_a_switch();
    stage.install_from(&package, EAR).await;
    let hears = |stage: &Stage| stage.shared.is_heard(PEER);
    stage.see(TITLE).await;
    assert!(!hears(&stage));
    // Closed without an answer, Parlo asks again.
    stage.restart().await;
    stage.connect().await;
    stage.see(TITLE).await;
    assert!(!hears(&stage));
    stage.click_on("Turn on").await;
    stage.until("the calls", hears).await;
    stage.restart().await;
    stage.connect().await;
    stage.until("the calls", hears).await;
    assert!(!stage.sees(TITLE).await, "it was read");

    let turns = |stage: &Stage, on: bool| {
        let files = stage.shared.files();
        files.run(move |files| files.set_enabled(EAR, on));
    };
    turns(&stage, false);
    stage
        .until("the end", |stage| stage.shared.live(EAR).is_none())
        .await;
    turns(&stage, true);
    stage.see(TITLE).await;
    assert!(!hears(&stage));
    // No is no to the plugin, which does nothing else.
    stage.click_on("Cancel").await;
    stage
        .until("the end", |stage| stage.shared.live(EAR).is_none())
        .await;
    assert!(!stage.sees(TITLE).await);
}

fn listener_without_a_switch() -> Vec<u8> {
    let guest = include_str!("../../../../plugins/runtime/tests/guest.wat");
    let manifest = manifest_of(EAR, "0.0.1").replace("setting = \"listen\"\n", "");
    packed(&manifest, &wat::parse_str(guest).unwrap())
}

impl Stage {
    async fn hears_calls(&mut self) {
        self.connect().await;
        self.install_from(&listener_without_a_switch(), EAR).await;
        self.see(NOTICE).await;
        self.click_on("Turn on").await;
        self.until("the calls", |stage| stage.shared.is_heard(PEER))
            .await;
    }
}

const NOTICE: &str = "will listen to your calls";

/// Another author's may take its place, and the user said yes to the first.
#[tokio::test]
async fn a_plugin_from_elsewhere_has_no_yes_to_the_notice() {
    let mut stage = Stage::new();
    stage.hears_calls().await;
    let file = stage.folder.path().join("other.parlo-plugin");
    std::fs::write(&file, listener_without_a_switch()).unwrap();
    stage.shared.files().run(move |files| files.propose(&file));
    stage
        .until("the consent", |stage| stage.app.plugins.question.is_some())
        .await;
    stage.app.plugins.question.take();
    stage.shared.files().run(|files| {
        files.answer(Some(Accepted {
            scope: Scope::EveryAccount,
            locked_chats: false,
            drop_waiting: false,
        }));
    });
    stage.see(NOTICE).await;
    assert!(!stage.shared.is_heard(PEER));
}

/// The user may have read it: nobody can say, so nobody asks, and nothing is
/// heard meanwhile.
#[tokio::test]
async fn the_notice_does_not_come_back_while_the_settings_cannot_be_read() {
    let mut stage = Stage::new();
    stage.hears_calls().await;
    let saved = |stage: &Stage| {
        let app = Connection::open(stage.folder.path().join("plugins.db")).unwrap();
        let sql = "SELECT count(*) FROM plugin_settings WHERE key = '@recording-allowed'";
        app.query_row(sql, [], |row| row.get(0)).unwrap_or(0) == 1
    };
    stage.until("the yes on the disk", saved).await;
    stage.can_read(false, false);
    stage.shared.lose_settings();
    assert!(!stage.sees(NOTICE).await);
    assert!(!stage.shared.is_heard(PEER));

    // Who turns it on meanwhile is asked once they can.
    for on in [false, true] {
        let files = stage.shared.files();
        files.run(move |files| files.set_enabled(EAR, on));
        stage
            .until("the switch", |stage| stage.shared.live(EAR).is_some() == on)
            .await;
    }
    assert!(!stage.sees(NOTICE).await);
    assert!(!stage.shared.is_heard(PEER));
    stage.can_read(false, true);
    stage.see(NOTICE).await;
    assert!(!stage.shared.is_heard(PEER));
}
