//! The whole chain, with the sample plugin's real package: the window, the
//! files, Wasmtime, and an account's worker with its archive on the disk.

mod adoption;
mod away;
mod bundled;
mod calls;
mod changes;
mod freeze;
mod github;
mod given;
mod kept;
mod made;
mod market;
mod names;
mod offers;
mod page;
mod pair;
mod pilot;
mod sends;
mod starting;
mod times;
mod tools;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use egui::{Event as Input, Pos2, Rect};
use rusqlite::{Connection, OpenFlags};
use tokio::sync::mpsc::UnboundedReceiver;

use super::super::{Worker, receipt_tests};
use crate::app::App;
use crate::archive::Archive;
use crate::backend::{Backend, Command, Event, Waker};
use crate::model::{Action, Content, Delivery, Message};
use crate::plugins::authorize::Scope;
use crate::plugins::data::lifecycle;
use crate::plugins::engine::{Component, Limits, Why};
use crate::plugins::exits::secrets::{Keyring, Locked};
use crate::plugins::host::files::{Compiler, OpenDatabases, Wasm};
use crate::plugins::host::gate::{Op, SetTree};
use crate::plugins::host::{Pause, Shared};
use crate::plugins::install::bundled::Bundle;
use crate::plugins::install::guard::Mark;
use crate::plugins::install::{Accepted, Inherits};
use crate::plugins::runtime::HostApi;
use crate::plugins::types::{ChatRef, Error, Keep, MessageRef, UiAction, UiKey, code};
use crate::plugins::ui::{Anchor, tree};

const SAMPLE: &[u8] =
    include_bytes!("../../../../tests/fixtures/plugins/parlo.sample-0.0.1.parlo-plugin");
const PLUGIN: &str = "parlo.sample";
const ITEM: &str = "Count a click";
const KEY: [u8; 32] = [7; 32];
const PEER: &str = receipt_tests::PEER;
const LOCKED: &str = "15550002222@s.whatsapp.net";
/// When each chat's first message came; the second is a minute later.
const FIRST: i64 = 1_700_000_000;

/// The databases without the user's keyring: the archive has a fixture key.
struct Fixture(PathBuf);

impl OpenDatabases for Fixture {
    fn app(&self, create: bool) -> anyhow::Result<Option<Connection>> {
        let path = self.0.join("plugins.db");
        Ok((create || path.exists())
            .then(|| Connection::open(path))
            .transpose()?)
    }

    fn account(&self, _: &str) -> anyhow::Result<Connection> {
        let archive = self.0.join("archive.db");
        let connection = Connection::open_with_flags(archive, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let key: String = KEY.iter().map(|byte| format!("{byte:02x}")).collect();
        connection.pragma_update(None, "key", format!("x'{key}'"))?;
        Ok(connection)
    }
}

struct Stage {
    ctx: egui::Context,
    app: App,
    shared: Arc<Shared>,
    commands: UnboundedReceiver<Command>,
    to_app: std::sync::mpsc::Sender<Event>,
    worker: Worker,
    events: std::sync::mpsc::Receiver<Event>,
    inbox: UnboundedReceiver<Command>,
    time: f64,
    /// While it is set, nothing compiles.
    held: Arc<AtomicBool>,
    /// Where its starts stand still.
    pause: Arc<Pause>,
    /// The plugin whose command its next starts run.
    command: Option<&'static str>,
    /// A keyring of its own, for its next starts.
    vault: Option<Arc<Vault>>,
    limits: Limits,
    bundle: Bundle,
    /// Last: the others have its files open.
    folder: Folder,
}

/// Lets go of what threads of its own have open.
impl Drop for Stage {
    fn drop(&mut self) {
        let shared = Arc::clone(&self.shared);
        // Off this thread, as in `restart_after`.
        let _ = std::thread::spawn(move || shared.close()).join();
    }
}

/// Where a stage's Parlo keeps everything. Windows deletes no file that is
/// open, and the last of the threads that had one may still be ending.
struct Folder(tempfile::TempDir);

impl std::ops::Deref for Folder {
    type Target = tempfile::TempDir;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let until = Instant::now() + Duration::from_secs(1);
        while std::fs::remove_dir_all(self.0.path()).is_err() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// A keyring that can be locked.
#[derive(Default)]
struct Vault {
    locked: AtomicBool,
    kept: std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>,
}

impl Vault {
    fn open(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, std::collections::HashMap<String, Vec<u8>>>, Locked> {
        match self.locked.load(Ordering::Relaxed) {
            true => Err(Locked),
            false => Ok(self.kept.lock().unwrap()),
        }
    }
}

impl Keyring for Vault {
    fn get(&self, entry: &str) -> Result<Option<zeroize::Zeroizing<Vec<u8>>>, Locked> {
        Ok(self
            .open()?
            .get(entry)
            .cloned()
            .map(zeroize::Zeroizing::new))
    }

    fn set(&self, entry: &str, secret: &[u8]) -> Result<(), Locked> {
        self.open()?.insert(entry.to_owned(), secret.to_owned());
        Ok(())
    }

    fn delete(&self, entry: &str) -> Result<(), Locked> {
        self.open()?.remove(entry);
        Ok(())
    }
}

/// Wasmtime, which can be held up as it is on a slow computer.
struct Held {
    wasm: Wasm,
    /// Of this launch alone.
    held: Arc<AtomicBool>,
}

impl Compiler for Held {
    fn compile(
        &self,
        plugin: &str,
        wasm: &[u8],
        mark: Mark,
        api: Arc<dyn HostApi>,
    ) -> Result<Arc<dyn Component>, Why> {
        while self.held.load(Ordering::Relaxed) {
            // The stage has another one: this Parlo ended. It would work in
            // the same folder as the next, which no two real ones do.
            if Arc::strong_count(&self.held) == 1 {
                return Err(Why::Trapped("this Parlo ended".to_owned()));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.wasm.compile(plugin, wasm, mark, api)
    }

    fn forget(&self, plugin: &str) {
        self.wasm.forget(plugin);
    }
}

fn app(
    folder: &Path,
    held: &Arc<AtomicBool>,
    pause: &Arc<Pause>,
    limits: &Limits,
    bundle: Bundle,
    command: Option<&'static str>,
    vault: Option<&Arc<Vault>>,
) -> (
    App,
    Arc<Shared>,
    UnboundedReceiver<Command>,
    std::sync::mpsc::Sender<Event>,
) {
    let (mut app, _) = App::headless(
        crate::paths::AppDirs::under(&folder.join("app")),
        crate::settings::Settings::default(),
    );
    let (backend, commands, to_app) = Backend::recording_with_events();
    app.accounts[0].backend = backend;
    let shared = Shared::with_limits(
        folder.join("plugins"),
        folder.join("logs"),
        Box::new(Fixture(folder.to_owned())),
        Arc::new(Held {
            wasm: Wasm::new(folder.join("compiled")),
            held: Arc::clone(held),
        }),
        Waker::default(),
        limits.clone(),
    );
    *shared.pause.lock().unwrap() = Arc::clone(pause);
    if let Some(plugin) = command {
        shared.only_run(plugin);
    }
    if let Some(vault) = vault {
        shared.set_keyring(Arc::clone(vault) as _);
    }
    shared.files().carry(bundle);
    app.plugins.adopt(Arc::clone(&shared));
    (app, shared, commands, to_app)
}

fn message(chat: &str, id: &str, at: i64) -> Message {
    Message {
        chat: chat.into(),
        sender: chat.into(),
        from_me: false,
        status: Delivery::None,
        content: Content::text("The engine weaves patterns"),
        ..receipt_tests::own_message(id, at)
    }
}

impl Stage {
    fn new() -> Self {
        Self::with(Limits::default())
    }

    fn with(limits: Limits) -> Self {
        Self::carrying(limits, Bundle::default())
    }

    fn carrying(limits: Limits, bundle: Bundle) -> Self {
        let folder = Folder(tempfile::tempdir().unwrap());
        let (mut worker, events, inbox, _) = receipt_tests::worker();
        worker.archive =
            Archive::open_encrypted_for_test(&folder.path().join("archive.db"), &KEY).unwrap();
        for (chat, name) in [(PEER, "Ada"), (LOCKED, "Grace")] {
            worker.archive.ensure_chat(chat, name).unwrap();
            for (id, at) in [("m1", FIRST), ("m2", FIRST + 60)] {
                worker
                    .archive
                    .insert_message(&message(chat, id, at), None)
                    .unwrap();
            }
        }
        worker.archive.set_locked(LOCKED, true).unwrap();
        worker.open_change_log();
        let held = Arc::default();
        let pause = Arc::default();
        let (app, shared, commands, to_app) =
            app(folder.path(), &held, &pause, &limits, bundle, None, None);
        let ctx = egui::Context::default();
        let mut stage = Self {
            ctx,
            app,
            shared,
            commands,
            to_app,
            worker,
            events,
            inbox,
            time: 0.0,
            held,
            pause,
            command: None,
            vault: None,
            limits,
            bundle,
            folder,
        };
        stage.app.attach(&stage.ctx);
        stage.worker.emit_chats();
        stage
    }

    /// Ends Parlo and starts it again on what is on the disk.
    async fn restart(&mut self) {
        self.restart_after(|_| {}).await;
    }

    /// The same, with `change` made to its folder while no Parlo runs.
    async fn restart_after(&mut self, change: impl FnOnce(&Path)) {
        // Off this thread, which is inside the test's own runtime and is the
        // worker's, too: a real one goes on while the window waits.
        let closing = Arc::clone(&self.shared);
        let closing = std::thread::spawn(move || closing.close());
        while !closing.is_finished() {
            self.work().await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        closing.join().unwrap();
        change(self.folder.path());
        // What the one before was held up in ends with it. Let go here, it
        // would write the same compiled files as this one, at the same time.
        let is_held = self.held.load(Ordering::Relaxed);
        self.held = Arc::new(AtomicBool::new(is_held));
        let (app, shared, commands, to_app) = app(
            self.folder.path(),
            &self.held,
            &self.pause,
            &self.limits,
            self.bundle,
            self.command,
            self.vault.as_ref(),
        );
        (self.app, self.shared) = (app, shared);
        (self.commands, self.to_app) = (commands, to_app);
        self.ctx = egui::Context::default();
        self.app.attach(&self.ctx);
        // Its account's worker starts over too.
        self.worker.plugins = Default::default();
        self.worker.open_change_log();
        self.worker.emit_chats();
    }

    /// Has the worker do what it was asked.
    async fn work(&mut self) {
        while let Ok(command) = self.commands.try_recv() {
            self.worker.handle_command(command).await;
        }
        while let Ok(command) = self.inbox.try_recv() {
            self.worker.handle_command(command).await;
        }
    }

    /// Lets every part that has work do it, then draws a frame.
    async fn turn(&mut self, input: Vec<Input>) -> egui::FullOutput {
        self.work().await;
        for event in self.events.try_iter() {
            self.to_app.send(event).unwrap();
        }
        self.time += 0.05;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1180.0, 900.0))),
            time: Some(self.time),
            focused: true,
            events: input,
            ..Default::default()
        };
        let app = &mut self.app;
        let mut output = self.ctx.clone().run_ui(raw, |ui| {
            let ctx = ui.ctx().clone();
            app.background_frame(&ctx);
            app.frame_ui(ui);
        });
        output.textures_delta.clear();
        output
    }

    /// Turns until `text` is on screen, and says where.
    async fn see(&mut self, text: &str) -> Rect {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let output = self.turn(Vec::new()).await;
            if let Some(rect) = seen(&output, text) {
                return rect;
            }
            assert!(
                Instant::now() < deadline,
                "{text:?} never came: {:?}\n{}",
                painted(&output),
                self.logs()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// What Parlo and the plugins wrote in the plugins' logs.
    fn logs(&self) -> String {
        let logs = std::fs::read_dir(self.folder.path().join("logs"));
        let logs = logs.into_iter().flatten().flatten();
        logs.filter_map(|log| std::fs::read_to_string(log.path()).ok())
            .collect()
    }

    /// The same for a whole text, such as a button's.
    async fn see_exactly(&mut self, text: &str) -> Rect {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let output = self.turn(Vec::new()).await;
            if let Some(rect) = found(&output, &|painted| painted == text) {
                return rect;
            }
            assert!(
                Instant::now() < deadline,
                "{text:?} never came: {:?}",
                painted(&output)
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Turns until `done`.
    async fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !done(self) {
            if Instant::now() >= deadline {
                let output = self.turn(Vec::new()).await;
                let (screen, logs) = (painted(&output), self.logs());
                panic!("{what} never came: {screen:?}\n{logs}");
            }
            self.turn(Vec::new()).await;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Whether `text` is on screen once everything has settled.
    async fn sees(&mut self, text: &str) -> bool {
        let mut seen_now = false;
        for _ in 0..20 {
            let output = self.turn(Vec::new()).await;
            seen_now = seen(&output, text).is_some();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        seen_now
    }

    async fn open(&mut self, chat: &str) {
        self.open_at(chat, "m1").await;
    }

    async fn open_at(&mut self, chat: &str, id: &str) {
        self.app.actions.push(Action::OpenChat(chat.into()));
        self.until("the messages", |stage| {
            stage
                .app
                .conversations
                .get(chat)
                .is_some_and(|conversation| conversation.message(id).is_some())
        })
        .await;
    }

    async fn open_menu(&mut self, chat: &str, id: &str) {
        self.app.open_message_menu = Some((chat.into(), id.into()));
        self.see("Copy message ID").await;
        if self.sees("Plugins").await {
            self.open_plugins_menu().await;
        }
    }

    /// Opens the menu of a chat's row in the list.
    async fn open_chat_menu(&mut self, name: &str) {
        let row = self.see(name).await.center();
        let button = |pressed| Input::PointerButton {
            pos: row,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.turn(vec![Input::PointerMoved(row)]).await;
        self.turn(vec![button(true)]).await;
        self.turn(vec![button(false)]).await;
        self.see("Archive").await;
    }

    /// Opens the plugins' submenu in it, with a pointer that arrives there.
    async fn open_plugins_menu(&mut self) {
        let row = self.see("Plugins").await.center();
        for left in [8.0, 0.0] {
            let at = row - egui::vec2(left, 0.0);
            self.turn(vec![Input::PointerMoved(at)]).await;
        }
    }

    async fn close_menu(&mut self) {
        for pressed in [true, false] {
            self.turn(vec![key(egui::Key::Escape, pressed)]).await;
        }
        assert!(!self.sees("Copy message ID").await, "the menu closed");
    }

    /// Closes a chat's menu.
    async fn close_menus(&mut self) {
        for pressed in [true, false] {
            self.turn(vec![key(egui::Key::Escape, pressed)]).await;
        }
        assert!(!self.sees("Archive").await, "the menu closed");
    }

    async fn click(&mut self, at: Pos2) {
        let button = |pressed| Input::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        // Long enough for a control that has just come to take it.
        for _ in 0..12 {
            self.turn(vec![Input::PointerMoved(at)]).await;
        }
        self.turn(vec![button(true)]).await;
        self.turn(vec![button(false)]).await;
        self.turn(vec![Input::PointerGone]).await;
    }

    async fn install(&mut self) {
        self.install_from(SAMPLE, PLUGIN).await;
        // An open menu does not change, so its item has to be there first.
        self.until("the plugin's menu", |stage| {
            stage.app.plugins.draws_at(Anchor::MessageMenu)
        })
        .await;
    }

    async fn install_from(&mut self, package: &[u8], id: &str) {
        let folder = self.folder.path().join("plugins/development").join(id);
        unpack(package, &folder);
        self.shared.files().run(move |files| files.propose(&folder));
        self.until("the consent", |stage| stage.app.plugins.question.is_some())
            .await;
        let question = self.app.plugins.question.take().unwrap();
        assert_eq!(question.id, id);
        assert!(!question.lines.is_empty());
        assert!(self.shared.live(id).is_none(), "not before the answer");
        self.shared.files().run(|files| {
            files.answer(Some(Accepted {
                scope: Scope::EveryAccount,
                locked_chats: false,
                drop_waiting: false,
            }));
        });
        self.until("the plugin", |stage| stage.shared.live(id).is_some())
            .await;
    }

    /// The sample draws `text` under the second message, for this run only.
    async fn draw(&mut self, text: &str, began: i64) -> Result<(), Error> {
        let json = format!(r#"{{"type":"Text","spans":[{{"text":"{text}"}}]}}"#);
        let drawing = tree::parse(Anchor::MessageBand, &json).unwrap();
        self.set_tree(SetTree {
            live: self.shared.live(PLUGIN).unwrap(),
            anchor: Anchor::MessageBand,
            key: UiKey::Message(MessageRef {
                account: self.app.accounts[0].id.0.clone(),
                chat: PEER.into(),
                id: "m2".into(),
            }),
            tree: Some((json, drawing)),
            keep: Keep::Session,
            began: Some(began),
        })
        .await
    }

    async fn set_tree(&mut self, set: SetTree) -> Result<(), Error> {
        let (reply, answer) = tokio::sync::oneshot::channel();
        let op = Op::SetTree {
            set: Box::new(set),
            reply,
        };
        self.worker
            .handle_command(Command::Plugin(Box::new(op)))
            .await;
        answer.await.unwrap()
    }

    /// How many records the account keeps for plugins, which have no table
    /// before the first and after an unlink.
    fn records(&self) -> i64 {
        let connection = self.worker.archive.plugin_data();
        let has_table: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'plugin_records')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if !has_table {
            return 0;
        }
        connection
            .query_row("SELECT count(*) FROM plugin_records", [], |row| row.get(0))
            .unwrap()
    }
}

fn key(key: egui::Key, pressed: bool) -> Input {
    Input::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

fn unpack(package: &[u8], folder: &Path) {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(package)).unwrap();
    std::fs::create_dir_all(folder).unwrap();
    archive.extract(folder).unwrap();
}

/// Where a painted text holds `text`.
fn seen(output: &egui::FullOutput, text: &str) -> Option<Rect> {
    found(output, &|painted| painted.contains(text))
}

fn painted(output: &egui::FullOutput) -> Vec<String> {
    let texts = std::cell::RefCell::new(Vec::new());
    found(output, &|text| {
        texts.borrow_mut().push(text.to_owned());
        false
    });
    texts.into_inner()
}

fn found(output: &egui::FullOutput, is: &dyn Fn(&str) -> bool) -> Option<Rect> {
    fn find(shape: &egui::Shape, is: &dyn Fn(&str) -> bool) -> Option<Rect> {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, is)),
            egui::Shape::Text(painted) if is(painted.galley.text()) => {
                Some(painted.galley.rect.translate(painted.pos.to_vec2()))
            }
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|clipped| find(&clipped.shape, is))
}

#[tokio::test]
async fn the_sample_is_enabled_clicked_drawn_and_survives_a_restart() {
    let mut stage = Stage::new();
    stage.open(PEER).await;
    stage.install().await;

    // The item is in the menu by itself.
    stage.open_menu(PEER, "m1").await;
    let item = stage.see(ITEM).await;
    stage.click(item.center()).await;
    stage.see("Clicks on this message: 1").await;
    stage.open_menu(PEER, "m1").await;
    let item = stage.see(ITEM).await;
    stage.click(item.center()).await;
    stage.see("Clicks on this message: 2").await;
    assert!(!stage.sees("Clicks on this message: 1").await);
    assert_eq!(stage.records(), 1);

    // After a restart the band is there though nothing of the plugin runs,
    // and it counts on from what it kept.
    stage.restart().await;
    stage.open(PEER).await;
    stage.see("Clicks on this message: 2").await;
    let status = stage.shared.engine().status(PLUGIN);
    assert!(status.is_none_or(|status| !status.running), "{status:?}");
    stage.open_menu(PEER, "m1").await;
    let item = stage.see(ITEM).await;
    stage.click(item.center()).await;
    stage.see("Clicks on this message: 3").await;

    // Off, nothing of it is left on screen; on again, all of it is back.
    stage
        .shared
        .files()
        .run(|files| files.set_enabled(PLUGIN, false));
    stage
        .until("the end", |stage| stage.shared.live(PLUGIN).is_none())
        .await;
    assert!(!stage.sees("Clicks on this message").await);
    stage.open_menu(PEER, "m1").await;
    assert!(!stage.sees(ITEM).await);
    stage.close_menu().await;
    stage
        .shared
        .files()
        .run(|files| files.set_enabled(PLUGIN, true));
    stage.see("Clicks on this message: 3").await;

    // A message deleted here takes its record along.
    stage.worker.archive.delete_message(PEER, "m1").unwrap();
    stage.worker.emit(Event::MessageDeleted {
        chat: PEER.into(),
        id: "m1".into(),
    });
    assert_eq!(stage.records(), 0);
}

#[tokio::test]
async fn a_click_works_right_after_two_chats_became_one() {
    let mut stage = Stage::new();
    stage.open(PEER).await;
    stage.install().await;
    for count in 1..=3 {
        stage.open_menu(PEER, "m1").await;
        let item = stage.see(ITEM).await;
        // As the phone names the people of the chats, just after linking.
        let lid = format!("9{count}");
        let chat = format!("{lid}@lid");
        stage.worker.archive.ensure_chat(&chat, "Mary").unwrap();
        stage
            .worker
            .archive
            .insert_message(&message(&chat, "m1", FIRST), None)
            .unwrap();
        stage
            .worker
            .archive
            .put_lid(&lid, &format!("1555000333{count}"))
            .unwrap();
        stage.click(item.center()).await;
        stage.see(&format!("Clicks on this message: {count}")).await;
    }
}

#[tokio::test]
async fn a_locked_chat_sees_nothing_of_a_plugin_and_a_plugin_nothing_of_it() {
    let mut stage = Stage::new();
    stage.install().await;
    stage.open(PEER).await;
    stage.open_menu(PEER, "m1").await;
    stage.see(ITEM).await;
    stage.close_menu().await;

    stage.app.settings.set_chat_lock_code(Some("123456"));
    stage
        .app
        .actions
        .push(Action::UnlockLockedFolder("123456".into()));
    stage
        .until("the locked folder", |stage| stage.app.locked_folder_open())
        .await;
    stage.open(LOCKED).await;
    stage.open_menu(LOCKED, "m1").await;
    assert!(!stage.sees(ITEM).await);
    stage.close_menu().await;

    // Even a click that comes for it, as from a menu open when it was locked.
    let action = UiAction {
        anchor: "message-menu".into(),
        key: UiKey::Message(MessageRef {
            account: stage.app.accounts[0].id.0.clone(),
            chat: LOCKED.into(),
            id: "m1".into(),
        }),
        action: "count".into(),
        values: Default::default(),
    };
    let op = Op::Act {
        plugin: PLUGIN.into(),
        action,
        shown: Vec::new(),
    };
    stage.app.accounts[0]
        .backend
        .send(Command::Plugin(Box::new(op)));
    assert!(!stage.sees("Clicks on this message").await);
    assert_eq!(stage.records(), 0, "nothing was ever kept");
}

/// A chat cleared up to its first message loses the trees that are only in
/// memory, and a handler that ran meanwhile cannot bring one back.
#[tokio::test]
async fn a_cleared_chat_takes_its_trees_off_the_screen_at_once() {
    const BAND: &str = "Read before the clear";
    let mut stage = Stage::new();
    stage.install().await;
    stage.open(PEER).await;
    stage.open_menu(PEER, "m2").await;
    let item = stage.see(ITEM).await;
    stage.click(item.center()).await;
    stage.see("Clicks on this message: 1").await;

    let began = lifecycle::began();
    assert!(stage.draw(BAND, began).await.is_ok());
    stage.see(BAND).await;

    assert!(stage.worker.empty_chat(PEER, FIRST, false, true));
    // What the second message keeps on the disk is drawn again.
    stage.see("Clicks on this message: 1").await;
    assert!(!stage.sees(BAND).await);
    let late = stage.draw(BAND, began).await.unwrap_err();
    assert_eq!(late.code, code::GONE);
    assert!(!stage.sees(BAND).await);

    // The number is unlinked: nothing is left, on screen or on the disk.
    stage.worker.plugins_unlinked();
    assert!(!stage.sees("Clicks on this message").await);
    assert_eq!(stage.records(), 0);
}

/// Who agrees to a package from elsewhere sees whose place it takes, and what
/// it finds there.
#[tokio::test]
async fn the_consent_says_whose_place_a_package_takes() {
    let mut stage = Stage::new();
    let folder = stage.folder.path().join("plugins/development/sample");
    unpack(SAMPLE, &folder);
    stage
        .shared
        .files()
        .run(move |files| files.propose(&folder));
    stage
        .until("the consent", |stage| stage.app.plugins.question.is_some())
        .await;
    stage
        .app
        .actions
        .push(Action::Open(crate::model::Page::Plugins));
    stage.see("Allow and turn on").await;
    assert!(!stage.sees("It takes the place of").await);
    let question = stage.app.plugins.question.as_mut().unwrap();
    question.inherits = Some(Inherits {
        name: "Voice notes".into(),
        scope: Scope::EveryAccount,
        locked_chats: true,
    });
    stage
        .see("It takes the place of Voice notes, with everything that one kept and its settings. Works in every account, locked chats included.")
        .await;
}

/// The runtime's misbehaving guest: it does what the letter after "@" in a
/// message says, `k` answers and `t` traps.
const LETTERS: &str = r#"
manifest = 1
id = "example.letters"
name = "Letters"
version = "1.0.0"
description = "Does what it is told"
license = "MIT"
authors = ["Ada"]
api = "0.1.0"

[[events]]
event = "message.stored"
"#;

fn packed(manifest: &str, wasm: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (name, content) in [
        ("parlo-plugin.toml", manifest.as_bytes()),
        ("plugin.wasm", wasm),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(content).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[tokio::test]
async fn three_trapped_messages_pause_that_kind_alone_and_resume_brings_it_back() {
    const ID: &str = "example.letters";
    let mut stage = Stage::with(Limits {
        delays: [Duration::from_millis(5); 3],
        ..Limits::default()
    });
    stage.install().await;
    let guest = include_str!("../../../plugins/runtime/tests/guest.wat");
    let package = packed(LETTERS, &wat::parse_str(guest).unwrap());
    stage.install_from(&package, ID).await;
    stage.open(PEER).await;
    let status = |stage: &Stage| stage.shared.engine().status(ID).unwrap_or_default();
    let mut number = 0;
    let mut says = |stage: &mut Stage, text: &str| {
        number += 1;
        let said = Message {
            content: Content::text(text),
            ..message(PEER, &format!("l{number}"), FIRST + 100 + number)
        };
        assert!(stage.worker.archive_message(said, None, None, false));
    };
    for _ in 0..3 {
        says(&mut stage, "@t");
    }
    stage
        .until("the pause", |stage| status(stage).events_suspended)
        .await;
    assert!(!status(&stage).actions_suspended && !status(&stage).ready_given_up);
    stage.see("Letters failed too often and was paused").await;
    says(&mut stage, "@k");
    assert_eq!(status(&stage).missed, 1);

    // The other plugin goes on. The notice covers the menu until it is
    // dismissed.
    stage.app.toasts.clear();
    stage.open_menu(PEER, "m1").await;
    // The menu moves once its size is known.
    assert!(stage.sees(ITEM).await);
    let item = stage.see(ITEM).await;
    stage.click(item.center()).await;
    stage.see("Clicks on this message: 1").await;

    stage
        .app
        .actions
        .push(Action::Open(crate::model::Page::Plugins));
    stage
        .see("It failed too often on new messages and gets none for now. Messages it missed: 1.")
        .await;
    let resume = stage.see_exactly("Resume").await;
    stage.click(resume.center()).await;
    stage
        .until("the end of the pause", |stage| {
            !status(stage).events_suspended
        })
        .await;
    says(&mut stage, "@k");
    stage
        .until("the next message", |stage| status(stage).running)
        .await;
    assert!(!stage.sees("It failed too often").await);

    // What happened is in its log, on the page too.
    stage.configure(ID);
    stage.click_in_view("Show the log").await;
    stage.see("Too many failures: event is suspended").await;
}

/// `parlo plugin dev` and a build only write the folder.
#[tokio::test]
async fn a_plugin_in_development_is_loaded_again_when_its_folder_changes() {
    let mut stage = Stage::new();
    stage.install().await;
    let manifest = stage
        .folder
        .path()
        .join("plugins/development")
        .join(PLUGIN)
        .join("parlo-plugin.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(
        &manifest,
        text.replace("\"0.0.1\"\ndescr", "\"0.0.20\"\ndescr"),
    )
    .unwrap();
    stage
        .until("the new version", |stage| {
            stage
                .shared
                .live(PLUGIN)
                .is_some_and(|live| live.manifest.version.to_string() == "0.0.20")
        })
        .await;
    assert!(stage.app.plugins.question.is_none(), "it asks nothing new");
}
