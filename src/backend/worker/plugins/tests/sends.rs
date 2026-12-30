//! What the user sends, through a real worker, its encrypted archive and real
//! components, up to where the network would take it.

use std::cell::RefCell;
use std::rc::Rc;

use whatsapp_rust::waproto::protobuf::Message as _;

use super::*;
use crate::model::ReplyTarget;
use crate::plugins::host::gate::Press;
use crate::plugins::outbox::tests::fuse;
use crate::plugins::outbox::{State, Ticket};

const GUARD: &str = "example.guard";
const TRANSFORM: &str = "example.transform";

fn manifest(id: &str, stage: &str, rest: &str) -> String {
    format!(
        r#"
manifest = 1
id = "{id}"
name = "{}"
version = "1.0.0"
description = "Looks at what is sent"
license = "MIT"
authors = ["Ada"]
api = "0.1.0"

[[hooks]]
stage = "{stage}@1"
kinds = ["text", "edit", "media"]
{rest}
"#,
        if stage == "guard" { "Guard" } else { "Changer" },
    )
}

/// The worker on a copy of the archive, taken at one moment.
struct Copies(Rc<RefCell<Vec<tempfile::TempDir>>>);

impl Copies {
    /// Copies the archive before and after every commit of the outbox.
    fn of(folder: &Path) -> Self {
        let copies: Rc<RefCell<Vec<tempfile::TempDir>>> = Rc::default();
        let (into, from) = (Rc::clone(&copies), folder.to_owned());
        fuse::watch(move || {
            let copy = tempfile::tempdir().unwrap();
            for file in ["archive.db", "archive.db-wal"] {
                if from.join(file).exists() {
                    std::fs::copy(from.join(file), copy.path().join(file)).unwrap();
                }
            }
            into.borrow_mut().push(copy);
        });
        Self(copies)
    }

    fn taken(self) -> Vec<tempfile::TempDir> {
        fuse::unwatch();
        self.0.take()
    }
}

impl Stage {
    /// Its client has no connection, and says so once a message was handed to
    /// it. Until there the worker takes it for connected.
    pub(super) async fn connect(&mut self) {
        self.worker.client =
            Some(crate::backend::worker::tests::offline_client(&self.folder).await);
        self.worker.gathering.pretends_connected = true;
    }

    pub(super) async fn guard(&mut self, rest: &str) {
        self.hook(GUARD, "guard", rest).await;
    }

    async fn hook(&mut self, id: &str, stage: &str, rest: &str) {
        let wat = if stage == "guard" {
            include_str!("guard.wat")
        } else {
            include_str!("transform.wat")
        };
        let package = packed(&manifest(id, stage, rest), &wat::parse_str(wat).unwrap());
        self.install_from(&package, id).await;
        self.until("its code", |stage| {
            stage.shared.engine().status(id).is_some()
        })
        .await;
        // The window tells the worker, by the way its sends go. `send` here
        // does not take that way, so it must not come first.
        self.until("the worker to hear of it", |stage| {
            stage.worker.plugins.may_hold()
        })
        .await;
    }

    pub(super) async fn send(&mut self, text: &str) {
        self.send_to(PEER, text).await;
    }

    async fn send_to(&mut self, chat: &str, text: &str) {
        let command = Command::SendText {
            chat: chat.into(),
            text: text.into(),
            quoting: None,
            mentions: Vec::new(),
            preview: None,
        };
        // After what the window had told the worker before, as in the one queue
        // it has: how it stands with plugins, in a start's first frame.
        self.work().await;
        self.worker.handle_command(command).await;
    }

    pub(super) fn held(&self) -> Vec<Ticket> {
        self.worker.plugins.tickets().to_vec()
    }

    /// The texts of our own messages, in order.
    pub(super) fn ours(&self) -> Vec<String> {
        ours(&self.worker.archive)
    }

    pub(super) async fn until_sent(&mut self, texts: &[&str]) {
        self.until("the sends", |stage| stage.ours() == texts).await;
        self.until("the end of the tickets", |stage| stage.held().is_empty())
            .await;
    }

    pub(super) async fn until_parked(&mut self) -> Ticket {
        self.until("a held text", |stage| {
            stage
                .held()
                .iter()
                .any(|ticket| ticket.state == State::Parked)
        })
        .await;
        let parked = |ticket: &Ticket| ticket.state == State::Parked;
        self.held().into_iter().find(parked).unwrap()
    }

    pub(super) async fn press(&mut self, ticket: &Ticket, press: Press) {
        let op = Op::Card {
            ticket: ticket.id.clone(),
            press,
        };
        self.worker
            .handle_command(Command::Plugin(Box::new(op)))
            .await;
    }

    /// The upload of a part is done, as if there were a network.
    async fn uploaded(&mut self, ticket: &Ticket, part: u32, id: &str) {
        let worker = &mut self.worker;
        worker.plugins.hand(&ticket.id, part);
        let (_, turn) = worker.send_turn(&PEER.to_owned());
        let turn = worker.plugin_turn(turn);
        worker.plugins.handed();
        let row = Message {
            chat: PEER.into(),
            ..receipt_tests::own_message(id, crate::util::now())
        };
        let raw = crate::backend::worker::outgoing_text("a".into(), None, &[]);
        worker
            .handle_command(Command::Outbound {
                chat: PEER.into(),
                row: Box::new(row),
                raw: raw.encode_to_vec(),
                turn: Some(turn),
            })
            .await;
    }

    fn has_ticket_table(&self) -> bool {
        self.worker
            .archive
            .plugin_data()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'plugin_tickets')",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }
}

fn ours(archive: &Archive) -> Vec<String> {
    let connection = archive.plugin_data();
    let mut rows = connection
        .prepare("SELECT id FROM messages WHERE chat = ?1 AND from_me = 1 ORDER BY rowid")
        .unwrap();
    let ids = rows.query_map([PEER], |row| row.get(0)).unwrap();
    ids.map(|id: Result<String, _>| {
        let message = archive.message(PEER, &id.unwrap()).unwrap().unwrap();
        message.content.editable_text().unwrap().to_owned()
    })
    .collect()
}

const PARK: &str = "on-error = \"park\"\ntimeout = 60";

#[tokio::test]
async fn a_send_no_hook_covers_goes_as_before_and_writes_nothing() {
    let mut stage = Stage::new();
    stage.connect().await;
    // With no plugin at all, and with one that has no hook.
    stage.send("one #o").await;
    assert_eq!(stage.ours(), ["one #o"], "at once");
    stage.install().await;
    stage.send("two #o").await;
    assert_eq!(stage.ours(), ["one #o", "two #o"], "at once");
    assert!(!stage.has_ticket_table());

    // And with a hook for something else.
    stage
        .guard("on-error = \"park\"\ntimeout = 60\nwhen = { chat-kinds = [\"group\"] }")
        .await;
    stage.send("three #o").await;
    assert_eq!(stage.ours().len(), 3, "at once");
    assert!(!stage.has_ticket_table());
}

#[tokio::test]
async fn texts_wait_for_their_guard_and_leave_in_order() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.send("one #p").await;
    assert!(stage.ours().is_empty(), "it waits");
    stage.send("two").await;
    stage.send("three #p").await;
    stage.until_sent(&["one #p", "two", "three #p"]).await;
}

#[tokio::test]
async fn a_transform_changes_the_text_the_guard_sees_and_what_leaves() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.hook(TRANSFORM, "transform", PARK).await;
    // The guard stops an "o": it must see the text as it was changed.
    stage.send("typed #c #o").await;
    stage.until_sent(&["changed #p"]).await;
}

#[tokio::test]
async fn a_text_a_guard_stops_goes_only_with_its_answer() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.send("rude #o").await;
    let held = stage.until_parked().await;
    assert_eq!(held.findings.len(), 1);
    stage.press(&held, Press::Send(Vec::new())).await;
    assert_eq!(stage.held().len(), 1, "not without the answer");
    // One that waits delays no later one.
    stage.send("polite #p").await;
    stage
        .until("the later one", |stage| stage.ours() == ["polite #p"])
        .await;
    let accepted = vec![(GUARD.to_owned(), "rude".to_owned())];
    stage.press(&held, Press::Send(accepted)).await;
    stage.until_sent(&["polite #p", "rude #o"]).await;

    stage.send("worse #n").await;
    let held = stage.until_parked().await;
    let accepted = vec![(GUARD.to_owned(), "rude".to_owned())];
    stage.press(&held, Press::Send(accepted)).await;
    assert_eq!(stage.held().len(), 1, "it has no answer");
    stage.press(&held, Press::Delete).await;
    assert!(stage.held().is_empty());
    assert_eq!(stage.ours().len(), 2);
}

/// A trap, a plugin that is turned off and one that never answers, with each
/// `on-error`.
#[tokio::test]
async fn no_guard_is_passed_over_in_silence() {
    for (on_error, goes) in [("park", false), ("pass", true)] {
        let mut stage = Stage::with(Limits {
            delays: [Duration::from_millis(5); 3],
            ..Limits::default()
        });
        stage.connect().await;
        stage
            .guard(&format!("on-error = \"{on_error}\"\ntimeout = 3"))
            .await;
        let mut sent = Vec::new();
        for text in ["traps #t", "hangs #w"] {
            stage.send(text).await;
            if goes {
                sent.push(text);
                stage.until_sent(&sent).await;
            } else {
                let held = stage.until_parked().await;
                assert_eq!(held.findings.len(), 1, "{text}");
                stage.press(&held, Press::Delete).await;
            }
        }
        // Turned off while it checks: that never sends.
        stage.send("off #w").await;
        stage
            .shared
            .files()
            .run(|files| files.set_enabled(GUARD, false));
        let held = stage.until_parked().await;
        assert_eq!(held.text, "off #w");
        assert_eq!(stage.ours(), sent);
        stage.press(&held, Press::Send(Vec::new())).await;
        sent.push("off #w");
        stage.until_sent(&sent).await;
    }
}

#[tokio::test]
async fn a_locked_chat_is_not_shown_to_the_guard_and_its_text_waits() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.send_to(LOCKED, "secret #p").await;
    let held = stage.until_parked().await;
    assert_eq!(held.chat, LOCKED);
    assert_eq!(held.findings.len(), 1);
}

/// What upstream refuses waits on its card: nothing comes back into the
/// message box behind the user's back.
#[tokio::test]
async fn a_text_refused_after_its_check_waits() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.send("late #p").await;
    stage.worker.gathering.pretends_connected = false;
    let held = stage.until_parked().await;
    assert_eq!(held.text, "late #p");
    assert!(stage.ours().is_empty() && stage.app.composer.is_empty());
    stage.worker.gathering.pretends_connected = true;
    stage.press(&held, Press::Send(Vec::new())).await;
    stage.until_sent(&["late #p"]).await;

    // Refused before any check: upstream's own way, and no ticket.
    stage.worker.gathering.pretends_connected = false;
    stage.send("offline #p").await;
    assert!(stage.held().is_empty());
}

#[tokio::test]
async fn clearing_the_chat_takes_its_held_text() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.send("rude #o").await;
    stage.until_parked().await;
    let now = crate::util::now();
    stage
        .worker
        .archive
        .remove_chat_through(PEER, now, true)
        .unwrap();
    stage.worker.emit(Event::ChatRemoved { chat: PEER.into() });
    stage
        .until("the end of the ticket", |stage| stage.held().is_empty())
        .await;
}

fn files(paths: &[&Path], caption: Option<&str>) -> Command {
    Command::SendFiles {
        chat: PEER.into(),
        paths: paths.iter().map(|path| path.to_path_buf()).collect(),
        documents: true,
        view_once: false,
        caption: caption.map(str::to_owned),
        mentions: Vec::new(),
        quoting: None,
    }
}

/// Files, then a picture, then a file again: three commands and one Send.
#[tokio::test]
async fn one_send_with_files_is_one_ticket_and_what_does_not_leave_waits() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    let path = |name: &str| {
        let path = stage.folder.path().join(name);
        std::fs::write(&path, b"synthetic").unwrap();
        path
    };
    let (one, two, three) = (path("one.pdf"), path("two.pdf"), path("three.pdf"));
    let picture = Command::SendImage {
        chat: PEER.into(),
        width: 2,
        height: 1,
        rgba: vec![1, 2, 3, 255, 4, 5, 6, 255],
        view_once: false,
        caption: None,
        mentions: Vec::new(),
        quoting: None,
    };
    for command in [
        Command::Plugin(Box::new(Op::Together(true))),
        files(&[&one, &two], Some("all of them #o")),
        picture,
        files(&[&three], None),
        Command::Plugin(Box::new(Op::Together(false))),
    ] {
        stage.worker.handle_command(command).await;
    }
    let held = stage.until_parked().await;
    assert_eq!((stage.held().len(), held.parts.len()), (1, 4));
    assert_eq!(held.text, "all of them #o");

    // One of them is gone: none leaves.
    std::fs::remove_file(&three).unwrap();
    let accepted = || Press::Send(vec![(GUARD.to_owned(), "rude".to_owned())]);
    stage.press(&held, accepted()).await;
    let held = stage.until_parked().await;
    assert_eq!(held.parts.len(), 4);
    std::fs::write(&three, b"synthetic").unwrap();

    // The first is uploaded; the others fail, as there is no network.
    stage.press(&held, accepted()).await;
    assert_eq!(stage.held()[0].state, State::Sending);
    stage.uploaded(&held, 0, "document").await;
    let held = stage.until_parked().await;
    assert_eq!(held.parts.len(), 3, "the one that left is not held");
    assert!(held.parts.iter().all(|part| part.number != 0));
    let message = stage.worker.archive.message(PEER, "document").unwrap();
    assert!(message.is_some_and(|message| message.from_me));
}

#[tokio::test]
async fn an_edit_that_waits_shows_the_old_text_and_a_refused_one_keeps_the_new() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    let own = Message {
        content: Content::text("Teh message"),
        ..receipt_tests::own_message("own", FIRST + 90)
    };
    stage.worker.archive.insert_message(&own, None).unwrap();
    let edit = |text: &str| Command::EditText {
        chat: PEER.into(),
        id: "own".into(),
        text: text.into(),
        mentions: Vec::new(),
    };
    stage.events.try_iter().for_each(drop);
    stage.worker.handle_command(edit("The message #p")).await;
    let shown = stage.events.try_iter().find_map(|event| match event {
        Event::MessageUpdated(message) => Some(message.content),
        _ => None,
    });
    assert_eq!(shown.unwrap(), Content::text("Teh message"));
    // There is no network, so WhatsApp does not take it.
    let held = stage.until_parked().await;
    assert_eq!(held.text, "The message #p");
    assert!(stage.app.editing.is_none() && stage.app.composer.is_empty());

    // Accepted, it is in the archive and the ticket is gone.
    let number = stage.worker.edit_sequence + 1;
    stage.press(&held, Press::Send(Vec::new())).await;
    assert_eq!(stage.worker.edit_sequence, number);
    let settled = Command::EditSettled {
        chat: PEER.into(),
        id: "own".into(),
        generation: number,
        text: "The message #p".into(),
        accepted: Ok((Content::text("The message #p"), Vec::new())),
    };
    stage.worker.handle_command(settled).await;
    assert!(stage.held().is_empty());
    assert_eq!(stage.ours(), ["The message #p"]);
}

/// Kills Parlo before and after every commit from the click on Send to the
/// message, for a text that passes and for one the user has to let go.
#[tokio::test]
async fn a_text_is_in_one_place_wherever_parlo_is_killed() {
    for (text, leaves) in [
        ("fine #p", "fine #p"),
        ("typed #c", "changed #p"),
        ("rude #o", "rude #o"),
    ] {
        let mut stage = Stage::new();
        stage.connect().await;
        stage.guard(PARK).await;
        stage.hook(TRANSFORM, "transform", PARK).await;
        let copies = Copies::of(stage.folder.path());
        stage.send(text).await;
        if text == "rude #o" {
            let held = stage.until_parked().await;
            let accepted = vec![(GUARD.to_owned(), "rude".to_owned())];
            stage.press(&held, Press::Send(accepted)).await;
        }
        stage.until_sent(&[leaves]).await;
        let copies = copies.taken();
        assert!(copies.len() >= 8, "{} moments", copies.len());
        let mut seen = std::collections::HashSet::new();
        for (moment, copy) in copies.iter().enumerate() {
            let (mut worker, _events, mut inbox, _) = receipt_tests::worker();
            worker.archive =
                Archive::open_encrypted_for_test(&copy.path().join("archive.db"), &KEY).unwrap();
            worker.client = stage.worker.client.clone();
            worker.gathering.pretends_connected = true;
            worker.plugin_op(Op::Tick);
            while let Ok(command) = inbox.try_recv() {
                worker.handle_command(command).await;
            }
            let held = worker.plugins.tickets().to_vec();
            let sent = ours(&worker.archive);
            seen.insert((held.len(), sent.len()));
            if moment == 0 {
                // Not a moment later than typing it.
                assert_eq!((held.len(), sent.len()), (0, 0));
                continue;
            }
            assert_eq!(held.len() + sent.len(), 1, "{text}, moment {moment}");
            for ticket in &held {
                assert_eq!(ticket.state, State::Parked, "nothing goes by itself");
                assert_eq!(ticket.typed, text);
            }
            // A second start changes nothing.
            worker.plugins = Default::default();
            worker.plugin_op(Op::Tick);
            assert_eq!(worker.plugins.tickets().len(), held.len());
            assert_eq!(ours(&worker.archive), sent);
        }
        assert!(seen.contains(&(1, 0)) && seen.contains(&(0, 1)), "{seen:?}");
    }
}

impl Stage {
    pub(super) async fn press_button(&mut self, label: &str) {
        self.see_exactly(label).await;
        // The card grows as its text is known.
        self.sees(label).await;
        let button = self.see_exactly(label).await;
        self.click(button.center()).await;
    }

    fn focused(&self) -> Option<egui::Id> {
        self.ctx.memory(|memory| memory.focused())
    }
}

#[tokio::test]
async fn a_stopped_text_is_on_a_card_with_what_can_be_done() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.open(PEER).await;
    stage.turn(Vec::new()).await;
    let before = stage.focused();
    stage.send("rude #o").await;
    stage.see("Guard: Too rude").await;
    stage.see_exactly("rude #o").await;
    assert_eq!(stage.focused(), before, "it takes no focus");

    // Send does nothing until the answer is ticked.
    stage.press_button("Send").await;
    assert_eq!(stage.held()[0].state, State::Parked);
    stage.press_button("Send anyway").await;
    assert_eq!(stage.held()[0].state, State::Parked, "a tick sends nothing");
    stage.press_button("Send").await;
    stage.until_sent(&["rude #o"]).await;
    assert!(!stage.sees("Too rude").await);

    // Without an answer there is no Send at all.
    stage.send("worse #n").await;
    stage.see("Guard: Too rude").await;
    assert!(!stage.sees("Send anyway").await);
    stage.press_button("Delete").await;
    stage
        .until("the end of the ticket", |stage| stage.held().is_empty())
        .await;
    assert_eq!(stage.ours(), ["rude #o"]);
}

#[tokio::test]
async fn edit_gives_back_what_was_typed_and_never_over_another_text() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.open(PEER).await;
    stage.send("rude #o").await;
    stage.until_parked().await;
    stage.app.composer = "something else".into();
    stage.press_button("Edit").await;
    stage.see("Empty the message box first.").await;
    assert_eq!(stage.app.composer, "something else");
    assert_eq!(stage.held().len(), 1);
    stage.app.composer.clear();
    stage.press_button("Edit").await;
    stage
        .until("the text", |stage| stage.app.composer == "rude #o")
        .await;
    stage
        .until("the end of the ticket", |stage| stage.held().is_empty())
        .await;
    let drafts = stage.worker.archive.drafts().unwrap();
    assert!(
        drafts
            .iter()
            .any(|(chat, text)| chat == PEER && text == "rude #o")
    );
    assert!(stage.ours().is_empty());
}

#[tokio::test]
async fn a_transform_that_refuses_a_text_gives_it_back_or_holds_it() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.hook(TRANSFORM, "transform", PARK).await;
    stage.open(PEER).await;
    stage.send("again #b").await;
    stage
        .until("the text", |stage| stage.app.composer == "again #b")
        .await;
    stage.see("One is waiting").await;
    stage
        .until("the end of the ticket", |stage| stage.held().is_empty())
        .await;
    // The box is in use now.
    stage.send("another #b").await;
    let held = stage.until_parked().await;
    assert_eq!(held.text, "another #b");
    assert_eq!(stage.app.composer, "again #b");

    // While a transform holds it there is no Send: which text would it be?
    stage.see_exactly("another #b").await;
    assert!(stage.sees("Delete").await);
    stage.press_button("Send").await;
    assert_eq!(stage.held()[0].state, State::Parked);
    assert!(stage.ours().is_empty());
}

#[tokio::test]
async fn a_text_held_elsewhere_is_told_of_and_a_locked_chat_is_not_named() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.send("rude #o").await;
    stage.until_parked().await;
    let name = stage.app.chat_title_of(PEER);
    stage
        .see(&format!("A message to {name} was not sent."))
        .await;
    stage.app.toasts.clear();
    stage.send_to(LOCKED, "secret #p").await;
    stage.see("A message was not sent.").await;
    assert!(!stage.sees("secret").await);
}

/// The card outlives Parlo, and the plugin that held its text.
#[tokio::test]
async fn a_held_text_is_there_after_a_restart_also_with_every_plugin_off() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.send("rude #o").await;
    stage.until_parked().await;
    stage.restart().await;
    stage.open(PEER).await;
    stage.see("Guard: Too rude").await;

    stage
        .shared
        .files()
        .run(|files| files.set_enabled(GUARD, false));
    stage
        .until("the end of the plugin", |stage| {
            stage.shared.live(GUARD).is_none()
        })
        .await;
    stage.restart().await;
    stage.open(PEER).await;
    stage.see_exactly("rude #o").await;
    assert!(stage.ours().is_empty(), "nothing goes by itself");
    stage.press_button("Send anyway").await;
    stage.press_button("Send").await;
    stage.until_sent(&["rude #o"]).await;
}

#[tokio::test]
async fn a_text_that_went_unchecked_leaves_a_line_until_the_next_check() {
    let mut stage = Stage::with(Limits {
        delays: [Duration::from_millis(5); 3],
        ..Limits::default()
    });
    stage.connect().await;
    stage.guard("on-error = \"pass\"\ntimeout = 60").await;
    stage.open(PEER).await;
    stage.send("traps #t").await;
    stage.until_sent(&["traps #t"]).await;
    stage.see("Not checked by Guard since").await;
    stage.send("fine #p").await;
    stage.until_sent(&["traps #t", "fine #p"]).await;
    assert!(!stage.sees("Not checked by Guard").await);
}

/// Wherever the message box is not drawn, the card still is.
#[tokio::test]
async fn the_card_is_there_while_selecting_when_blocked_and_is_read_aloud() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.open(PEER).await;
    stage.send("rude #o").await;
    stage
        .until("the announcement", |stage| {
            let spoken = stage.app.announcer.spoken();
            spoken.contains(&"Your message was not sent. Guard: Too rude")
        })
        .await;
    stage.app.actions.push(Action::SelectMessage("m1".into()));
    stage
        .until("the selection", |stage| stage.app.selection.is_some())
        .await;
    assert!(stage.sees("Guard: Too rude").await);
    stage.app.selection = None;
    stage.app.blocklist.ids = Some([PEER.to_owned()].into());
    stage.see("You blocked this contact").await;
    assert!(stage.sees("Guard: Too rude").await);
}

/// Every control of the card can be reached and used with the keyboard alone.
#[tokio::test]
async fn the_card_can_be_used_without_a_mouse() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.open(PEER).await;
    stage.send("rude #o").await;
    stage.see("Guard: Too rude").await;
    stage.ctx.enable_accesskit();
    let mut used = Vec::new();
    let mut passed = Vec::new();
    for _ in 0..80 {
        stage.turn(vec![key(egui::Key::Tab, true)]).await;
        let output = stage.turn(vec![key(egui::Key::Tab, false)]).await;
        let label = focused_label(&output).unwrap_or_default();
        // The tick comes first.
        if label == "Send anyway" || (label == "Send" && !used.is_empty()) {
            // A control that has just come does not listen yet.
            for _ in 0..12 {
                stage.turn(Vec::new()).await;
            }
            for pressed in [true, false] {
                stage.turn(vec![key(egui::Key::Space, pressed)]).await;
            }
            used.push(label);
        }
        if used.len() == 2 {
            break;
        }
        passed.push(focused_label(&output));
    }
    assert_eq!(used, ["Send anyway", "Send"], "{passed:?}");
    stage.until_sent(&["rude #o"]).await;
}

/// What a screen reader says the focused control is.
fn focused_label(output: &egui::FullOutput) -> Option<String> {
    let tree = output.platform_output.accesskit_update.as_ref()?;
    let (_, node) = tree.nodes.iter().find(|(id, _)| *id == tree.focus)?;
    node.label().map(str::to_owned)
}

/// How a kill finds a send: what WhatsApp's client was asked for and never
/// answered.
#[derive(Clone, Copy, Debug)]
enum Unanswered {
    Text,
    Edit,
    Upload,
}

/// A client that takes what it is given and never answers, then a kill. What
/// may have left is said to, and nothing sends it again but the user.
#[tokio::test]
async fn what_whatsapp_never_answered_is_not_sent_again_by_itself() {
    use crate::plugins::outbox::PartState;
    for what in [Unanswered::Text, Unanswered::Edit, Unanswered::Upload] {
        let mut stage = Stage::new();
        stage.connect().await;
        stage.guard(PARK).await;
        let own = Message {
            content: Content::text("Teh message"),
            ..receipt_tests::own_message("own", FIRST + 90)
        };
        stage.worker.archive.insert_message(&own, None).unwrap();
        let path = stage.folder.path().join("notes.pdf");
        std::fs::write(&path, b"synthetic").unwrap();
        let edits = stage.worker.edit_sequence;
        let command = match what {
            Unanswered::Text => Command::SendText {
                chat: PEER.into(),
                text: "once #p".into(),
                quoting: None,
                mentions: Vec::new(),
                preview: None,
            },
            Unanswered::Edit => Command::EditText {
                chat: PEER.into(),
                id: "own".into(),
                text: "The message #p".into(),
                mentions: Vec::new(),
            },
            Unanswered::Upload => files(&[&path], Some("this #p")),
        };
        stage.worker.handle_command(command).await;
        // Whatever the client answers is lost, as with a network that hangs.
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            while let Ok(command) = stage.inbox.try_recv() {
                let answer = match &command {
                    Command::Sent { .. }
                    | Command::EditSent { .. }
                    | Command::EditSettled { .. }
                    | Command::Outbound { .. } => true,
                    Command::Plugin(op) => matches!(**op, Op::PartLost { .. }),
                    _ => false,
                };
                if !answer {
                    stage.worker.handle_command(command).await;
                }
            }
            let asked = match what {
                Unanswered::Text => stage.ours().len() == 2,
                Unanswered::Edit => stage.worker.edit_sequence > edits,
                Unanswered::Upload => stage
                    .held()
                    .first()
                    .is_some_and(|ticket| ticket.state == State::Sending),
            };
            if asked {
                break;
            }
            assert!(Instant::now() < deadline, "{what:?} was never handed over");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let copy = tempfile::tempdir().unwrap();
        for file in ["archive.db", "archive.db-wal"] {
            let from = stage.folder.path().join(file);
            if from.exists() {
                std::fs::copy(from, copy.path().join(file)).unwrap();
            }
        }

        let (mut worker, _events, mut inbox, _) = receipt_tests::worker();
        worker.archive =
            Archive::open_encrypted_for_test(&copy.path().join("archive.db"), &KEY).unwrap();
        worker.client = stage.worker.client.clone();
        worker.gathering.pretends_connected = true;
        let before = ours(&worker.archive);
        for _ in 0..3 {
            worker.plugins = Default::default();
            worker.plugin_op(Op::Tick);
            while let Ok(command) = inbox.try_recv() {
                worker.handle_command(command).await;
            }
            assert_eq!(ours(&worker.archive), before, "{what:?}");
            assert_eq!(worker.edit_sequence, 0, "{what:?}");
            let held = worker.plugins.tickets();
            if matches!(what, Unanswered::Text) {
                // It is a message already, which upstream shows as not yet
                // sent.
                assert_eq!((held.len(), before.len()), (0, 2));
                continue;
            }
            assert_eq!(held.len(), 1, "{what:?}");
            assert_eq!(held[0].state, State::Parked, "{what:?}");
            let known = match what {
                // No message was made of it yet, so nobody can have it.
                Unanswered::Upload => PartState::Waiting,
                _ => PartState::Unknown,
            };
            assert_eq!(held[0].parts[0].state, known, "{what:?}");
        }
        if matches!(what, Unanswered::Edit) {
            // The user may still have it sent again, knowing that.
            let ticket = worker.plugins.tickets()[0].id.clone();
            let known = (
                crate::plugins::outbox::HOST.to_owned(),
                "maybe-sent".to_owned(),
            );
            for (accepted, edits) in [(Vec::new(), 0), (vec![known], 1)] {
                worker.plugin_op(Op::Card {
                    ticket: ticket.clone(),
                    press: Press::Send(accepted),
                });
                assert_eq!(worker.edit_sequence, edits);
            }
        }
    }
}

#[tokio::test]
async fn a_long_text_can_be_read_whole_and_the_cards_leave_room_for_the_chat() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.open(PEER).await;
    let long: Vec<String> = (1..=12).map(|line| format!("line {line}")).collect();
    let long = format!("{} #o", long.join("\n"));
    stage.send(&long).await;
    stage.see("Guard: Too rude").await;
    let output = stage.turn(Vec::new()).await;
    let shown = painted(&output)
        .into_iter()
        .find(|text| text.contains("line 1"));
    assert!(shown.is_some());
    let button = stage.see("Show the whole text").await;
    stage.click(button.center()).await;
    stage.see("Show less").await;

    // Three of them are no higher than a third of the window.
    for text in ["second #o", "third #o"] {
        stage.send(text).await;
    }
    stage.see_exactly("third #o").await;
    assert!(stage.sees("third #o").await);
    let output = stage.turn(Vec::new()).await;
    let top = found(&output, &|text| text == "Not sent").unwrap().top();
    assert!(top > 500.0, "{top}");
}

/// The first of them that holds the text back shows which was asked first.
#[tokio::test]
async fn the_user_says_which_transform_comes_first() {
    const OTHER: &str = "example.another";
    let mut stage = Stage::new();
    stage.connect().await;
    stage.hook(TRANSFORM, "transform", PARK).await;
    let order = crate::ui::settings::plugins::At::Order;
    crate::ui::settings::plugins::open_page(&mut stage.app, order);
    stage
        .see("When two plugins that change what you send")
        .await;
    stage.hook(OTHER, "transform", PARK).await;
    stage.see("These plugins change what you send").await;

    stage.send("one #k").await;
    let held = stage.until_parked().await;
    assert_eq!(held.holder.as_deref(), Some(OTHER));
    stage.press(&held, Press::Delete).await;
    stage
        .shared
        .files()
        .run(|files| files.swap_turns(OTHER, TRANSFORM));
    let first = |stage: &Stage| stage.shared.in_order()[0].id.clone();
    stage
        .until("the new order", |stage| first(stage) == TRANSFORM)
        .await;
    stage.send("two #k").await;
    let held = stage.until_parked().await;
    assert_eq!(held.holder.as_deref(), Some(TRANSFORM));

    stage.restart().await;
    stage
        .until("both plugins", |stage| stage.shared.all_live().len() == 2)
        .await;
    assert_eq!(first(&stage), TRANSFORM, "it is kept");
}

/// Files, a text or a picture held for a chat that is not on screen.
fn files_to(chat: &str, path: &Path) -> Command {
    Command::SendFiles {
        chat: chat.into(),
        paths: vec![path.to_owned()],
        documents: true,
        view_once: false,
        caption: None,
        mentions: Vec::new(),
        quoting: None,
    }
}

fn together(starts: bool) -> Command {
    Command::Plugin(Box::new(Op::Together(starts)))
}

const OTHER: &str = "15550003333@s.whatsapp.net";

impl Stage {
    async fn order(&mut self, command: Command) {
        self.worker.handle_command(command).await;
    }

    fn edit(id: &str, text: &str) -> Command {
        Command::EditText {
            chat: PEER.into(),
            id: id.into(),
            text: text.into(),
            mentions: Vec::new(),
        }
    }

    fn own_message(&self, id: &str, text: &str) {
        let own = Message {
            content: Content::text(text),
            ..receipt_tests::own_message(id, FIRST + 90)
        };
        self.worker.archive.insert_message(&own, None).unwrap();
    }

    /// The refusals the window was told of since the last time.
    fn refusals(&self) -> Vec<Event> {
        let refused =
            |event: &Event| matches!(event, Event::SendRefused { .. } | Event::EditRefused { .. });
        self.events.try_iter().filter(refused).collect()
    }
}

#[tokio::test]
async fn a_refused_send_of_files_takes_no_later_file_along() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.worker.archive.ensure_chat(OTHER, "Alan").unwrap();
    // The hook covers one of the chats only.
    stage.guard(PARK).await;
    stage.worker.blocklist.ids = Some([OTHER.to_owned()].into());
    let path = PathBuf::from("one.pdf");
    stage.order(together(true)).await;
    stage.order(files_to(OTHER, &path)).await;
    stage.order(files_to(OTHER, &path)).await;
    stage.order(together(false)).await;
    assert_eq!(stage.refusals().len(), 2);
    stage.worker.blocklist.ids = Some(Default::default());
    stage.order(files_to(PEER, Path::new("two.pdf"))).await;
    stage.order(files_to(OTHER, Path::new("three.pdf"))).await;
    let held = stage.held();
    let chats: Vec<_> = held.iter().map(|ticket| ticket.chat.as_str()).collect();
    assert_eq!(chats, [PEER, OTHER], "each at once, in its own chat");
    assert!(held.iter().all(|ticket| ticket.parts.len() == 1));
}

/// While it is not known yet whether a hook is on.
#[tokio::test]
async fn two_sends_of_files_before_the_plugins_are_known_stay_two() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.worker.archive.ensure_chat(OTHER, "Alan").unwrap();
    stage.guard(PARK).await;
    let account = stage.app.accounts[0].id.0.clone();
    stage.worker.plugins = Default::default();
    let expect = Op::Expect {
        shared: Arc::clone(&stage.shared),
        account: account.clone(),
    };
    stage.order(Command::Plugin(Box::new(expect))).await;
    for (chat, count) in [(PEER, 2), (OTHER, 3)] {
        stage.order(together(true)).await;
        for number in 0..count {
            let name = PathBuf::from(format!("{number}.pdf"));
            stage.order(files_to(chat, &name)).await;
        }
        stage.order(together(false)).await;
    }
    assert!(stage.held().is_empty());
    let attach = Op::Attach {
        shared: Arc::clone(&stage.shared),
        account,
    };
    stage.order(Command::Plugin(Box::new(attach))).await;
    let held = stage.held();
    let sends: Vec<_> = held
        .iter()
        .map(|ticket| (ticket.chat.as_str(), ticket.parts.len()))
        .collect();
    assert_eq!(sends, [(PEER, 2), (OTHER, 3)]);
}

/// Its hook fails because Parlo closes, and this one lets a text go when it
/// fails.
#[tokio::test]
async fn quitting_during_a_check_sends_nothing() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard("on-error = \"pass\"\ntimeout = 60").await;
    stage.send("checked #w").await;
    let shared = Arc::clone(&stage.shared);
    let closing = std::thread::spawn(move || shared.close());
    while !closing.is_finished() {
        stage.work().await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // The worker was behind: this was sent before Parlo began to close.
    stage.send("behind #p").await;
    stage.work().await;
    assert!(stage.ours().is_empty(), "{:?}", stage.ours());
    let texts: Vec<_> = stage.held().iter().map(|held| held.text.clone()).collect();
    assert_eq!(texts, ["checked #w", "behind #p"]);
    assert!(stage.held().iter().all(|held| held.state == State::Parked));
}

/// Upstream's edit needs a client and no connection: that may be back once the
/// edit is ready.
#[tokio::test]
async fn an_edit_without_a_connection_does_not_pass_its_guard() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.own_message("own", "Teh message");
    stage.worker.gathering.pretends_connected = false;
    stage.refusals();
    stage.order(Stage::edit("own", "The message #o")).await;
    assert_eq!(stage.worker.edit_sequence, 0, "it was not handed over");
    let refused = stage.refusals();
    assert!(
        matches!(&refused[..], [Event::EditRefused { text, .. }] if text == "The message #o"),
        "{refused:?}"
    );
    assert!(stage.held().is_empty());
}

/// The window was hidden for longer than the outbox waits for it.
#[tokio::test]
async fn a_text_the_window_takes_late_is_on_no_card() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.open(PEER).await;
    stage.send("rude #o").await;
    let held = stage.until_parked().await;
    stage.press(&held, Press::Edit).await;
    tokio::time::sleep(Duration::from_millis(10_500)).await;
    stage.order(Command::Plugin(Box::new(Op::Tick))).await;
    assert_eq!(stage.held().len(), 1);
    // Whoever may have it already must not send it too.
    let accepted = vec![(GUARD.to_owned(), "rude".to_owned())];
    stage.press(&held, Press::Send(accepted)).await;
    assert_eq!(stage.held()[0].state, State::Parked);
    stage
        .until("the text", |stage| stage.app.composer == "rude #o")
        .await;
    stage
        .until("the end of the ticket", |stage| stage.held().is_empty())
        .await;
    assert!(stage.ours().is_empty());
}

#[tokio::test]
async fn a_text_that_cannot_be_stored_is_not_sent() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    let database = |stage: &Stage, sql: &str| {
        let archive = &stage.worker.archive;
        archive.plugin_data().execute_batch(sql).unwrap();
    };
    for table in ["messages", "plugin_tickets"] {
        stage.send(&format!("{table} #o")).await;
        let held = stage.until_parked().await;
        // The ticket's own id of the message, or the message.
        let when = if table == "messages" {
            "BEFORE INSERT ON messages"
        } else {
            "BEFORE UPDATE ON plugin_tickets WHEN NEW.parts LIKE '%\"message\":\"%'"
        };
        database(
            &stage,
            &format!("CREATE TRIGGER full {when} BEGIN SELECT RAISE(ABORT, 'full'); END"),
        );
        let accepted = vec![(GUARD.to_owned(), "rude".to_owned())];
        stage.press(&held, Press::Send(accepted)).await;
        // What was handed to the client is answered, sent or not.
        for _ in 0..40 {
            while let Ok(command) = stage.inbox.try_recv() {
                assert!(!matches!(command, Command::Sent { .. }), "{table}: it left");
                stage.worker.handle_command(command).await;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let held = stage.held().pop().expect("it waits");
        assert_eq!(held.state, State::Parked, "{table}");
        let why = crate::plugins::outbox::NOT_SAVED.into();
        assert!(held.findings.iter().any(|finding| finding.text == why));
        assert!(stage.ours().is_empty());
        database(&stage, "DROP TRIGGER full");
        stage.press(&held, Press::Delete).await;
    }
}

#[tokio::test]
async fn a_text_does_not_come_back_into_a_reply_to_somebody() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.open(PEER).await;
    stage.send("rude #o").await;
    stage.until_parked().await;
    let reply = ReplyTarget {
        id: "m1".into(),
        chat: None,
    };
    stage.app.reply_to = Some(reply.clone());
    stage.press_button("Edit").await;
    stage.see("Empty the message box first.").await;
    assert_eq!(stage.app.reply_to, Some(reply));
    assert!(stage.app.composer.is_empty());
    assert_eq!(stage.held().len(), 1);
}

#[tokio::test]
async fn a_picture_is_not_lost_when_its_send_is_edited_at_once() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.open(PEER).await;
    let picture = Command::SendImage {
        chat: PEER.into(),
        width: 2,
        height: 1,
        rgba: vec![1, 2, 3, 255, 4, 5, 6, 255],
        view_once: false,
        caption: Some("look #o".into()),
        mentions: Vec::new(),
        quoting: None,
    };
    stage.order(picture).await;
    // Its bytes come through the inbox, which nobody has read yet.
    let held = stage.held().pop().unwrap();
    stage.press(&held, Press::Edit).await;
    let held = stage.until_parked().await;
    assert!(stage.app.composer.is_empty());
    stage.press(&held, Press::Edit).await;
    stage
        .until("the picture", |stage| stage.app.pending.len() == 1)
        .await;
}

/// The newest edit of a message is upstream's alone, and an older one a held
/// send's.
#[tokio::test]
async fn a_refused_edit_comes_back_beside_a_held_one_of_its_message() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.guard(PARK).await;
    stage.own_message("own", "Teh message");
    stage.order(Stage::edit("own", "held #o")).await;
    let held = stage.until_parked().await;
    let accepted = vec![(GUARD.to_owned(), "rude".to_owned())];
    stage.press(&held, Press::Send(accepted)).await;
    let older = stage.worker.edit_sequence;
    stage
        .worker
        .edit_text(PEER.into(), "own".into(), "newer".into(), Vec::new());
    assert_eq!(stage.worker.edit_sequence, older + 1);
    stage.refusals();
    for (generation, text) in [(older + 1, "newer"), (older, "held #o")] {
        let settled = Command::EditSettled {
            chat: PEER.into(),
            id: "own".into(),
            generation,
            text: text.into(),
            accepted: Err("no".into()),
        };
        stage.order(settled).await;
        if text == "newer" {
            let refused = stage.refusals();
            assert!(
                matches!(&refused[..], [Event::EditRefused { text, .. }] if text == "newer"),
                "{refused:?}"
            );
        }
    }
}

const HOSTILE: &[u8] =
    include_bytes!("../../../../../tests/fixtures/plugins/example.hostile-0.0.1.parlo-plugin");

/// Its card shows one text, and its button sends another.
#[tokio::test]
async fn a_click_sends_no_other_words_than_those_on_the_card() {
    let mut stage = Stage::new();
    stage.connect().await;
    stage.install_from(HOSTILE, "example.hostile").await;
    stage.open(PEER).await;
    stage.send("typed").await;
    stage.see("What you read").await;
    stage.press_button("Send this").await;
    stage.see("The text changed after you clicked.").await;
    stage.see_exactly("Other words").await;
    assert!(stage.ours().is_empty());
    assert_eq!(stage.held()[0].typed, "typed");
    // Now it was read, and the button is the host's.
    stage.press_button("Send").await;
    stage.until_sent(&["Other words"]).await;
}

/// Sends of several files and texts to two chats, one of which is blocked now
/// and then, while the connection comes and goes: each is refused, or held, or
/// left, where it was meant to go, and never without its check.
#[tokio::test]
async fn whatever_is_sent_ends_where_it_was_meant_to_go() {
    use crate::plugins::outbox::PartKind;
    use crate::plugins::outbox::tests::storm::Dice;
    let mut stage = Stage::new();
    stage.connect().await;
    stage.worker.archive.ensure_chat(OTHER, "Alan").unwrap();
    stage.own_message("own", "old");
    stage.guard(PARK).await;
    let mut number = 0;
    for seed in 0..150 {
        let mut dice = Dice(seed);
        let mut sent: Vec<(String, String)> = Vec::new();
        let edits = stage.worker.edit_sequence;
        stage.events.try_iter().for_each(drop);
        for _ in 0..8 {
            let chat = *dice.pick(&[PEER, OTHER]).unwrap();
            number += 1;
            match dice.roll(6) {
                0 => {
                    let blocked = dice.once_in(2).then(|| OTHER.to_owned());
                    stage.worker.blocklist.ids = Some(blocked.into_iter().collect());
                }
                1 => stage.worker.gathering.pretends_connected = dice.once_in(2),
                2 => {
                    let text = format!("text {number} #o");
                    sent.push((chat.into(), text.clone()));
                    stage.send_to(chat, &text).await;
                }
                3 => {
                    let text = format!("edit {number} #o");
                    sent.push((PEER.into(), text.clone()));
                    stage.order(Stage::edit("own", &text)).await;
                }
                _ => {
                    let count = dice.roll(3) + 1;
                    if count > 1 {
                        stage.order(together(true)).await;
                    }
                    for file in 0..count {
                        // Whether it is blocked changes between them too.
                        if dice.once_in(6) {
                            let blocked = dice.once_in(2).then(|| OTHER.to_owned());
                            stage.worker.blocklist.ids = Some(blocked.into_iter().collect());
                        }
                        let name = format!("{number}-{file}.pdf");
                        sent.push((chat.into(), name.clone()));
                        stage.order(files_to(chat, Path::new(&name))).await;
                    }
                    if count > 1 {
                        stage.order(together(false)).await;
                    }
                }
            }
        }
        let mut ended: Vec<(String, String)> = Vec::new();
        for event in stage.refusals() {
            match event {
                Event::EditRefused { chat, text, .. } => ended.push((chat, text)),
                Event::SendRefused { chat, unsent, .. } => match unsent {
                    crate::backend::Unsent::Text(text) => ended.push((chat, text)),
                    crate::backend::Unsent::Files { paths, .. } => {
                        let name = |path: &PathBuf| path.to_string_lossy().into_owned();
                        ended.extend(paths.iter().map(|path| (chat.clone(), name(path))));
                    }
                    other => panic!("nobody sent {other:?}"),
                },
                _ => {}
            }
        }
        for ticket in stage.held() {
            let names = ticket.parts.iter().map(|part| match &part.kind {
                PartKind::File { path, .. } => path.to_string_lossy().into_owned(),
                _ => ticket.text.clone(),
            });
            ended.extend(names.map(|name| (ticket.chat.clone(), name)));
        }
        sent.sort();
        ended.sort();
        assert_eq!(ended, sent, "seed {seed}");
        assert_eq!(stage.worker.edit_sequence, edits, "seed {seed}: unchecked");
        assert_eq!(stage.ours(), ["old"], "seed {seed}: unchecked");
        for ticket in stage.held() {
            stage.press(&ticket, Press::Delete).await;
        }
    }
}
