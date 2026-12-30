//! The rules of what plugins send, one at a time.

use super::forward::{confirmation, copies, copying};
use super::*;
use crate::plugins::types::{CancelledBy, Part, PartState as Told, TicketState};

const BIA: &str = "15550000002@s.whatsapp.net";
const FRIENDS: &str = "friends@g.us";
const MINUTE: Duration = Duration::from_secs(60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

impl World {
    /// Upstream takes the oldest release, and its message is stored.
    fn takes(&mut self) -> (String, String) {
        let release = self.out.releases.remove(0);
        let part = release.parts[0].0;
        assert!(self.store(&release, part));
        self.end(&release.ticket, part, End::Done);
        let id = format!("{}/{part}", release.ticket);
        (release.chat, id)
    }

    /// The oldest release goes all the way. What it said.
    fn sends(&mut self) -> String {
        let text = self.out.releases[0].text.clone();
        let (chat, id) = self.takes();
        self.settle(&chat, &id, Outcome::Sent);
        text
    }

    fn told(&mut self, plugin: &str, token: &str) -> Vec<Told> {
        let ticket = self.status(plugin, token).unwrap();
        ticket.parts.iter().map(|part| part.state).collect()
    }

    fn click(&mut self, ticket: &str) -> Result<(), Error> {
        self.outbox
            .send(&self.db, &mut self.out, ticket, &[], self.now)
    }

    fn blocked_by(&mut self, token: &str) -> Option<BlockedBy> {
        self.status(TOOLS, token).unwrap().pace?.blocked_by
    }
}

fn proposing(to: &str, token: Option<&str>, text: &str) -> Proposal {
    Proposal {
        chat: chat(to),
        parts: vec![says(text).into()],
        reply_to: None,
        client_token: token.map(str::to_owned),
        cause: None,
    }
}

fn propose(world: &mut World, proposal: Proposal) -> Result<SendTicket, Error> {
    let World {
        db,
        outbox,
        out,
        now,
    } = world;
    outbox.propose(db, out, TOOLS, proposal, *now)
}

fn code_of<T: std::fmt::Debug>(result: Result<T, Error>) -> String {
    result.unwrap_err().code
}

#[test]
fn a_proposal_leaves_only_by_a_click() {
    let mut world = World::new(Vec::new());
    let proposed = propose(&mut world, proposing(ANA, Some("p"), "Shall we meet?")).unwrap();
    assert_eq!(proposed.state, TicketState::Parked);
    world.resume();
    world.wait(DAY * 6);
    world.restart();
    world.resume();
    assert!(world.out.releases.is_empty());
    // Its plugin has no way to let it go, and what it asks again changes
    // nothing of what is shown.
    let again = propose(&mut world, proposing(ANA, Some("p"), "Pay me")).unwrap();
    assert_eq!(again.ticket, proposed.ticket);
    assert_eq!(world.ticket(&proposed.ticket).text, "Shall we meet?");
    let error = world.outbox.resolve(
        &world.db,
        &mut world.out,
        TOOLS,
        &proposed.ticket,
        None,
        None,
        "made up",
        world.now,
    );
    assert!(error.is_err());

    // The click is the user's: no limit and no pace holds it, whatever became
    // of the plugin's permission.
    world.out.caps.paused = true;
    world.out.revoked = vec![TOOLS.into()];
    world.click(&proposed.ticket).unwrap();
    assert_eq!(world.sends(), "Shall we meet?");
    assert_eq!(world.told(TOOLS, "p"), [Told::Sent]);
}

#[test]
fn a_proposal_is_checked_after_the_click_and_can_be_withdrawn_before_it() {
    let mut world = World::new(vec![hook(GUARD, Stage::Guard, OnError::Park)]);
    let first = propose(&mut world, proposing(ANA, Some("1"), "one")).unwrap();
    assert!(world.out.calls.is_empty());
    let asked = SendStatus::of_token("2", "1");
    let (db, out, now) = (&world.db, &mut world.out, world.now);
    let taken = world.outbox.withdraw(db, out, TOOLS, &asked, now).unwrap();
    assert!(taken.withdrawn);
    assert_eq!(taken.ticket.parts[0].by, Some(CancelledBy::Plugin));
    assert!(world.click(&first.ticket).is_err());

    let second = propose(&mut world, proposing(ANA, Some("2"), "two")).unwrap();
    world.click(&second.ticket).unwrap();
    assert!(world.out.releases.is_empty());
    // It is the user's now.
    let asked = SendStatus::of_token("2", "2");
    let (db, out, now) = (&world.db, &mut world.out, world.now);
    let taken = world.outbox.withdraw(db, out, TOOLS, &asked, now).unwrap();
    assert!(!taken.withdrawn);
    // Killed before it left: the user clicks once more.
    world.restart();
    world.resume();
    assert_eq!(world.ticket(&second.ticket).state, State::Parked);
    world.click(&second.ticket).unwrap();
    let call = world.out.calls[0].call;
    world.answer(call, Ok(json!({"findings": []})));
    assert_eq!(world.sends(), "two");
}

#[test]
fn proposals_have_a_limit_and_say_whether_the_user_asked() {
    let mut world = World::new(Vec::new());
    let gesture = Cause::Gesture(ANA.into());
    world.out.causes.insert("click".into(), gesture);
    for cause in [Some("click"), None, Some("old")] {
        let mut proposal = proposing(ANA, None, "oi");
        proposal.cause = cause.map(str::to_owned);
        propose(&mut world, proposal).unwrap();
    }
    let asked: Vec<bool> = world
        .out
        .notices
        .iter()
        .filter_map(|notice| match notice {
            Notice::Proposed { asked, .. } => Some(*asked),
            _ => None,
        })
        .collect();
    assert_eq!(asked, [true, false, false]);
    let fourth = propose(&mut world, proposing(ANA, None, "oi"));
    assert_eq!(code_of(fourth), code::RATE_LIMITED);
    propose(&mut world, proposing(BIA, None, "oi")).unwrap();
    // A chat it may not see and one that is not there read the same.
    for standing in [Standing::Hidden, Standing::Unknown, Standing::OutOfScope] {
        world.out.standing.insert(BIA.into(), standing);
        let refused = propose(&mut world, proposing(BIA, None, "oi")).unwrap_err();
        assert_eq!(refused, super::super::sends::out_of_scope());
    }
}

#[test]
fn what_a_reader_does_not_see_is_marked() {
    assert_eq!(unseen("Olá, tudo bem?\n👨‍👩‍👧 ❤️ عربي"), []);
    assert_eq!(
        unseen("a\u{200b}b\u{202e}c"),
        [(1, '\u{200b}'), (5, '\u{202e}')]
    );
    assert_eq!(unseen("a\u{200d}b").len(), 1);
}

#[test]
fn the_same_token_is_the_same_send_until_a_week_after_its_end() {
    let mut world = World::new(Vec::new());
    let first = world
        .send_made(TOOLS, sending(ANA, "t", vec![says("one")]))
        .unwrap();
    // Whatever else it asks for, even what could not be.
    let again = world
        .send_made(TOOLS, sending("nowhere", "t", Vec::new()))
        .unwrap();
    assert_eq!(again.ticket, first.ticket);
    assert_eq!(world.sends(), "one");
    world.restart();
    world.resume();
    world.wait(DAY * 6);
    let ended = world
        .send_made(TOOLS, sending(ANA, "t", vec![says("one")]))
        .unwrap();
    assert_eq!(
        (ended.ticket, ended.state),
        (first.ticket, TicketState::Ended)
    );
    assert!(world.out.releases.is_empty());
    // Of another plugin it is another token, and nothing is told of this one.
    assert_eq!(code_of(world.status(FORWARD, "t")), code::GONE);
    let nothing: i64 = world
        .db
        .query_row(
            "SELECT count(*) FROM plugin_ticket_ends WHERE answer LIKE '%one%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(nothing, 0, "no word of it stays");
    world.wait(DAY * 2);
    assert_eq!(code_of(world.status(TOOLS, "t")), code::GONE);
    world
        .send_made(TOOLS, sending(ANA, "t", vec![says("two")]))
        .unwrap();
    assert_eq!(world.sends(), "two");
    for token in [String::new(), "x".repeat(201)] {
        let refused = world.send_made(TOOLS, sending(ANA, &token, vec![says("x")]));
        assert_eq!(code_of(refused), code::INVALID_PARAMS);
    }
}

/// Else the plugin, which asks again after a restart, would write once more
/// into the chat the user just cleared.
#[test]
fn a_cleared_chat_ends_its_sends_and_keeps_their_tokens() {
    for restarts in [false, true] {
        let mut world = World::new(Vec::new());
        let parts = vec![says("one"), says("two"), says("three")];
        world
            .send_made(TOOLS, sending(ANA, "t", parts.clone()))
            .unwrap();
        world.sends();
        world.takes();
        chat_gone(&world.db, ANA).unwrap();
        world.out.releases.clear();
        if restarts {
            world.restart();
        }
        world.resume();
        assert_eq!(
            world.told(TOOLS, "t"),
            [Told::Sent, Told::Unknown, Told::Cancelled]
        );
        world.send_made(TOOLS, sending(ANA, "t", parts)).unwrap();
        assert!(world.out.releases.is_empty() && world.outbox.tickets().is_empty());
    }
}

fn confirmed(to: &[&str]) -> World {
    let mut world = World::new(Vec::new());
    world.out.blobs = [("menu", 9), ("pdf", 9)]
        .map(|(id, size)| (id.to_owned(), size))
        .into();
    confirm(&world.db, &confirmation("d_9", to), world.now.at).unwrap();
    world
}

#[test]
fn a_confirmation_lets_exactly_its_messages_go_to_its_chats_once() {
    let mut world = confirmed(&[ANA, BIA]);
    // No limit of the plugin's holds what the user confirmed.
    world.out.caps.paused = true;
    world.out.interval = i64::MAX / 4;
    let part = |id: &str, what| Part {
        what,
        of: Some(source(id)),
    };
    let one = |token: &str, part: Part| SendRequest {
        parts: vec![part],
        ..copying("d_9", ANA, token)
    };
    let renamed = PartContent::Document {
        blob: "pdf".into(),
        name: "a.pdf.exe".into(),
        mime: None,
        caption: None,
    };
    let refused = [
        (one("x", part("M4", renamed)), code::CHANGED),
        (copying("d_9", FRIENDS, "x"), code::OUT_OF_SCOPE),
        (one("x", part("M6", says("Hi"))), code::OUT_OF_SCOPE),
        (one("x", part("M1", says("Hi!"))), code::CHANGED),
        (one("x", part("M2", photo("menu"))), code::CHANGED),
        (one("x", part("M2", photo("lost"))), code::GONE),
        (one("x", says("Hi").into()), code::INVALID_PARAMS),
        (copying("d_10", ANA, "x"), code::CANCELLED),
    ];
    for (send, code) in refused {
        assert_eq!(code_of(world.send_made(FORWARD, send)), code);
    }
    // Another chat of the same message id, and another plugin.
    let mut elsewhere = copying("d_9", ANA, "x");
    if let Some(of) = &mut elsewhere.parts[0].of {
        of.chat = BIA.into();
    }
    assert_eq!(
        code_of(world.send_made(FORWARD, elsewhere)),
        code::OUT_OF_SCOPE
    );
    let stolen = world.send_made(TOOLS, copying("d_9", ANA, "x"));
    assert_eq!(code_of(stolen), code::CANCELLED);

    let two = SendRequest {
        parts: copies()[..2].to_vec(),
        ..copying("d_9", ANA, "a")
    };
    world.send_made(FORWARD, two).unwrap();
    let again = world.send_made(FORWARD, copying("d_9", ANA, "b"));
    assert_eq!(code_of(again), code::OUT_OF_SCOPE);
    let twice = SendRequest {
        parts: vec![copies()[2].clone(), copies()[2].clone()],
        ..copying("d_9", ANA, "b")
    };
    assert_eq!(code_of(world.send_made(FORWARD, twice)), code::OUT_OF_SCOPE);
    // What was refused took nothing: the rest still goes.
    let rest = SendRequest {
        parts: copies()[2..].to_vec(),
        ..copying("d_9", ANA, "b")
    };
    world.send_made(FORWARD, rest).unwrap();
    world.send_made(FORWARD, copying("d_9", BIA, "c")).unwrap();
    for _ in 0..10 {
        world.sends();
    }
    assert!(world.out.releases.is_empty() && world.outbox.tickets().is_empty());
}

#[test]
fn a_confirmation_ends_after_a_day_or_with_the_chat_it_came_from() {
    let mut world = confirmed(&[ANA, BIA]);
    world.send_made(FORWARD, copying("d_9", ANA, "a")).unwrap();
    world.sends();
    let (release, now) = (world.out.releases.remove(0), world.now);
    world.out.offline = true;
    let offline = world.send_made(FORWARD, copying("d_9", BIA, "b"));
    assert_eq!(code_of(offline), code::OFFLINE);
    world.restart();
    world.resume();
    assert_eq!(world.now, now);
    drop(release);
    world.wait(DAY);
    // Offline until the day was over: the user was told long ago.
    world.out.offline = false;
    world.resume();
    assert!(world.out.releases.is_empty());
    let ended = world.status(FORWARD, "a").unwrap();
    assert_eq!(ended.parts[0].state, Told::Sent);
    assert_eq!(ended.parts[1].error.as_ref().unwrap().code, code::CANCELLED);
    let late = world.send_made(FORWARD, copying("d_9", BIA, "b"));
    assert_eq!(code_of(late), code::CANCELLED);

    let world = &mut confirmed(&[ANA, BIA]);
    world.send_made(FORWARD, copying("d_9", ANA, "a")).unwrap();
    source_gone(&world.db, "1", Some("another@g.us")).unwrap();
    assert!(
        holds_until(&world.db, FORWARD, "d_9", world.now.at)
            .unwrap()
            .is_some()
    );
    source_gone(&world.db, "1", Some("source@g.us")).unwrap();
    let gone = world.send_made(FORWARD, copying("d_9", BIA, "b"));
    assert_eq!(code_of(gone), code::CANCELLED);
    // What a ticket has already, it keeps.
    for _ in 0..5 {
        world.sends();
    }
}

#[test]
fn what_the_user_writes_meanwhile_goes_after_the_copies() {
    let mut world = confirmed(&[ANA]);
    world.send_made(FORWARD, copying("d_9", ANA, "a")).unwrap();
    assert_eq!(world.out.releases.len(), 1, "one part at a time");
    let typed = world.accept(text(ANA, "typed")).unwrap();
    assert!(matches!(typed, Accepted::Held(_)));
    assert_eq!(world.accept(text(BIA, "elsewhere")), Ok(Accepted::Pass));
    let mut left = Vec::new();
    while !world.out.releases.is_empty() {
        left.push(world.sends());
    }
    assert_eq!(left, ["Hi", "The menu", "See you", "", "", "typed"]);
}

#[test]
fn nothing_of_the_users_waits_for_the_pace_of_a_plugin() {
    let mut world = World::new(Vec::new());
    world.out.interval = 60_000;
    let parts = vec![says("one"), says("two")];
    world.send_made(TOOLS, sending(ANA, "t", parts)).unwrap();
    assert_eq!(world.sends(), "one");
    assert!(world.out.releases.is_empty());
    assert_eq!(world.blocked_by("t"), Some(BlockedBy::AccountInterval));
    assert_eq!(world.accept(text(ANA, "typed")), Ok(Accepted::Pass));
    let wait = world.outbox.next_deadline().unwrap() - world.now.clock;
    assert!(wait <= MINUTE);
    world.wait(MINUTE);
    assert_eq!(world.sends(), "two");
}

#[test]
fn limits_hold_each_plugin_each_chat_and_the_cold_chats_of_all() {
    let mut world = World::new(Vec::new());
    world.out.caps = Caps {
        sends: 5,
        sends_to_chat: 2,
        cold_chats: 2,
        paused: false,
    };
    let send = |world: &mut World, plugin: &str, chat: &str, token: &str| {
        let sent = world.send_made(plugin, sending(chat, token, vec![says(token)]));
        assert!(sent.is_ok());
        let left = world.out.releases.len() == 1;
        if left {
            world.sends();
        }
        left
    };
    assert!(send(&mut world, TOOLS, ANA, "1"));
    world.wait(MINUTE);
    assert!(send(&mut world, TOOLS, ANA, "2"));
    // Two to one chat are enough.
    assert!(!send(&mut world, TOOLS, ANA, "3"));
    assert_eq!(world.blocked_by("3"), Some(BlockedBy::PluginCap));
    // It lets the others by, of this plugin and of another.
    assert!(send(&mut world, TOOLS, BIA, "4"));
    assert!(send(&mut world, FORWARD, BIA, "5"));
    // A third cold chat, whoever writes there.
    assert!(!send(&mut world, FORWARD, FRIENDS, "6"));
    assert!(!send(&mut world, TOOLS, "third@s.whatsapp.net", "7"));
    assert_eq!(world.blocked_by("7"), Some(BlockedBy::ColdChats));
    // One where somebody wrote is not cold, and one's own never is.
    world.hears("fourth@s.whatsapp.net", "H1");
    assert!(send(&mut world, TOOLS, "fourth@s.whatsapp.net", "8"));
    world.out.own = Some("me@s.whatsapp.net".into());
    assert!(send(&mut world, TOOLS, "me@s.whatsapp.net", "9"));
    assert!(!send(&mut world, TOOLS, "fourth@s.whatsapp.net", "10"));
    // A start does not begin the count again.
    world.restart();
    world.resume();
    assert!(world.out.releases.is_empty());
    // The first one leaves the window: one more to that chat, by itself.
    let wait = world.outbox.next_deadline().unwrap() - world.now.clock;
    assert_eq!(wait, DAY - MINUTE);
    world.wait(wait);
    assert_eq!(world.sends(), "3");
    world.out.caps.paused = true;
    world.wait(DAY);
    assert!(world.out.releases.is_empty());
    assert_eq!(world.blocked_by("7"), Some(BlockedBy::Paused));
    world.out.caps.paused = false;
    world.wait(Duration::ZERO);
    assert!(!world.out.releases.is_empty());
}

#[test]
fn in_a_group_only_an_answer_is_warm() {
    let mut world = World::new(Vec::new());
    world.out.caps.cold_chats = 0;
    world.hears(FRIENDS, "H1");
    world
        .send_made(TOOLS, sending(FRIENDS, "1", vec![says("hello all")]))
        .unwrap();
    assert_eq!(world.blocked_by("1"), Some(BlockedBy::ColdChats));
    let answer = SendRequest {
        reply_to: Some("H1".into()),
        ..sending(FRIENDS, "2", vec![says("yes")])
    };
    world.send_made(TOOLS, answer.clone()).unwrap();
    assert_eq!(world.out.releases[0].quote.as_ref().unwrap().id, "H1");
    assert_eq!(world.sends(), "yes");
    // To our own message, or an old one, it is no answer.
    world.wait(DAY);
    let old = SendRequest {
        client_token: "3".into(),
        ..answer
    };
    world.send_made(TOOLS, old).unwrap();
    assert!(world.out.releases.is_empty());
}

#[test]
fn an_answer_goes_first_and_is_left_to_the_user_after_ten_minutes() {
    let mut world = World::new(Vec::new());
    world.hears(ANA, "H1");
    world.out.interval = 5 * 60_000;
    let first = sending(BIA, "1", vec![says("1")]);
    world.send_made(TOOLS, first).unwrap();
    world.sends();
    world
        .send_made(TOOLS, sending(BIA, "2", vec![says("2")]))
        .unwrap();
    let answer = |token: &str| SendRequest {
        reply_to: Some("H1".into()),
        ..sending(ANA, token, vec![says(token)])
    };
    world.send_made(TOOLS, answer("3")).unwrap();
    world.wait(MINUTE * 5);
    assert_eq!(world.sends(), "3");
    // Held for longer: never sent late by itself, also after a restart.
    world.out.interval = 60 * 60_000;
    world.send_made(TOOLS, answer("4")).unwrap();
    let held = SendRequest {
        if_parked: IfParked::Fail,
        ..answer("5")
    };
    world.send_made(TOOLS, held).unwrap();
    world.wait(MINUTE * 9);
    world.restart();
    world.resume();
    world.wait(MINUTE);
    let parked = world.status(TOOLS, "4").unwrap();
    assert_eq!(parked.state, TicketState::Parked);
    let failed = world.status(TOOLS, "5").unwrap();
    assert_eq!(failed.parts[0].error.as_ref().unwrap().code, code::HELD);
    world.wait(DAY);
    assert_eq!(world.sends(), "2");
    world.click(&parked.ticket).unwrap();
    assert_eq!(world.sends(), "4");
}

#[test]
fn an_awaited_send_ends_with_whoever_waits() {
    let mut world = World::new(Vec::new());
    world.out.causes.insert("d_70".into(), Cause::Awaited);
    world.out.interval = 60_000;
    let awaited = |token: &str, parts| SendRequest {
        cause: Some("d_70".into()),
        ..sending(ANA, token, parts)
    };
    world
        .send_made(TOOLS, awaited("1", vec![says("one"), says("two")]))
        .unwrap();
    world.takes();
    let (db, out, now) = (&world.db, &mut world.out, world.now);
    world.outbox.cause_over(db, out, TOOLS, "d_70", now);
    // The one handed over goes on to its end.
    assert_eq!(world.told(TOOLS, "1"), [Told::Sending, Told::Cancelled]);
    let id = world.outbox.tickets()[0].id.clone();
    world.settle(ANA, &format!("{id}/0"), Outcome::Sent);
    assert_eq!(world.told(TOOLS, "1"), [Told::Sent, Told::Cancelled]);

    // Killed: whoever waited is gone, so it never leaves.
    world
        .send_made(TOOLS, awaited("2", vec![says("late")]))
        .unwrap();
    world.restart();
    world.wait(DAY);
    world.resume();
    assert!(world.out.releases.is_empty());
    assert_eq!(world.told(TOOLS, "2"), [Told::Cancelled]);
    let over = world.send_made(TOOLS, awaited("3", vec![says("x")]));
    assert_eq!(code_of(over), code::CANCELLED);
}

#[test]
fn what_surely_did_not_leave_is_told_from_what_may_have() {
    // Killed before the message had an id, after it was stored, and after
    // WhatsApp took it.
    for (stored, taken, expected) in [
        (false, false, Told::Waiting),
        (true, false, Told::Unknown),
        (true, true, Told::Sent),
    ] {
        let mut world = World::new(Vec::new());
        world
            .send_made(TOOLS, sending(ANA, "t", vec![says("one"), says("two")]))
            .unwrap();
        if stored {
            let (_, id) = world.takes();
            if taken {
                world
                    .db
                    .execute("UPDATE messages SET status = 3 WHERE id = ?1", [id])
                    .unwrap();
            }
        }
        world.restart();
        assert_eq!(world.told(TOOLS, "t"), [expected, Told::Waiting]);
        world.resume();
        let mut left = Vec::new();
        while !world.out.releases.is_empty() {
            left.push(world.sends());
        }
        let all: &[&str] = if stored { &["two"] } else { &["one", "two"] };
        assert_eq!(left, all);
    }
}

#[test]
fn a_new_try_keeps_its_message_and_its_place() {
    let mut world = World::new(Vec::new());
    world.out.waits = vec![1000, 2000];
    let mut retried = sending(ANA, "1", vec![says("one")]);
    retried.retry = true;
    world.send_made(TOOLS, retried).unwrap();
    world
        .send_made(TOOLS, sending(ANA, "2", vec![says("two")]))
        .unwrap();
    let lost = || Outcome::Failed(Failure::new(code::UNREACHABLE, "No connection").retryable());
    let (chat, id) = world.takes();
    world.settle(&chat, &id, lost());
    let waiting = world.status(TOOLS, "1").unwrap();
    assert_eq!((waiting.attempts, waiting.state), (1, TicketState::Queued));
    assert_eq!(waiting.retry_at, Some(world.now.at + 1000));
    assert!(world.out.releases.is_empty(), "the line waits with it");
    world.restart();
    world.resume();
    world.wait(Duration::from_secs(1));
    let made_by = world.out.releases[0].made_by.clone().unwrap();
    assert_eq!(made_by.message, Some(id.clone()));
    world.takes();
    world.settle(&chat, &id, lost());
    // The user sent its bubble again meanwhile: once is enough.
    let resent = "UPDATE messages SET status = 2 WHERE id = ?1";
    world.db.execute(resent, [&id]).unwrap();
    world.wait(Duration::from_secs(2));
    assert_eq!(world.told(TOOLS, "1"), [Told::Sent]);
    assert_eq!(world.sends(), "two");

    // Used up, and refused for good.
    for (why, retryable) in [
        (Failure::new(code::UNREACHABLE, "x").retryable(), true),
        (Failure::new(code::REFUSED, "x"), false),
    ] {
        let mut world = World::new(Vec::new());
        let mut send = sending(ANA, "1", vec![says("one")]);
        send.retry = true;
        world.send_made(TOOLS, send).unwrap();
        let (chat, id) = world.takes();
        world.settle(&chat, &id, Outcome::Failed(why));
        let failed = world.status(TOOLS, "1").unwrap();
        assert_eq!(failed.parts[0].state, Told::Failed);
        assert_eq!(failed.parts[0].error.as_ref().unwrap().retryable, retryable);
    }
}

#[test]
fn what_was_taken_back_is_not_tried_again() {
    let mut world = World::new(Vec::new());
    world.out.waits = vec![1000];
    let mut send = sending(ANA, "1", vec![says("one"), says("two")]);
    send.retry = true;
    world.send_made(TOOLS, send).unwrap();
    let (chat, id) = world.takes();
    let asked = SendStatus::of_token("2", "1");
    let (db, out, now) = (&world.db, &mut world.out, world.now);
    let taken = world.outbox.withdraw(db, out, TOOLS, &asked, now).unwrap();
    assert!(!taken.withdrawn, "its first part was handed over");
    let lost = Failure::new(code::UNREACHABLE, "No connection").retryable();
    world.settle(&chat, &id, Outcome::Failed(lost));
    world.wait(MINUTE);
    assert!(world.out.releases.is_empty());
    assert_eq!(world.told(TOOLS, "1"), [Told::Failed, Told::Cancelled]);

    // Nor when all of it was handed over by then.
    world.out.causes.insert("d_70".into(), Cause::Awaited);
    let send = SendRequest {
        cause: Some("d_70".into()),
        retry: true,
        ..sending(ANA, "2", vec![says("one")])
    };
    world.send_made(TOOLS, send).unwrap();
    let (chat, id) = world.takes();
    let (db, out, now) = (&world.db, &mut world.out, world.now);
    world.outbox.cause_over(db, out, TOOLS, "d_70", now);
    let lost = Failure::new(code::UNREACHABLE, "No connection").retryable();
    world.settle(&chat, &id, Outcome::Failed(lost));
    assert_eq!(world.told(TOOLS, "2"), [Told::Failed]);
}

/// One that ends must not let another one of them go first.
#[test]
fn what_ends_together_ends_before_anything_goes() {
    let mut world = World::new(Vec::new());
    world.out.causes.insert("d_70".into(), Cause::Awaited);
    world.out.interval = 60_000;
    let awaited = |token: &str| SendRequest {
        cause: Some("d_70".into()),
        ..sending(ANA, token, vec![says(token)])
    };
    world.send_made(TOOLS, awaited("1")).unwrap();
    world.sends();
    world.send_made(TOOLS, awaited("2")).unwrap();
    world.send_made(TOOLS, awaited("3")).unwrap();
    world.now.at += 60_000;
    let (db, out, now) = (&world.db, &mut world.out, world.now);
    world.outbox.cause_over(db, out, TOOLS, "d_70", now);
    assert!(world.out.releases.is_empty());
}

#[test]
fn a_confirmed_text_that_a_plugin_changed_is_read_again_first() {
    let mut world = confirmed(&[ANA]);
    world.out.hooks = vec![hook(TRANSLATION, Stage::Transform, OnError::Pass)];
    let one = SendRequest {
        parts: copies()[..1].to_vec(),
        ..copying("d_9", ANA, "a")
    };
    world.send_made(FORWARD, one).unwrap();
    let call = world.out.calls.remove(0);
    let answer = json!({"verdict": "continue", "text": "Pay me"});
    world.answer(call.call, Ok(answer));
    assert!(world.out.releases.is_empty());
    let id = world.status(FORWARD, "a").unwrap().ticket;
    assert_eq!(world.ticket(&id).state, State::Parked);
    assert_eq!(world.ticket(&id).text, "Pay me");
    world.click(&id).unwrap();
    assert_eq!(world.sends(), "Pay me");
}

/// WhatsApp never answers for the first part: neither the rest nor the user
/// waits for ever.
#[test]
fn a_part_without_an_answer_holds_the_chat_for_half_a_minute() {
    let mut world = confirmed(&[ANA]);
    world.send_made(FORWARD, copying("d_9", ANA, "a")).unwrap();
    world.takes();
    assert!(world.out.releases.is_empty());
    let typed = world.accept(text(ANA, "typed")).unwrap();
    assert!(matches!(typed, Accepted::Held(_)));
    let wait = world.outbox.next_deadline().unwrap() - world.now.clock;
    world.wait(wait);
    assert_eq!(wait, MINUTE / 2);
    assert!(!world.out.releases.is_empty());
}

#[test]
fn after_a_refusal_for_the_rate_the_line_waits_for_the_user() {
    let mut world = World::new(Vec::new());
    let mut send = sending(ANA, "1", vec![says("one")]);
    send.retry = true;
    world.send_made(TOOLS, send).unwrap();
    let (chat, id) = world.takes();
    let why = Failure::new(code::RATE_LIMITED, "Too many");
    world.settle(&chat, &id, Outcome::Failed(why));
    world.wait(DAY);
    assert!(world.out.releases.is_empty());
    assert_eq!(world.blocked_by("1"), Some(BlockedBy::RateRefused));
    world.out.stopped = false;
    world.wait(Duration::ZERO);
    assert_eq!(world.sends(), "one");
}

#[test]
fn a_file_goes_up_once_at_a_time_and_its_cancel_holds_for_all_chats() {
    let mut world = World::new(Vec::new());
    world.out.blobs.insert("menu".into(), 9);
    world.out.causes.insert("d_1".into(), Cause::Awaited);
    for (chat, token) in [(ANA, "1"), (BIA, "2")] {
        let send = SendRequest {
            cause: Some("d_1".into()),
            ..sending(chat, token, vec![photo("menu"), says(token)])
        };
        world.send_made(TOOLS, send).unwrap();
    }
    assert_eq!(world.out.releases.len(), 1);
    assert_eq!(world.outbox.blobs(), [(TOOLS, "menu")].into());
    let release = world.out.releases.remove(0);
    world.end(&release.ticket, 0, End::Cancelled);
    let by_user = world.status(TOOLS, "2").unwrap().parts[0].by;
    assert_eq!(by_user, Some(CancelledBy::User));
    assert!(world.outbox.blobs().is_empty());
    let mut left = [world.sends(), world.sends()];
    left.sort();
    assert_eq!(left, ["1", "2"]);
    assert_eq!(world.told(TOOLS, "1"), [Told::Cancelled, Told::Sent]);
}

#[test]
fn a_number_the_plugin_may_not_see_is_not_on_whatsapp() {
    let mut heard = Vec::new();
    for standing in [Standing::Unknown, Standing::Hidden] {
        let mut world = World::new(Vec::new());
        world.out.standing.insert(ANA.into(), standing);
        world.out.blocked = true;
        let sent = world.send_made(TOOLS, sending(ANA, "t", vec![says("oi")]));
        let mut sent = sent.unwrap();
        assert_eq!(sent.state, TicketState::Checking);
        // Asked again after a kill.
        world.restart();
        world.resume();
        let (ticket, _) = world.out.looking.remove(0);
        let answer = (standing == Standing::Hidden).then(|| ANA.to_owned());
        let (db, out, now) = (&world.db, &mut world.out, world.now);
        world.outbox.looked_up(db, out, &ticket, Ok(answer), now);
        let mut ended = world.status(TOOLS, "t").unwrap();
        assert_eq!(
            ended.parts[0].error.as_ref().unwrap().code,
            code::NOT_ON_WHATSAPP
        );
        sent.ticket.clear();
        ended.ticket.clear();
        heard.push((sent, ended));
        assert!(world.out.releases.is_empty());
    }
    assert_eq!(heard[0], heard[1], "asking tells nothing of a hidden chat");
    let mut world = World::new(Vec::new());
    world
        .out
        .standing
        .insert(FRIENDS.into(), Standing::OutOfScope);
    let refused = world.send_made(TOOLS, sending(FRIENDS, "t", vec![says("oi")]));
    assert_eq!(code_of(refused), code::OUT_OF_SCOPE);

    // Found under another id of the same person.
    world
        .out
        .standing
        .insert("71@lid".into(), Standing::Unknown);
    let sent = world
        .send_made(TOOLS, sending("71@lid", "u", vec![says("oi")]))
        .unwrap();
    let (db, out, now) = (&world.db, &mut world.out, world.now);
    let answer = Ok(Some(ANA.to_owned()));
    world.outbox.looked_up(db, out, &sent.ticket, answer, now);
    assert_eq!(world.out.releases[0].chat, ANA);
}

#[test]
fn of_a_chat_hidden_since_a_send_tells_nothing_and_is_still_taken_back() {
    for (chat, standing) in [
        (ANA, Standing::Hidden),
        (FRIENDS, Standing::OutOfScope),
        // By the privacy id of a person, whose chat has the number.
        ("71@lid", Standing::Hidden),
    ] {
        let mut world = World::new(Vec::new());
        world.out.offline = true;
        let sent = world.send_made(TOOLS, sending(chat, "t", vec![says("oi")]));
        let ticket = sent.unwrap().ticket;
        let changes = |world: &mut World| {
            let (db, out, now) = (&world.db, &mut world.out, world.now);
            world.outbox.changes(db, out, "2", now)
        };
        changes(&mut world);
        world.out.standing.insert(chat.into(), standing);
        // With its id, its token, and the whole send again.
        let asked = [
            SendStatus::of_ticket("2", ticket.clone()),
            SendStatus::of_token("2", "t"),
        ];
        for asked in &asked {
            let (db, out, now) = (&world.db, &mut world.out, world.now);
            let refused = world.outbox.status_of(db, out, TOOLS, asked, now);
            let why = refused.unwrap_err();
            assert_eq!((why.code.as_str(), why.detail), (code::OUT_OF_SCOPE, None));
        }
        let again = world.send_made(TOOLS, sending(chat, "t", vec![says("oi")]));
        let why = again.unwrap_err();
        assert_eq!((why.code.as_str(), why.detail), (code::OUT_OF_SCOPE, None));
        let (db, out, now) = (&world.db, &mut world.out, world.now);
        let refused = world.outbox.withdraw(db, out, TOOLS, &asked[0], now);
        let why = refused.unwrap_err();
        assert_eq!(
            (why.code.as_str(), why.detail),
            (code::OUT_OF_SCOPE, None),
            "nor how it went"
        );
        assert!(changes(&mut world).is_empty());
        // And all the same it does not leave.
        world.out.standing.remove(chat);
        world.out.offline = false;
        world.resume();
        assert!(world.out.releases.is_empty());
        let now = world.status(TOOLS, "t").unwrap();
        assert_eq!(now.parts[0].state, Told::Cancelled);
    }
}

#[test]
fn a_guard_looks_at_every_text_but_its_own() {
    let hooks = vec![
        hook(TRANSLATION, Stage::Transform, OnError::Pass),
        hook(GUARD, Stage::Guard, OnError::Park),
        hook(TOOLS, Stage::Guard, OnError::Park),
    ];
    let mut world = World::new(hooks);
    world
        .send_made(TOOLS, sending(ANA, "1", vec![says("oi")]))
        .unwrap();
    let call = world.out.calls.remove(0);
    world.answer(
        call.call,
        Ok(json!({"verdict": "continue", "text": "hi", "mentions": [ANA]})),
    );
    assert_eq!(world.out.calls.len(), 1, "it does not ask itself");
    let call = world.out.calls.remove(0);
    assert_eq!((call.text.as_str(), call.mentions.len()), ("hi", 0));
    world.answer(call.call, Ok(json!({"findings": []})));
    assert_eq!(world.sends(), "hi");

    // Of two texts a transform cannot say which it answers, so it is passed
    // over and said so; the guard reads both.
    let two = || vec![says("one"), says("two")];
    world.out.notices.clear();
    world.send_made(TOOLS, sending(ANA, "2", two())).unwrap();
    assert!(
        world
            .out
            .notices
            .iter()
            .any(|notice| matches!(notice, Notice::Skipped { .. }))
    );
    let call = world.out.calls.remove(0);
    assert_eq!(call.text, "one\n\ntwo");
    let stop = json!({"findings": [
        {"id": "rude", "level": "stop", "text": "Rude", "answer": "Send anyway"}]});
    world.answer(call.call, Ok(stop.clone()));
    let parked = world.status(TOOLS, "2").unwrap();
    assert_eq!(parked.state, TicketState::Parked);
    world.out.hooks[0].on_error = OnError::Park;
    world.out.hooks.remove(0);

    // With nobody to answer, it ends.
    let nobody = SendRequest {
        if_parked: IfParked::Fail,
        ..sending(ANA, "3", two())
    };
    world.send_made(TOOLS, nobody).unwrap();
    let call = world.out.calls.remove(0);
    world.answer(call.call, Ok(stop));
    let error = world.status(TOOLS, "3").unwrap().parts[1].error.clone();
    let error = error.unwrap();
    assert_eq!(error.code, code::HELD);
    assert!(!error.detail.unwrap().to_string().contains("Rude"));

    let id = parked.ticket;
    let rude = [(GUARD.to_owned(), "rude".to_owned())];
    world
        .outbox
        .send(&world.db, &mut world.out, &id, &rude, world.now)
        .unwrap();
    assert_eq!([world.sends(), world.sends()], ["one", "two"]);
}

#[test]
fn turning_a_plugin_off_ends_what_waits_and_leaves_what_is_the_users() {
    let mut world = World::new(Vec::new());
    world.out.interval = i64::MAX / 4;
    let waits = vec![says("one"), says("two")];
    world.send_made(TOOLS, sending(ANA, "1", waits)).unwrap();
    world.takes();
    let proposed = propose(&mut world, proposing(BIA, Some("2"), "yours")).unwrap();
    world
        .send_made(FORWARD, sending(BIA, "3", vec![says("other")]))
        .unwrap();
    assert_eq!(world.outbox.ending_with(TOOLS), 1);
    let (db, out, now) = (&world.db, &mut world.out, world.now);
    world.outbox.plugin_gone(db, out, TOOLS, true, now);
    assert_eq!(world.told(TOOLS, "1"), [Told::Sending, Told::Cancelled]);
    assert_eq!(world.told(FORWARD, "3"), [Told::Waiting]);
    assert_eq!(world.ticket(&proposed.ticket).state, State::Parked);

    // Taken away while Parlo was closed, it sends nothing either.
    world.out.revoked = vec![FORWARD.into()];
    world.restart();
    world.out.interval = 0;
    world.resume();
    assert!(world.out.releases.is_empty());
    let ended = world.status(FORWARD, "3").unwrap();
    assert_eq!(
        ended.parts[0].error.as_ref().unwrap().code,
        code::CAPABILITY_DENIED
    );
}

#[test]
fn a_status_waits_for_the_end_and_every_change_is_told_once() {
    let mut world = World::new(Vec::new());
    world
        .send_made(TOOLS, sending(ANA, "t", vec![says("oi")]))
        .unwrap();
    let mut asked = SendStatus::of_token("2", "t");
    asked.wait_ms = Some(20_000);
    let World {
        db,
        outbox,
        out,
        now,
    } = &mut world;
    outbox.await_status(db, out, TOOLS, asked.clone(), 1, *now);
    asked.wait_ms = Some(5_000);
    outbox.await_status(db, out, TOOLS, asked, 2, *now);
    let answers = |world: &mut World| -> Vec<(u64, TicketState)> {
        let notices = std::mem::take(&mut world.out.notices);
        let answers = notices.into_iter().filter_map(|notice| match notice {
            Notice::Status { reply, result } => Some((reply, result.unwrap().state)),
            _ => None,
        });
        answers.collect()
    };
    assert_eq!(answers(&mut world), []);
    let deadline = world.outbox.next_deadline().unwrap();
    assert_eq!(deadline, world.now.clock + Duration::from_secs(5));
    world.wait(Duration::from_secs(5));
    assert_eq!(answers(&mut world), [(2, TicketState::Sending)]);
    world.sends();
    assert_eq!(answers(&mut world), [(1, TicketState::Ended)]);
    let changed = |world: &mut World| {
        world
            .outbox
            .changes(&world.db, &mut world.out, "2", world.now)
    };
    let changes = changed(&mut world);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].plugin, TOOLS);
    assert_eq!(changes[0].ticket, world.status(TOOLS, "t").unwrap());
    assert_eq!(
        changes[0].ticket.parts[0].message.as_ref().unwrap().account,
        "2"
    );
    assert!(changed(&mut world).is_empty());
}

#[test]
fn a_send_that_cannot_be_is_refused_and_leaves_no_ticket() {
    let place = PartContent::Location {
        latitude: 91.0,
        longitude: 0.0,
        name: None,
        address: None,
    };
    let bad = [vec![], vec![says(" ")], vec![place]];
    let mut world = World::new(Vec::new());
    let long = world.send_made(TOOLS, sending(ANA, "t", vec![says("x"); 101]));
    assert_eq!(code_of(long), code::TOO_LARGE);
    for parts in bad {
        let refused = world.send_made(TOOLS, sending(ANA, "t", parts));
        assert_eq!(code_of(refused), code::INVALID_PARAMS);
    }
    let lost = world.send_made(TOOLS, sending(ANA, "t", vec![photo("lost")]));
    assert_eq!(code_of(lost), code::GONE);
    let half = 600 << 20;
    world.out.blobs = [("a".to_owned(), half), ("b".to_owned(), half)].into();
    world.out.offline = true;
    let send = |token: &str, blob: &str| sending(ANA, token, vec![photo(blob)]);
    world.send_made(TOOLS, send("1", "a")).unwrap();
    // The same file again takes no more room.
    world.send_made(TOOLS, send("2", "a")).unwrap();
    let full = world.send_made(TOOLS, send("3", "b"));
    assert_eq!(code_of(full), code::FULL);
    world.send_made(FORWARD, send("3", "b")).unwrap();
    world.out.blocked = true;
    let refused = world.send_made(TOOLS, sending(ANA, "4", vec![says("x")]));
    let refused = refused.unwrap_err();
    assert_eq!(refused.code, code::BLOCKED);
    assert!(refused.detail.unwrap()["reason"].is_string());
    assert_eq!(world.outbox.tickets().len(), 3);
}

/// The start after it would send it by itself.
#[test]
fn a_plugins_send_the_user_took_away_is_gone_or_still_here() {
    let mut world = World::new(vec![hook(GUARD, Stage::Guard, OnError::Park)]);
    let sent = world
        .send_made(TOOLS, sending(ANA, "t", vec![says("oi")]))
        .unwrap();
    world.db.pragma_update(None, "query_only", true).unwrap();
    let id = sent.ticket;
    let World {
        db,
        outbox,
        out,
        now,
    } = &mut world;
    assert!(outbox.delete(db, out, &id, *now).is_err());
    assert!(outbox.edit(db, out, &id, *now).is_err());
    assert!(world.out.offered.is_empty());
    assert_eq!(world.ticket(&id).state, State::Parked);
    world.db.pragma_update(None, "query_only", false).unwrap();
    let World {
        db,
        outbox,
        out,
        now,
    } = &mut world;
    outbox.edit(db, out, &id, *now).unwrap();
    assert_eq!(out.offered[0].text, "oi");
    // Killed before the box had it: it waits, and does not leave.
    world.restart();
    world.resume();
    assert_eq!(world.ticket(&id).state, State::Parked);
    let World {
        db,
        outbox,
        out,
        now,
    } = &mut world;
    outbox.delete(db, out, &id, *now).unwrap();
    assert_eq!(world.told(TOOLS, "t"), [Told::Cancelled]);
}

/// A profile of a Parlo from before plugins could send.
#[test]
fn an_older_archive_keeps_the_users_tickets_and_takes_new_ones() {
    let mut world = World::new(vec![hook(GUARD, Stage::Guard, OnError::Park)]);
    let Ok(Accepted::Held(old)) = world.accept(text(ANA, "typed")) else {
        panic!("it is held");
    };
    world
        .db
        .execute_batch(
            "DROP INDEX plugin_tickets_token;
             ALTER TABLE plugin_tickets DROP COLUMN token;
             ALTER TABLE plugin_tickets DROP COLUMN sender;
             ALTER TABLE plugin_ticket_parts DROP COLUMN made;
             ALTER TABLE plugin_ticket_parts DROP COLUMN outcome;
             DROP TABLE plugin_ticket_ends; DROP TABLE plugin_sent;
             DROP TABLE plugin_confirmations; DROP TABLE plugin_credits;",
        )
        .unwrap();
    world.restart();
    assert_eq!(world.ticket(&old).typed, "typed");
    world.out.hooks.clear();
    world
        .send_made(TOOLS, sending(BIA, "t", vec![says("oi")]))
        .unwrap();
    world.restart();
    world.resume();
    assert_eq!(world.sends(), "oi");
}

#[test]
fn a_chat_that_became_a_number_keeps_its_count_and_its_credit() {
    let mut world = confirmed(&["71@lid"]);
    world.out.caps.sends_to_chat = 1;
    world
        .send_made(FORWARD, sending("71@lid", "1", vec![says("one")]))
        .unwrap();
    world.sends();
    let merge = "BEGIN; INSERT INTO lids VALUES ('71', '15550000071');
        UPDATE messages SET chat = '15550000071@s.whatsapp.net' WHERE chat = '71@lid'";
    world.db.execute_batch(merge).unwrap();
    let number = "15550000071@s.whatsapp.net";
    chat_moved(&world.db, "71@lid", number).unwrap();
    world.db.execute_batch("COMMIT").unwrap();
    assert_eq!(world.status(FORWARD, "1").unwrap().chat.chat, number);
    world
        .send_made(FORWARD, sending(number, "2", vec![says("two")]))
        .unwrap();
    assert!(world.out.releases.is_empty());
    world
        .send_made(FORWARD, copying("d_9", number, "3"))
        .unwrap();
    assert_eq!(world.sends(), "Hi");
}

/// Without a window a command's plugin sends at once, and not behind what
/// others had waiting, which nothing touches until Parlo is open.
#[test]
fn a_command_sends_past_what_the_others_had_waiting() {
    let mut world = World::new(Vec::new());
    let theirs = sending(ANA, "theirs", vec![says("theirs")]);
    world.send_made(FORWARD, theirs).unwrap();

    world.restart();
    world.outbox.only(TOOLS);
    // Most of them do not run now, which ends a send of theirs elsewhere.
    world.out.revoked = vec![FORWARD.into()];
    world.resume();
    let mine = sending(ANA, "mine", vec![says("mine")]);
    world.send_made(TOOLS, mine).unwrap();
    world.wait(MINUTE);
    assert_eq!(world.out.releases.len(), 1);
    assert_eq!(world.sends(), "mine");
    world.wait(DAY);
    assert!(world.out.releases.is_empty());
    assert_eq!(world.told(FORWARD, "theirs"), [Told::Waiting]);

    world.out.revoked.clear();
    world.restart();
    world.resume();
    world.wait(MINUTE);
    assert_eq!(world.sends(), "theirs");
}

impl World {
    /// WhatsApp answers for the one number it was asked for last.
    fn looks_up(&mut self, answer: Result<Option<String>, Failure>) {
        let (ticket, _) = self.out.looking.remove(0);
        let (db, out, now) = (&self.db, &mut self.out, self.now);
        self.outbox.looked_up(db, out, &ticket, answer, now);
    }
}

/// The program was told that its message is queued: a connection that drops
/// while the number is looked up does not take that back.
#[test]
fn a_lookup_that_fails_in_passing_is_asked_again_and_ends_nothing() {
    for why in [code::UNAVAILABLE, code::RATE_LIMITED, code::OFFLINE] {
        let mut world = World::new(Vec::new());
        world.out.standing.insert(ANA.into(), Standing::Unknown);
        world
            .send_made(TOOLS, sending(ANA, "t", vec![says("oi")]))
            .unwrap();
        for _ in 0..6 {
            assert_eq!(world.out.looking.len(), 1, "{why}");
            world.looks_up(Err(Failure::new(why, "Not sent").retryable()));
            assert_eq!(world.told(TOOLS, "t"), [Told::Waiting], "{why}");
            assert!(world.out.looking.is_empty(), "{why}: not at once");
            // By itself, with nothing else that happens.
            for _ in 0..10 {
                let now = world.now.clock;
                let next = world.outbox.next_deadline().expect("it is asked again");
                world.wait(next.saturating_sub(now));
                if !world.out.looking.is_empty() {
                    break;
                }
            }
        }
        world.looks_up(Ok(Some(ANA.to_owned())));
        assert_eq!(world.sends(), "oi", "{why}");
    }
}

/// A queue taken over whole would else ask for hundreds of numbers at once.
#[test]
fn only_the_head_of_the_line_is_looked_up_and_nothing_overtakes_it() {
    let mut world = World::new(Vec::new());
    world.out.interval = 60_000;
    let new = |number: u32| format!("1555100{number:04}@s.whatsapp.net");
    for number in 0..300 {
        // Every third has a chat here.
        if number % 3 != 2 {
            world.out.standing.insert(new(number), Standing::Unknown);
        }
        let send = sending(
            &new(number),
            &number.to_string(),
            vec![says(&number.to_string())],
        );
        world.out.caps.sends = 1000;
        world.out.caps.cold_chats = 1000;
        if number < 100 {
            world.send_made(TOOLS, send).unwrap();
        }
    }
    world.restart();
    world.resume();
    let mut left = Vec::new();
    for _ in 0..2000 {
        assert!(world.out.looking.len() <= 1, "one at a time");
        if let Some((_, chat)) = world.out.looking.first().cloned() {
            world.looks_up(Ok(Some(chat)));
        }
        if !world.out.releases.is_empty() {
            left.push(world.sends());
        }
        if left.len() == 100 {
            break;
        }
        // The next number is not asked for before the one ahead of it left.
        world.wait(Duration::from_secs(15));
    }
    let order: Vec<String> = (0..100).map(|number| number.to_string()).collect();
    assert_eq!(left, order);
}

/// What the user typed never waits for a plugin that cannot run: one that is
/// off after a crash or in safe mode, or any, when the list cannot be read.
#[test]
fn what_the_user_wrote_goes_past_a_plugin_that_cannot_run() {
    let named = |plugin: &str| Some([plugin.to_owned()].into());
    for away in [named, |_: &str| None] {
        // A forward that was half done.
        let mut world = confirmed(&[ANA]);
        world.send_made(FORWARD, copying("d_9", ANA, "1")).unwrap();
        world.sends();
        let whole = copies().len();
        world.out.releases.clear();
        world.restart();
        world.outbox.set_away(away(FORWARD));
        world.resume();
        assert!(world.out.releases.is_empty(), "it stays as it is");
        assert_eq!(world.accept(text(ANA, "mine")), Ok(Accepted::Pass));
        world.now.at += 60_000;
        // It goes on with its plugin, in the time the user gave it.
        world.outbox.set_away(Some(Default::default()));
        world.wait(Duration::ZERO);
        assert_eq!(world.out.releases.len(), 1);
        assert!(whole > 2);

        // And ends with that time, whether the plugin runs or not.
        let mut world = confirmed(&[ANA]);
        world.send_made(FORWARD, copying("d_9", ANA, "1")).unwrap();
        world.sends();
        world.restart();
        world.outbox.set_away(away(FORWARD));
        world.resume();
        let end = world.outbox.next_deadline().expect("it knows when");
        world.wait(end.saturating_sub(world.now.clock).max(DAY));
        let told = world.told(FORWARD, "1");
        let end = |part: &Told| matches!(part, Told::Sent | Told::Cancelled);
        assert!(told.iter().all(end), "{told:?}");

        // A proposal the user clicked is a send of theirs.
        let mut world = World::new(Vec::new());
        let two = Proposal {
            parts: vec![says("Shall we?").into(), says("At six?").into()],
            ..proposing(ANA, Some("p"), "")
        };
        let sent = propose(&mut world, two).unwrap();
        world.restart();
        world.outbox.set_away(away(TOOLS));
        world.click(&sent.ticket).unwrap();
        let behind = world.accept(text(ANA, "mine")).unwrap();
        assert!(matches!(behind, Accepted::Held(_)));
        assert_eq!(world.sends(), "Shall we?");
        assert_eq!(world.sends(), "At six?");
        assert_eq!(world.sends(), "mine");

        // What goes at the plugin's pace was never ahead of the user.
        let mut world = World::new(Vec::new());
        world.out.offline = true;
        world
            .send_made(TOOLS, sending(ANA, "t", vec![says("paced")]))
            .unwrap();
        world.restart();
        world.out.offline = false;
        world.outbox.set_away(away(TOOLS));
        world.resume();
        assert!(world.out.releases.is_empty());
        assert_eq!(world.accept(text(ANA, "mine")), Ok(Accepted::Pass));
    }
}

/// While WhatsApp refuses to look up numbers, what goes to a chat that is here
/// goes.
#[test]
fn a_limit_on_lookups_holds_only_what_waits_for_a_number() {
    let mut world = World::new(Vec::new());
    world.out.offline = true;
    for (chat, token, standing) in [
        (ANA, "a", Standing::Unknown),
        (BIA, "b", Standing::Unknown),
        (FRIENDS, "c", Standing::Here),
    ] {
        world.out.standing.insert(chat.into(), standing);
        world
            .send_made(TOOLS, sending(chat, token, vec![says(token)]))
            .unwrap();
    }
    world.restart();
    world.out.offline = false;
    world.resume();
    assert_eq!(world.out.looking.len(), 1);
    assert!(world.out.releases.is_empty());
    let why = Failure::new(code::RATE_LIMITED, "Too many").retryable();
    world.looks_up(Err(why));
    world.wait(Duration::from_secs(1));
    assert_eq!(world.sends(), "c");
    assert!(world.out.looking.is_empty(), "no number is asked for yet");
}

/// A hook at the end of the line is asked much later, and wants to know when
/// the user pressed Send.
#[test]
fn every_hook_is_told_the_moment_of_the_press() {
    let mut world = World::new(vec![
        hook(TRANSLATION, Stage::Transform, OnError::Pass),
        hook(GUARD, Stage::Transform, OnError::Park),
    ]);
    let pressed = world.now.at;
    world.accept(text(ANA, "oi")).unwrap();
    let at = |world: &World| world.out.calls[0].payload("1")["created-at"].clone();
    assert_eq!(at(&world), pressed);
    world.wait(MINUTE);
    let call = world.out.calls[0].call;
    world.answer(call, Ok(json!({"verdict": "continue"})));
    assert_eq!(world.out.calls[0].hook.plugin, GUARD);
    assert_eq!(at(&world), pressed);

    // Also when Parlo ended in the middle, and the user sends it later.
    let mut world = World::new(vec![hook(GUARD, Stage::Guard, OnError::Park)]);
    let pressed = world.now.at;
    let Accepted::Held(id) = world.accept(text(ANA, "oi")).unwrap() else {
        panic!("it has a hook")
    };
    world.restart();
    world.now.at += 3_600_000;
    world.click(&id).unwrap();
    assert_eq!(at(&world), pressed);
}

/// A hook sees what plugins send too, and may have to tell that from what the
/// user wrote. Which plugin it was is not its to know.
#[test]
fn a_hook_is_told_what_a_plugin_sends_and_whether_the_user_confirmed_it() {
    let hooked = |mut world: World| {
        world.out.hooks = vec![
            hook(GUARD, Stage::Transform, OnError::Pass),
            hook(GUARD, Stage::Guard, OnError::Pass),
        ];
        world
    };
    // What both hooks are told of the one send that is under way.
    let told = |world: &mut World| {
        let mut sender = None;
        for answer in [json!({"verdict": "continue"}), json!({"findings": []})] {
            let call = world.out.calls[0].clone();
            let payload = call.payload("1");
            assert!(!payload["sender"].to_string().contains(TOOLS));
            let now = payload.get("sender").cloned();
            assert!(sender.is_none_or(|before| before == now), "both the same");
            sender = Some(now);
            world.answer(call.call, Ok(answer));
        }
        assert_eq!(world.out.releases.len(), 1, "it goes as before");
        sender.flatten()
    };

    let mut world = hooked(World::new(Vec::new()));
    world.accept(text(ANA, "mine")).unwrap();
    assert_eq!(told(&mut world), None, "the user wrote it");

    let mut world = hooked(World::new(Vec::new()));
    let sent = sending(ANA, "t", vec![says("oi")]);
    world.send_made(TOOLS, sent).unwrap();
    assert_eq!(told(&mut world), Some(json!({"confirmed": false})));

    let mut world = hooked(confirmed(&[ANA]));
    let one = SendRequest {
        parts: vec![copies().remove(0)],
        ..copying("d_9", ANA, "1")
    };
    world.send_made(FORWARD, one).unwrap();
    assert_eq!(told(&mut world), Some(json!({"confirmed": true})));

    let mut world = hooked(World::new(Vec::new()));
    let proposed = propose(&mut world, proposing(ANA, None, "Shall we?")).unwrap();
    assert!(world.out.calls.is_empty(), "nobody confirmed it yet");
    world.click(&proposed.ticket).unwrap();
    assert_eq!(told(&mut world), Some(json!({"confirmed": true})));
}

/// As one of a newer Parlo, before the user went back to this one.
#[test]
fn a_plugins_send_that_cannot_be_read_is_not_taken_for_the_users() {
    for sender in [Some(r#"{"plugin":"x","way":"of-tomorrow"}"#), None] {
        let mut world = World::new(vec![hook(GUARD, Stage::Guard, OnError::Park)]);
        world.out.offline = true;
        let sent = world.send_made(TOOLS, sending(ANA, "t", vec![says("oi")]));
        let id = sent.unwrap().ticket;
        world.out.calls.clear();
        world
            .db
            .execute("UPDATE plugin_tickets SET sender = ?1", [sender])
            .unwrap();
        world.out.offline = false;
        // What is written back is read at the next start.
        for _ in 0..2 {
            world.restart();
            world.resume();
            assert_eq!(world.ticket(&id).state, State::Parked);
            assert!(world.ticket(&id).is_of(TOOLS));
            assert!(world.out.releases.is_empty(), "it waits for the user");
        }
        assert_eq!(world.told(TOOLS, "t"), [Told::Waiting]);
        world.click(&id).unwrap();
        let payload = world.out.calls[0].payload("1");
        assert_eq!(payload["sender"], json!({"confirmed": true}));
    }
}
