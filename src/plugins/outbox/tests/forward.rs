//! Five messages of one account to three chats of another, with one click, and
//! Parlo killed after every commit and every effect: section 7 of
//! `docs/specs/phase-5-6.md`.

use std::collections::BTreeMap;

use super::*;
use crate::plugins::types::{Content, Part, PartState, TicketState};

const CAUSE: &str = "d_9";
const CHATS: [&str; 3] = [
    "15550000011@s.whatsapp.net",
    "15550000012@s.whatsapp.net",
    "friends@g.us",
];

/// The messages as the user sees them: id, content and file.
fn messages() -> Vec<(&'static str, Content, Option<&'static str>)> {
    let content = |json| serde_json::from_value(json).unwrap();
    vec![
        ("M1", content(json!({"kind": "text", "text": "Hi"})), None),
        (
            "M2",
            content(json!({"kind": "image", "caption": "The menu"})),
            Some("menu"),
        ),
        (
            "M3",
            content(json!({"kind": "text", "text": "See you"})),
            None,
        ),
        (
            "M4",
            content(json!({"kind": "document", "name": "a.pdf", "caption": ""})),
            Some("pdf"),
        ),
        (
            "M5",
            content(json!({"kind": "location", "latitude": -23.5, "longitude": -46.6})),
            None,
        ),
    ]
}

/// What the plugin makes of them.
pub(crate) fn copies() -> Vec<Part> {
    let menu = PartContent::Image {
        blob: "menu".into(),
        mime: None,
        caption: Some("The menu".into()),
    };
    let document = PartContent::Document {
        blob: "pdf".into(),
        name: "a.pdf".into(),
        mime: None,
        caption: None,
    };
    let place = PartContent::Location {
        latitude: -23.5,
        longitude: -46.6,
        name: None,
        address: None,
    };
    let contents = [says("Hi"), menu, says("See you"), document, place];
    (1..)
        .zip(contents)
        .map(|(number, what)| Part {
            what,
            of: Some(source(&format!("M{number}"))),
        })
        .collect()
}

pub(crate) fn confirmation(cause: &str, to: &[&str]) -> Confirmation {
    let as_seen =
        |file: Option<&str>, content: &Content| seen(content, file.map(str::as_bytes)).unwrap();
    Confirmation {
        plugin: FORWARD.into(),
        cause: cause.into(),
        from: ChatRef {
            account: "1".into(),
            chat: "source@g.us".into(),
        },
        messages: messages()
            .iter()
            .map(|(id, content, file)| ((*id).to_owned(), as_seen(*file, content)))
            .collect(),
        to: to.iter().map(|chat| (*chat).to_owned()).collect(),
    }
}

/// `outbox.send` of all copies to one of the chats.
pub(crate) fn copying(cause: &str, to: &str, token: &str) -> SendRequest {
    SendRequest {
        cause: Some(cause.into()),
        parts: copies(),
        ..sending(to, token, Vec::new())
    }
}

fn token(at: usize) -> String {
    format!("{CAUSE}/{at}")
}

struct Story {
    world: World,
    /// The plugin's record of the forward, which a kill does not take.
    job: bool,
    /// What each chat got.
    arrived: BTreeMap<String, Vec<u32>>,
    /// Messages on their way through WhatsApp.
    flying: Vec<(String, String)>,
}

impl Story {
    fn new() -> Self {
        let mut world = World::new(Vec::new());
        world.out.blobs = [("menu", 9), ("pdf", 9)]
            .map(|(id, size)| (id.to_owned(), size))
            .into();
        world.out.causes.insert(CAUSE.into(), Cause::Unanswered);
        Self {
            world,
            job: false,
            arrived: BTreeMap::new(),
            flying: Vec::new(),
        }
    }

    /// The plugin takes the confirmation: its record first, then its answer.
    fn accept(&mut self) {
        // It cannot send before that.
        let early = self
            .world
            .send_made(FORWARD, copying(CAUSE, CHATS[0], &token(0)));
        assert_eq!(early.unwrap_err().code, code::NEEDS_GESTURE);
        self.job = fuse::effect();
        let _ = confirm(
            &self.world.db,
            &confirmation(CAUSE, &CHATS),
            self.world.now.at,
        );
    }

    /// The plugin goes over its job, as on `app.started`.
    fn plugin_sends(&mut self) {
        if !self.job {
            return;
        }
        for (at, chat) in CHATS.iter().enumerate() {
            let sent = self
                .world
                .send_made(FORWARD, copying(CAUSE, chat, &token(at)));
            match sent {
                Ok(_) => {}
                Err(_) if fuse::burnt() => return,
                Err(error) => {
                    // Nothing was accepted, so nothing goes.
                    assert_eq!(error.code, code::CANCELLED);
                    assert_eq!(at, 0);
                    self.job = false;
                    return;
                }
            }
        }
    }

    /// Upstream or WhatsApp does the next thing; false when there is none.
    fn step(&mut self) -> bool {
        if let Some(release) = self.world.out.releases.pop() {
            let part = release.parts[0].0;
            assert_eq!(release.parts.len(), 1);
            let id = format!("{}/{part}", release.ticket);
            if self.world.store(&release, part) && fuse::effect() {
                self.arrived
                    .entry(release.chat.clone())
                    .or_default()
                    .push(part);
                self.flying.push((release.chat.clone(), id));
            }
            self.world.end(&release.ticket, part, End::Done);
            return true;
        }
        let Some((chat, message)) = self.flying.pop() else {
            return false;
        };
        self.world.settle(&chat, &message, Outcome::Sent);
        true
    }
}

fn story(kill_after: u32) -> bool {
    let mut story = Story::new();
    fuse::light(kill_after);
    story.accept();
    story.plugin_sends();
    let mut killed = false;
    for _ in 0..200 {
        if fuse::burnt() {
            killed = true;
            story.flying.clear();
            story.world.restart();
            // The dialog went with it.
            story.world.out.causes.clear();
            story.world.resume();
            // Told nothing yet, the plugin asks for the same again.
            story.plugin_sends();
        }
        if !story.step() {
            story.check(killed, kill_after);
            return killed;
        }
    }
    panic!("killed after step {kill_after}, it never ended");
}

impl Story {
    fn check(&mut self, killed: bool, kill_after: u32) {
        if !self.job {
            assert!(killed && self.arrived.is_empty());
            return;
        }
        let mut doubts = 0;
        for (at, chat) in CHATS.iter().enumerate() {
            let ticket = self.world.status(FORWARD, &token(at)).unwrap();
            assert_eq!(ticket.state, TicketState::Ended);
            let arrived = self.arrived.get(*chat).cloned().unwrap_or_default();
            assert!(
                arrived.is_sorted_by(|a, b| a < b),
                "killed after step {kill_after}, {chat} got {arrived:?}"
            );
            for (part, status) in (0..).zip(&ticket.parts) {
                match status.state {
                    PartState::Sent => assert!(arrived.contains(&part)),
                    PartState::Unknown => doubts += 1,
                    other => panic!("killed after step {kill_after}: {other:?}"),
                }
            }
        }
        assert!(killed || doubts == 0);
        // Each chat had one part between its row and WhatsApp's answer.
        assert!(doubts <= CHATS.len());
        assert!(self.world.outbox.tickets().is_empty());
    }
}

#[test]
fn five_messages_to_three_chats_survive_a_kill_after_every_step() {
    let mut steps = 1;
    while story(steps) {
        steps += 1;
    }
    assert!(steps > 60, "only {steps} steps to die after");
}

/// The third ticket was not made before the kill, and a message was edited
/// meanwhile: that chat gets none of them.
#[test]
fn what_changed_since_the_click_does_not_go() {
    let mut story = Story::new();
    story.accept();
    for (at, chat) in CHATS[..2].iter().enumerate() {
        let copy = copying(CAUSE, chat, &token(at));
        story.world.send_made(FORWARD, copy).unwrap();
    }
    story.world.restart();
    story.world.resume();
    let mut edited = copying(CAUSE, CHATS[2], &token(2));
    edited.parts[2].what = says("See you never");
    let refused = story.world.send_made(FORWARD, edited).unwrap_err();
    assert_eq!(refused.code, code::CHANGED);
    while story.step() {}
    assert_eq!(story.arrived.len(), 2);
    assert!(story.arrived.values().all(|parts| parts.len() == 5));
}
