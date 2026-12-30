//! Everything that can happen, in any order, from a seed. With what plugins
//! send too, it is [`made`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::*;

mod made;

const LID: &str = "71@lid";
const NUMBER: &str = "15550000071@s.whatsapp.net";
const LATER: &str = "parlo.later";
const PASSING: &str = "parlo.passing";
const STEPS: u32 = 100;

pub(crate) struct Dice(pub u64);

impl Dice {
    pub(crate) fn roll(&mut self, sides: usize) -> usize {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((mixed ^ (mixed >> 31)) % sides as u64) as usize
    }

    pub(crate) fn once_in(&mut self, times: usize) -> bool {
        self.roll(times) == 0
    }

    pub(crate) fn pick<'a, T>(&mut self, from: &'a [T]) -> Option<&'a T> {
        (!from.is_empty()).then(|| &from[self.roll(from.len())])
    }
}

/// A part on its way through upstream's code.
struct Sending {
    release: Release,
    part: u32,
}

/// What the user sent, by the ticket it became.
struct Sent {
    text: String,
    /// The parts not seen to leave or to come back to the user.
    open: BTreeSet<u32>,
    /// How often each part may leave: once more for each time the user sent
    /// it again knowing that it may have left.
    may_leave: u32,
    left: BTreeMap<u32, u32>,
}

struct Storm {
    seed: u64,
    world: World,
    dice: Dice,
    chats: [&'static str; 2],
    merged: bool,
    counter: u32,
    sent: BTreeMap<String, Sent>,
    /// Tickets the user pressed Send on, and nothing stopped since.
    pressed: BTreeSet<String>,
    /// Guards that let a ticket through, or whose findings the user accepted.
    cleared: BTreeSet<(String, String)>,
    sending: Vec<Sending>,
    /// Pasted pictures not encoded yet: ticket and part.
    encoding: Vec<(String, u32)>,
    /// Texts the window took back. They must not leave as well.
    boxed: BTreeSet<String>,
    old_calls: Vec<HookCall>,
    all: Vec<Hook>,
    /// What plugins send, when they do.
    made: Option<made::Orders>,
}

pub(crate) fn storms<P: Plugins>(seeds: u64, plugins: &mut dyn FnMut() -> P) {
    let mut left = 0;
    for seed in 0..seeds {
        let mut storm = Storm::new(seed);
        let mut plugins = plugins();
        for _ in 0..STEPS {
            storm.step(&mut plugins);
            storm.settle();
        }
        storm.calm(&mut plugins);
        left += storm
            .sent
            .values()
            .flat_map(|sent| sent.left.values())
            .sum::<u32>();
    }
    assert!(u64::from(left) > seeds, "texts do get through: {left} did");
}

impl Storm {
    fn new(seed: u64) -> Self {
        let mut dice = Dice(seed);
        let mut guard = hook(GUARD, Stage::Guard, OnError::Park);
        guard.answerable = dice.once_in(2);
        let mut all = vec![
            hook(TRANSLATION, Stage::Transform, OnError::Park),
            guard,
            hook(PASSING, Stage::Guard, OnError::Pass),
        ];
        if dice.once_in(3) {
            all.insert(1, hook(LATER, Stage::Transform, OnError::Pass));
        }
        if dice.once_in(4) {
            all.retain(|hook| hook.stage == Stage::Guard);
        }
        Self {
            seed,
            world: World::new(all.clone()),
            dice,
            chats: [ANA, LID],
            merged: false,
            counter: 0,
            sent: BTreeMap::new(),
            pressed: BTreeSet::new(),
            cleared: BTreeSet::new(),
            sending: Vec::new(),
            encoding: Vec::new(),
            boxed: BTreeSet::new(),
            old_calls: Vec::new(),
            all,
            made: None,
        }
    }

    fn step(&mut self, plugins: &mut dyn Plugins) {
        if self.dice.once_in(25) {
            let steps = self.dice.roll(6) as u32 + 1;
            fuse::light(steps);
        }
        if self.made.is_some() && self.dice.once_in(2) {
            self.made_step();
            return;
        }
        match self.dice.roll(40) {
            0..=4 => self.user_sends(),
            5..=14 => self.hook_answers(plugins),
            15..=21 => self.upstream_goes_on(),
            22..=27 => self.user_answers_the_card(plugins),
            28 => self.user_edits_or_deletes(),
            29..=31 => self.window_answers(),
            32 => {
                let seconds = self.dice.roll(200) as u64;
                self.world.wait(Duration::from_secs(seconds));
            }
            33 => self.plugins_come_and_go(),
            34 => self.somebody_asks_without_the_user(),
            35 if self.dice.once_in(3) => self.chat_is_cleared(),
            36 if self.dice.once_in(4) => self.number_is_learned(),
            37 => self.world.out.blocked = self.dice.once_in(6),
            38 => self.a_picture_is_encoded(),
            39 if self.dice.once_in(6) => self.parlo_ends_in_good_order(),
            _ => {
                if self.dice.once_in(6) {
                    self.restart();
                }
            }
        }
    }

    fn user_sends(&mut self) {
        let chat = *self.dice.pick(&self.chats).unwrap();
        self.counter += 1;
        let mut new = text(chat, &format!("escreve {}", self.counter));
        match self.dice.roll(4) {
            0 => {
                new.kind = Kind::Edit;
                new.editing = Some("old".into());
            }
            1 => {
                new.kind = Kind::Media;
                new.parts = (0..=self.dice.roll(3))
                    .map(|at| match self.dice.roll(3) {
                        0 => PartKind::Picture {
                            width: 1,
                            height: 1,
                            view_once: false,
                            stored: false,
                        },
                        _ => PartKind::File {
                            path: PathBuf::from(format!("/tmp/{at}")),
                            document: false,
                            view_once: false,
                        },
                    })
                    .collect();
            }
            _ => {}
        }
        let parts = new.parts.clone();
        let typed = new.text.clone();
        // Pressed before anything can come of it.
        let was: BTreeSet<String> = self.ids();
        match self.world.accept(new) {
            Ok(Accepted::Pass) => {
                let mut held = self.world.outbox.tickets().iter();
                let at = self.world.now.at;
                assert!(
                    !held.any(|held| held.chat == chat && held.holds_line(at)),
                    "seed {}: a text got between confirmed copies",
                    self.seed
                );
            }
            Ok(Accepted::Held(id)) => {
                self.known(id.clone(), typed, parts.len());
                for (part, kind) in (0..).zip(&parts) {
                    if matches!(kind, PartKind::Picture { .. }) && !fuse::burnt() {
                        self.encoding.push((id.clone(), part));
                        if !self.dice.once_in(3) {
                            self.a_picture_is_encoded();
                        }
                    }
                }
            }
            Err(_) => {
                assert!(fuse::burnt(), "refused for no reason");
                assert_eq!(was, self.ids(), "what is refused is not held");
            }
        }
    }

    fn a_picture_is_encoded(&mut self) {
        if self.encoding.is_empty() {
            return;
        }
        let at = self.dice.roll(self.encoding.len());
        let (id, part) = self.encoding.swap_remove(at);
        let png = (!self.dice.once_in(8)).then_some(&[1_u8, 2, 3][..]);
        let World {
            db,
            outbox,
            out,
            now,
        } = &mut self.world;
        outbox.picture(db, out, &id, part, png, *now);
    }

    /// The hooks fail because Parlo is closing: that lets nothing go.
    fn parlo_ends_in_good_order(&mut self) {
        let World {
            db,
            outbox,
            out,
            now,
        } = &mut self.world;
        outbox.close(db, out, *now);
        let calls = std::mem::take(&mut self.world.out.calls);
        self.world.out.releases.clear();
        for call in calls.iter().chain(&self.old_calls) {
            let error = Error::new(code::FAILED, "Parlo is closing");
            self.world.outbox.answered(
                &self.world.db,
                &mut self.world.out,
                call.call,
                Err(error),
                self.world.now,
            );
        }
        let _ = self.world.accept(text(self.chats[0], "too late"));
        let late = sending(self.chats[0], "too late", vec![says("too late")]);
        assert!(self.world.send_made(TOOLS, late).is_err());
        let quiet = self.world.out.releases.is_empty();
        assert!(quiet, "seed {}: it left because Parlo ended", self.seed);
        self.restart();
        self.drop_unknown();
    }

    /// Deletes what the user sent too late to be followed here.
    fn drop_unknown(&mut self) {
        for id in self.ids() {
            if !self.sent.contains_key(&id) && self.world.ticket(&id).sender.is_none() {
                let World {
                    db,
                    outbox,
                    out,
                    now,
                } = &mut self.world;
                outbox.delete(db, out, &id, *now).unwrap();
            }
        }
    }

    fn known(&mut self, id: String, text: String, parts: usize) {
        self.pressed.insert(id.clone());
        self.sent.insert(
            id,
            Sent {
                text,
                open: (0..parts as u32).collect(),
                may_leave: 1,
                left: BTreeMap::new(),
            },
        );
    }

    fn ids(&self) -> BTreeSet<String> {
        let tickets = self.world.outbox.tickets().iter();
        tickets.map(|ticket| ticket.id.clone()).collect()
    }

    fn hook_answers(&mut self, plugins: &mut dyn Plugins) {
        // Sometimes one that nobody waits for any more.
        if self.dice.once_in(6)
            && let Some(old) = self.dice.pick(&self.old_calls).cloned()
            && !self
                .world
                .out
                .calls
                .iter()
                .any(|call| call.call == old.call)
        {
            let answer = json!({"verdict": "continue", "text": "too late", "findings": []});
            self.world.answer(old.call, Ok(answer));
            return;
        }
        let Some(call) = self.dice.pick(&self.world.out.calls).cloned() else {
            return;
        };
        self.old_calls.push(call.clone());
        let answer = match call.hook.stage {
            Stage::Intercept => unreachable!("no hook here is one"),
            Stage::Transform => {
                let how = [
                    Translates::Preview,
                    Translates::Straight,
                    Translates::Straight,
                    Translates::Same,
                    Translates::Fails,
                    Translates::Refuses,
                ][self.dice.roll(6)];
                plugins.transform(&call, how)
            }
            Stage::Guard => {
                let how = [
                    Judges::Clean,
                    Judges::Clean,
                    Judges::Clean,
                    Judges::Rejects,
                    Judges::Fails,
                ][self.dice.roll(5)];
                let answerable = self.dice.once_in(2);
                plugins.guard(&call, how, answerable)
            }
        };
        let answer = match self.dice.roll(12) {
            0 => Err(Error::new(code::FAILED, "it ended")),
            1 => Ok(json!({"verdict": "sing", "findings": [{"id": ""}]})),
            _ => answer,
        };
        if call.hook.stage == Stage::Guard {
            let clean = matches!(&answer, Ok(answer) if answer["findings"] == json!([]));
            let skipped = call.hook.on_error == OnError::Pass
                && (answer.is_err() || answer.as_ref().is_ok_and(|a| a["findings"][0]["id"] == ""));
            let key = (call.hook.plugin.clone(), call.ticket.clone());
            let id = match &answer {
                Ok(answer) => answer["findings"][0]["id"]
                    .as_str()
                    .filter(|id| !id.is_empty()),
                Err(_) => None,
            };
            let unchecked = format!("unchecked:{}", call.hook.plugin);
            // What the user passed over is not asked again.
            let passed_over = self.world.outbox.tickets().iter().any(|ticket| {
                ticket.id == call.ticket
                    && ticket
                        .findings
                        .iter()
                        .any(|finding| finding.id == id.unwrap_or(&unchecked) && !finding.stops())
            });
            if clean || skipped || passed_over {
                self.cleared.insert(key);
            } else {
                self.cleared.remove(&key);
            }
        }
        self.world.answer(call.call, answer);
    }

    fn upstream_goes_on(&mut self) {
        if self.sending.is_empty() {
            return;
        }
        let Sending { release, part } =
            self.sending.swap_remove(self.dice.roll(self.sending.len()));
        if release.made_by.is_some() {
            self.upstream_takes_made(&release, part);
            return;
        }
        let end = match self.dice.roll(6) {
            0 => End::Failed(Label::from("Could not send it.").into()),
            1 if release.kind == Kind::Media => End::Cancelled,
            _ => {
                // An edit has no row to tell by that it left.
                let leaves = match release.kind {
                    Kind::Edit => fuse::effect(),
                    _ => self.world.store(&release, part),
                };
                if leaves {
                    self.left(&release, part);
                } else {
                    assert!(fuse::burnt(), "a message is stored");
                }
                End::Done
            }
        };
        if fuse::burnt() {
            return;
        }
        if end == End::Cancelled
            && let Some(sent) = self.sent.get_mut(&release.ticket)
        {
            sent.open.remove(&part);
        }
        self.world.end(&release.ticket, part, end);
    }

    fn left(&mut self, release: &Release, part: u32) {
        let sent = self.sent.get_mut(&release.ticket).unwrap();
        let left = sent.left.entry(part).or_default();
        *left += 1;
        assert!(
            *left <= sent.may_leave,
            "seed {}: {:?} left twice",
            self.seed,
            sent.text
        );
        sent.open.remove(&part);
        assert!(release.text.contains(&sent.text), "it is what was typed");
    }

    fn user_answers_the_card(&mut self, plugins: &mut dyn Plugins) {
        let parked: Vec<Ticket> = self
            .world
            .outbox
            .tickets()
            .iter()
            .filter(|ticket| ticket.state != State::Sending)
            .cloned()
            .collect();
        let Some(ticket) = self.dice.pick(&parked).cloned() else {
            return;
        };
        let id = ticket.id.clone();
        let World {
            db,
            outbox,
            out,
            now,
        } = &mut self.world;
        if let Some(holder) = &ticket.holder {
            let (text, mentions) = plugins.press(&ticket, !self.dice.once_in(4));
            let sees = !self.dice.once_in(4);
            let shown = text.iter().filter(|_| sees).cloned().collect();
            let unseen = !sees && text.as_ref().is_some_and(|text| *text != ticket.text);
            outbox.acted(holder, &id, "press", shown, *now);
            let before = self.pressed.insert(id.clone());
            let went = outbox.resolve(db, out, holder, &id, text, mentions, "press", *now);
            if went.is_err() && before {
                self.pressed.remove(&id);
            }
            if went.is_ok()
                && let Some(sender) = &ticket.sender
            {
                self.made.as_mut().unwrap().approved(&id, sender.clicked);
            }
            if unseen && went.is_ok() {
                let held = outbox.tickets().iter().find(|held| held.id == id).unwrap();
                assert_eq!(held.state, State::Parked, "nobody read that text");
                assert!(held.can_send() || held.findings.iter().any(Finding::stops));
            }
            return;
        }
        let all = !self.dice.once_in(4);
        let accepted: Vec<_> = ticket
            .findings
            .iter()
            .filter(|_| all)
            .map(|finding| (finding.by.clone(), finding.id.clone()))
            .collect();
        let maybe = ticket.findings.iter().any(|f| f.id == "maybe-sent");
        let blocked = ticket
            .findings
            .iter()
            .any(|f| f.stops() && (f.answer.is_none() || !all));
        let before = self.pressed.insert(id.clone());
        let cleared = self.cleared.clone();
        for finding in ticket.findings.iter().filter(|_| !blocked) {
            let by = finding.id.strip_prefix("unchecked:");
            let by = by.unwrap_or(&finding.by).to_owned();
            self.cleared.insert((by, id.clone()));
        }
        if maybe && !blocked {
            self.sent.get_mut(&id).unwrap().may_leave += 1;
        }
        let made = ticket.sender.is_some();
        let went = outbox.send(db, out, &id, &accepted, *now);
        if went.is_err() {
            if before {
                self.pressed.remove(&id);
            }
            self.cleared = cleared;
        } else {
            assert!(!blocked, "seed {}: a stop was passed over", self.seed);
            if made {
                self.clicked(id);
            }
        }
    }

    fn user_edits_or_deletes(&mut self) {
        let Some(id) = self.dice.pick(self.world.outbox.tickets()).cloned() else {
            return;
        };
        let World {
            db,
            outbox,
            out,
            now,
        } = &mut self.world;
        if self.dice.once_in(2) {
            let edited = outbox.edit(db, out, &id.id, *now);
            let encoding = self.encoding.iter().any(|(of, _)| *of == id.id);
            assert!(!encoding || edited.is_err(), "its picture is not there yet");
        } else if outbox.delete(db, out, &id.id, *now).is_ok() {
            match self.sent.get_mut(&id.id) {
                Some(sent) => sent.open.clear(),
                // It must not leave after that.
                None => _ = self.boxed.insert(id.id),
            }
        } else {
            assert!(id.state == State::Sending || id.sender.is_some() && fuse::burnt());
        }
    }

    fn window_answers(&mut self) {
        let offered = &mut self.world.out.offered;
        if offered.is_empty() {
            return;
        }
        let back = offered.swap_remove(self.dice.roll(offered.len()));
        let result = match self.dice.roll(4) {
            0 => Err(NoBox::Busy),
            1 => Err(NoBox::NotOpen),
            _ => Ok(()),
        };
        if result.is_ok() {
            // The user has it: what becomes of it is a new send.
            assert!(back.text.is_empty() || back.text.contains("escreve"));
            let held = self.world.outbox.tickets().iter();
            let parts: Vec<u32> = held
                .filter(|ticket| ticket.id == back.ticket)
                .flat_map(|ticket| ticket.parts.iter().map(|part| part.number))
                .collect();
            if let Some(sent) = self.sent.get_mut(&back.ticket) {
                for part in parts {
                    sent.open.remove(&part);
                }
            }
        }
        let World {
            db,
            outbox,
            out,
            now,
        } = &mut self.world;
        let taken = result.is_ok();
        outbox.returned(db, out, &back.ticket, result, *now);
        if taken {
            let mut held = outbox.tickets().iter();
            // What cannot be written of a plugin's stays: see `remove_made`.
            let held = held.any(|held| {
                held.id == back.ticket && held.waits() && !(held.sender.is_some() && fuse::burnt())
            });
            assert!(!held, "seed {}: in the box and on a card", self.seed);
            self.boxed.insert(back.ticket);
        }
    }

    fn plugins_come_and_go(&mut self) {
        if self.all.is_empty() {
            return;
        }
        if self.world.out.hooks.len() < self.all.len() {
            // A guard that comes back has not seen what is on its way.
            let gone = self
                .all
                .iter()
                .filter(|hook| !self.world.out.hooks.contains(hook));
            for hook in gone {
                for ticket in self.world.outbox.tickets() {
                    if ticket.state != State::Parked {
                        self.cleared
                            .insert((hook.plugin.clone(), ticket.id.clone()));
                    }
                }
            }
            self.world.out.hooks.clone_from(&self.all);
            return;
        }
        let gone = self
            .world
            .out
            .hooks
            .remove(self.dice.roll(self.all.len()))
            .plugin;
        let World {
            db,
            outbox,
            out,
            now,
        } = &mut self.world;
        outbox.plugin_gone(db, out, &gone, true, *now);
    }

    fn somebody_asks_without_the_user(&mut self) {
        let Some(ticket) = self.dice.pick(self.world.outbox.tickets()).cloned() else {
            return;
        };
        let World {
            db,
            outbox,
            out,
            now,
        } = &mut self.world;
        let (plugin, id) = (TRANSLATION, ticket.id.as_str());
        outbox.acted(plugin, "another ticket", "elsewhere", Vec::new(), *now);
        outbox.acted(GUARD, id, "of another plugin", Vec::new(), *now);
        for cause in ["elsewhere", "of another plugin", "made up"] {
            assert!(
                outbox
                    .resolve(db, out, plugin, id, None, None, cause, *now)
                    .is_err()
            );
            assert!(
                outbox
                    .restore(db, out, plugin, id, None, cause, 1, *now)
                    .is_err()
            );
        }
    }

    fn chat_is_cleared(&mut self) {
        let chat = *self.dice.pick(&self.chats).unwrap();
        let tickets: Vec<String> = self
            .world
            .outbox
            .tickets()
            .iter()
            // The outbox may not have heard yet that the id became a number.
            .filter(|ticket| ticket.chat == chat || (chat == NUMBER && ticket.chat == LID))
            .map(|ticket| ticket.id.clone())
            .collect();
        let db = &self.world.db;
        let cleared = || -> rusqlite::Result<()> {
            fuse::before_a_commit()?;
            let transaction = db.unchecked_transaction()?;
            db.execute("DELETE FROM messages WHERE chat = ?1", [chat])?;
            db.execute(
                "INSERT INTO chat_removals (chat, through) VALUES (?1, 1)
                 ON CONFLICT (chat) DO UPDATE SET through = through + 1",
                [chat],
            )?;
            // ZapFast does not know the tickets.
            if !self.counter.is_multiple_of(5) {
                chat_gone(db, chat)?;
            }
            transaction.commit()
        };
        if cleared().is_err() {
            assert!(fuse::burnt());
            return;
        }
        fuse::committed();
        for ticket in tickets {
            if let Some(sent) = self.sent.get_mut(&ticket) {
                sent.open.clear();
            }
            self.sending
                .retain(|sending| sending.release.ticket != ticket);
            self.world.out.releases.retain(|r| r.ticket != ticket);
        }
        if self.counter.is_multiple_of(5) {
            // It runs while Parlo does not.
            self.restart();
        } else {
            self.world.wait(Duration::ZERO);
        }
        if !fuse::burnt() {
            let held = self.world.outbox.tickets();
            assert!(
                held.iter().all(|ticket| ticket.chat != chat),
                "seed {}: nothing of a cleared chat is held",
                self.seed
            );
        }
    }

    fn number_is_learned(&mut self) {
        if std::mem::replace(&mut self.merged, true) || fuse::burnt() {
            return;
        }
        self.chats[1] = NUMBER;
        self.world
            .db
            .execute_batch(&format!(
                "BEGIN; INSERT INTO lids VALUES ('71', '15550000071');
                 UPDATE messages SET chat = '{NUMBER}' WHERE chat = '{LID}';
                 INSERT INTO chat_removals (chat, through) VALUES ('{NUMBER}', 50);"
            ))
            .unwrap();
        chat_moved(&self.world.db, LID, NUMBER).unwrap();
        self.world.db.execute_batch("COMMIT").unwrap();
        self.made_moved();
    }

    fn restart(&mut self) {
        self.world.restart();
        self.sending.clear();
        self.encoding.clear();
        self.boxed.clear();
        self.pressed.clear();
        self.old_calls.clear();
        self.made_restarted();
    }

    /// Looks at what came of a step, and holds it against the rules.
    fn settle(&mut self) {
        for release in std::mem::take(&mut self.world.out.releases) {
            let id = &release.ticket;
            if release.made_by.is_some() {
                self.made_may_leave(&release);
            } else {
                assert!(
                    self.pressed.contains(id),
                    "seed {}: a text left by itself",
                    self.seed
                );
            }
            assert!(
                !self.boxed.contains(id),
                "seed {}: it is in the message box",
                self.seed
            );
            for hook in &self.world.out.hooks {
                assert!(
                    hook.stage == Stage::Transform
                        || self.cleared.contains(&(hook.plugin.clone(), id.clone()))
                        || hook.on_error == OnError::Pass,
                    "seed {}: {} was skipped in silence",
                    self.seed,
                    hook.plugin
                );
            }
            let (held, now) = (self.world.outbox.tickets(), self.world.now.at);
            if let Some(at) = held.iter().position(|ticket| ticket.id == *id) {
                assert!(
                    held[..at]
                        .iter()
                        .all(|older| older.chat != held[at].chat || !older.holds_line(now)),
                    "seed {}: a text overtook one being checked",
                    self.seed
                );
            }
            for (part, _) in &release.parts {
                self.sending.push(Sending {
                    release: release.clone(),
                    part: *part,
                });
            }
        }
        for notice in std::mem::take(&mut self.world.out.notices) {
            if let Notice::Parked { ticket, .. } = notice
                && self
                    .world
                    .outbox
                    .tickets()
                    .iter()
                    .any(|held| held.id == ticket && held.state == State::Parked)
            {
                self.pressed.remove(&ticket);
                self.made_parked(&ticket);
            }
        }
        if fuse::burnt() {
            self.restart();
        }
        self.check_made();
        let held = self.world.outbox.tickets();
        for (id, sent) in &self.sent {
            let ticket = held.iter().find(|ticket| ticket.id == *id);
            for part in &sent.open {
                assert!(
                    ticket.is_some_and(|t| t.parts.iter().any(|held| held.number == *part)),
                    "seed {}: part {part} of {:?} is lost",
                    self.seed,
                    sent.text
                );
            }
        }
    }

    /// Nobody answers any more: nothing may hold a chat for ever.
    fn calm(&mut self, plugins: &mut dyn Plugins) {
        fuse::remove();
        while !self.encoding.is_empty() {
            self.a_picture_is_encoded();
            self.settle();
        }
        self.calm_made(plugins);
        for _ in 0..20 {
            self.world.wait(LONGEST_TIMEOUT);
            self.settle();
        }
        while !self.sending.is_empty() {
            self.upstream_goes_on();
            self.settle();
        }
        for ticket in self.world.outbox.tickets() {
            assert_eq!(ticket.state, State::Parked, "seed {}: stuck", self.seed);
        }
        assert_eq!(self.world.outbox.next_deadline(), None);
        self.restart();
        assert!(self.world.out.releases.is_empty());
        self.settle();
    }
}

#[test]
fn nothing_is_lost_or_sent_twice_or_by_itself_in_any_order() {
    storms(500, &mut Written::default);
}

/// `PARLO_STORM_SEEDS=10000` goes further, in a few minutes.
#[test]
fn what_plugins_send_leaves_once_and_only_as_the_user_allows_in_any_order() {
    let seeds = std::env::var("PARLO_STORM_SEEDS").ok();
    made::storms(seeds.map_or(500, |seeds| seeds.parse().unwrap()));
}
