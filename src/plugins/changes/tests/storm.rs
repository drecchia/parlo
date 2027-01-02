//! Everything that can happen, in any order, from a seed, beside a plain list
//! of what message history should end up with.

use std::collections::BTreeMap;

use super::*;

const CHATS: [&str; 3] = [ANA, LID, NUMBER];

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((mixed ^ (mixed >> 31)) % sides as u64) as usize
    }
}

type Kept = (String, String, String);

/// What every message says, and what was seen to change.
#[derive(Clone, Default)]
struct Model {
    /// By chat and message: the caption, or `None` once it is deleted.
    rows: BTreeMap<(String, String), Option<String>>,
    /// Message, what, previous; by chat and message.
    changes: Vec<((String, String), &'static str, String)>,
    listening: bool,
}

impl Model {
    fn change(&mut self, chat: &str, id: &str, what: &'static str, previous: String) {
        if self.listening {
            self.changes
                .push(((chat.to_owned(), id.to_owned()), what, previous));
        }
    }

    fn edit(&mut self, chat: &str, id: &str, to: &str) {
        let key = (chat.to_owned(), id.to_owned());
        if let Some(Some(said)) = self.rows.get_mut(&key)
            && said != to
        {
            let was = std::mem::replace(said, to.to_owned());
            self.change(chat, id, "edited", was);
        }
    }

    fn revoke(&mut self, chat: &str, id: &str) {
        let key = (chat.to_owned(), id.to_owned());
        if let Some(said) = self.rows.get_mut(&key).and_then(Option::take) {
            self.change(chat, id, "revoked", said);
        }
    }

    fn remove(&mut self, gone: impl Fn(&(String, String)) -> bool) {
        self.rows.retain(|key, _| !gone(key));
        self.changes.retain(|(key, ..)| !gone(key));
    }

    /// What is kept in the end, whatever chat it is under.
    fn expected(&self) -> Vec<Kept> {
        let mut kept: Vec<Kept> = self
            .changes
            .iter()
            .map(|((_, id), what, was)| (id.clone(), (*what).to_owned(), was.clone()))
            .collect();
        kept.sort();
        kept
    }
}

struct Storm {
    _folder: TempDir,
    world: World,
    model: Model,
    dice: Dice,
    pending: Vec<(String, Pending, String)>,
    merged: bool,
    counter: u32,
    seen: BTreeMap<i64, Kept>,
}

impl Storm {
    fn new(seed: u64) -> Self {
        let folder = temporary();
        let world = World::new(folder.path());
        Self {
            _folder: folder,
            world,
            model: Model {
                listening: true,
                ..Model::default()
            },
            dice: Dice(seed),
            pending: Vec::new(),
            merged: false,
            counter: 0,
            seen: BTreeMap::new(),
        }
    }

    fn chat(&mut self) -> &'static str {
        let chat = CHATS[self.dice.roll(3)];
        // Upstream files nothing under a privacy id it can map.
        if self.merged && chat == LID {
            NUMBER
        } else {
            chat
        }
    }

    /// A chat, and a message that may be there. Ids repeat across the two
    /// chats of one person only.
    fn message(&mut self) -> (&'static str, String) {
        let chat = self.chat();
        let who = if chat == ANA { "a" } else { "p" };
        (chat, format!("{who}{}", self.dice.roll(6)))
    }

    fn fresh(&mut self) -> String {
        self.counter += 1;
        format!("t{}", self.counter)
    }

    fn step(&mut self) {
        match self.dice.roll(20) {
            0..=4 => self.add(),
            5..=7 => self.edit(),
            8 => {
                let (chat, id) = self.message();
                self.world.revoke_here(chat, &id);
                self.model.revoke(chat, &id);
            }
            9 => self.batch(),
            10 => {
                let (chat, id) = self.message();
                let key = (chat.to_owned(), id.clone());
                if let Some(Some(said)) = self.model.rows.get(&key).cloned() {
                    let pending = self.world.start_revoke(chat, &id);
                    self.model.rows.insert(key, None);
                    let said = if self.model.listening {
                        said
                    } else {
                        String::new()
                    };
                    self.pending.push((chat.to_owned(), pending, said));
                }
            }
            11 | 12 => self.settle_revoke(),
            13 => {
                let (chat, id) = self.message();
                self.world.archive.delete_message(chat, &id).unwrap();
                self.model.remove(|key| key.0 == chat && key.1 == id);
                self.forget_pending(|at, message| at == chat && message == id);
            }
            14 => {
                let chat = self.chat();
                if self.dice.roll(3) == 0 {
                    self.world.archive.clear_chat(chat).unwrap();
                    self.model.remove(|key| key.0 == chat);
                    self.forget_pending(|at, _| at == chat);
                }
            }
            15 => {
                if self.dice.roll(4) == 0 {
                    self.merge();
                }
            }
            16 => {
                let on = self.dice.roll(3) > 0;
                self.world.listen(if on {
                    everyone(&[HISTORY])
                } else {
                    Listeners::Nobody
                });
                if !on {
                    // What was not delivered yet is gone with it.
                    let seen: Vec<Kept> = self.seen.values().cloned().collect();
                    let mut seen = Bag::of(seen);
                    self.model.changes.retain(|((_, id), what, was)| {
                        seen.take(&(id.clone(), (*what).to_owned(), was.clone()))
                    });
                    for (_, _, said) in &mut self.pending {
                        said.clear();
                    }
                }
                self.model.listening = on;
            }
            17 => self.restart(),
            _ => self.plugin(),
        }
    }

    fn add(&mut self) {
        let (chat, id) = self.message();
        let key = (chat.to_owned(), id.clone());
        if self.model.rows.contains_key(&key) {
            return;
        }
        let said = self.fresh();
        let file = self.world.cached(&format!("{said}.jpg"), said.as_bytes());
        let mut row = message(chat, &id, photo(Some(&said), Some(&file)));
        row.timestamp = 100 + i64::from(self.counter);
        self.world.insert(&row);
        if self.world.archive.message(chat, &id).unwrap().is_some() {
            self.model.rows.insert(key, Some(said));
        }
    }

    fn edit(&mut self) {
        let (chat, id) = self.message();
        let to = self.fresh();
        let Some(old) = self.world.archive.message(chat, &id).unwrap() else {
            return;
        };
        let path = old.content.media().and_then(|media| media.path.clone());
        self.world
            .edit(chat, &id, &photo(Some(&to), path.as_deref()));
        self.model.edit(chat, &id, &to);
    }

    fn batch(&mut self) {
        self.world.archive.begin_batch().unwrap();
        for _ in 0..self.dice.roll(4) {
            self.edit();
            let (chat, id) = self.message();
            if self.dice.roll(3) == 0 {
                self.world.revoke_here(chat, &id);
                self.model.revoke(chat, &id);
            }
        }
        self.world.pump();
        self.world.close_batch();
    }

    fn settle_revoke(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let (chat, pending, said) = self.pending.remove(0);
        let chat = if self.merged && chat == LID {
            NUMBER.to_owned()
        } else {
            chat
        };
        let id = pending.id.clone();
        if self.dice.roll(2) == 0 {
            self.world.accept(&chat, pending);
            self.accepted(&chat, &id, said);
        } else {
            let revoked = self.world.archive.message(&chat, &id).unwrap();
            let revoked = revoked.is_some_and(|row| row.content == Here::Revoked);
            let caption = content::text(&pending.restore.0).map(str::to_owned);
            self.world.refuse(&chat, pending);
            if revoked {
                self.model.rows.insert((chat, id), caption);
            }
        }
    }

    /// It is empty, and stays untold, if the log was off when the deletion was
    /// made or since.
    fn accepted(&mut self, chat: &str, id: &str, said: String) {
        if !said.is_empty() && self.model.listening {
            self.model.change(chat, id, "revoked", said);
        }
    }

    fn forget_pending(&mut self, of: impl Fn(&str, &str) -> bool) {
        self.pending
            .retain(|(chat, pending, _)| !of(chat, &pending.id));
    }

    fn merge(&mut self) {
        // What a merge does to a deletion that waits is upstream's to say.
        while !self.pending.is_empty() {
            self.settle_revoke();
        }
        if self.merged {
            return;
        }
        self.merged = true;
        let edited = |world: &World, chat: &str, id: &str| {
            let row = world.archive.message(chat, id).unwrap();
            row.is_some_and(|row| row.edited)
        };
        let theirs: Vec<_> = self
            .model
            .rows
            .iter()
            .filter(|((chat, _), _)| chat == LID)
            .map(|((_, id), said)| (id.clone(), said.clone()))
            .collect();
        for (id, said) in theirs {
            self.model.rows.remove(&(LID.to_owned(), id.clone()));
            let there = (NUMBER.to_owned(), id.clone());
            match (self.model.rows.get(&there).cloned(), said) {
                (None, said) => {
                    self.model.rows.insert(there, said);
                }
                (Some(None), _) => {}
                // Never the same text: each is new.
                (Some(Some(_)), None) => self.model.revoke(NUMBER, &id),
                (Some(Some(_)), Some(said)) => {
                    if edited(&self.world, LID, &id) && !edited(&self.world, NUMBER, &id) {
                        self.model.edit(NUMBER, &id, &said);
                    }
                }
            }
        }
        self.world.archive.put_lid("71", "15550000071").unwrap();
        let mut deleted = BTreeSet::new();
        for (key, _, _) in &mut self.model.changes {
            if key.0 == LID {
                key.0 = NUMBER.to_owned();
            }
        }
        // Deleted under both ids is deleted once.
        self.model
            .changes
            .retain(|(key, what, _)| *what != "revoked" || deleted.insert(key.clone()));
        // A message deleted under one id goes under the other too.
        let archive = &self.world.archive;
        self.model
            .remove(|(chat, id)| archive.message(chat, id).unwrap().is_none());
    }

    /// Killed or closed: what was in memory is gone.
    fn restart(&mut self) {
        let folder = self.world.folder.clone();
        for (chat, pending, said) in std::mem::take(&mut self.pending) {
            // The message stays deleted.
            self.accepted(&chat, &pending.id, said);
        }
        self.world.out = Out::default();
        let world = World::unknown(&folder);
        self.world = world;
        self.world.listen(if self.model.listening {
            everyone(&[HISTORY])
        } else {
            Listeners::Nobody
        });
    }

    fn plugin(&mut self) {
        let Some(delivery) = self.world.next() else {
            return;
        };
        let seq = delivery.change.seq;
        let change = &delivery.change;
        let what = match &change.now {
            Changed::Edited(_) => "edited",
            Changed::Revoked { file, .. } => {
                let file = file.as_ref().expect("its file was here");
                let bytes = std::fs::read(file).unwrap();
                assert!(bytes.starts_with(b"t"), "a whole file");
                "revoked"
            }
        };
        let told = (
            change.message.clone(),
            what.to_owned(),
            said(&change.previous).unwrap(),
        );
        match self.dice.roll(6) {
            0 => {
                // It kept it, and ended before it answered.
                self.tell(seq, told);
                self.world.answer(HISTORY, seq, Outcome::Failed);
                self.world.clock += AGAIN[1];
            }
            1 => {
                self.world.answer(HISTORY, seq, Outcome::NotNow);
                self.world.log.resume();
            }
            _ => {
                self.tell(seq, told);
                self.world.answer(HISTORY, seq, Outcome::Handled);
            }
        }
    }

    fn tell(&mut self, seq: i64, told: Kept) {
        let before = self.seen.insert(seq, told.clone());
        assert!(
            before.is_none_or(|before| before == told),
            "a number is one entry"
        );
    }

    fn calm(&mut self) {
        while !self.pending.is_empty() {
            self.settle_revoke();
        }
        self.world.listen(if self.model.listening {
            everyone(&[HISTORY])
        } else {
            Listeners::Nobody
        });
        self.world.log.resume();
        for _ in 0..500 {
            self.world.clock += AGAIN[1];
            self.world.log.resume();
            self.plugin();
        }
        assert_eq!(self.world.next(), None);
        assert_eq!(self.world.open_entries(), 0);
        assert!(self.world.held().is_empty(), "{:?}", self.world.held());
    }
}

/// Counts what is there more than once.
struct Bag(BTreeMap<Kept, u32>);

impl Bag {
    fn of(kept: Vec<Kept>) -> Self {
        let mut bag = BTreeMap::new();
        for kept in kept {
            *bag.entry(kept).or_default() += 1;
        }
        Self(bag)
    }

    fn take(&mut self, kept: &Kept) -> bool {
        self.0.get_mut(kept).is_some_and(|left| {
            let any = *left > 0;
            *left = left.saturating_sub(1);
            any
        })
    }
}

#[test]
fn whatever_happens_every_change_is_told_once() {
    let mut told = 0;
    let seeds = 0..60;
    let count = seeds.end as usize;
    for seed in seeds {
        let mut storm = Storm::new(seed);
        for _ in 0..120 {
            storm.step();
        }
        storm.calm();
        let expected = storm.model.expected();
        let mut seen = Bag::of(storm.seen.values().cloned().collect());
        for kept in &expected {
            assert!(seen.take(kept), "seed {seed}: {kept:?} was not told");
        }
        // The rest is of messages that went after they were told.
        for (kept, left) in seen.0.iter().filter(|(_, left)| **left > 0) {
            let still = expected.contains(kept);
            assert!(!still, "seed {seed}: {kept:?} was told {left} times more");
        }
        told += expected.len();
    }
    assert!(told > count, "changes do get through: {told} did");
}
