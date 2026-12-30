//! Random days of a random plugin. The fake refuses, as they happen: two
//! instances at once, anything beside `ready`, two at once or out of order in
//! a lane, a suspect beside another event, a second try of an action or of
//! what succeeded, and anything given after its cancellation. Here the books
//! are balanced: whatever was sent was answered or is counted in the log.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::sleep;

use super::fake::*;
use crate::plugins::engine::*;
use crate::plugins::types::ReadyReason;

/// `PARLO_ENGINE_SEEDS` asks for more, after a change to the rules.
const SEEDS: u64 = 500;
const CHATS: [&str; 6] = ["1/a", "1/b", "1/c", "2/a", "2/b", "3/a"];

/// SplitMix64: the same days on every machine.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % sides
    }

    fn millis(&mut self, most: u64) -> Duration {
        Duration::from_millis(self.roll(most))
    }
}

struct Day {
    rig: Rig,
    dice: Dice,
    /// The plugin's own, as it rolls on other tasks.
    moods: Arc<Mutex<Dice>>,
    calm: Arc<AtomicBool>,
    versions: u32,
    /// What was sent: its number, chat, and whether it is an event.
    sent: Vec<(u64, &'static str, bool)>,
}

impl Day {
    fn component(&mut self) -> Arc<Fake> {
        self.versions += 1;
        // Of a hundred deliveries, how many go wrong.
        let bad = [0, 5, 30, 90][self.dice.roll(4) as usize];
        let (moods, calm) = (Arc::clone(&self.moods), Arc::clone(&self.calm));
        let mut component = self.rig.component(self.versions, move |_| {
            let mut dice = moods.lock().unwrap();
            if calm.load(Ordering::Relaxed) {
                return Act::Answer(dice.millis(20));
            }
            let known = dice.roll(2) == 0;
            if dice.roll(100) < bad {
                return match dice.roll(4) {
                    0 => Act::TrapLater(dice.millis(300), known),
                    1 => Act::Refuse(dice.millis(300)),
                    _ => Act::Trap(dice.millis(300), known),
                };
            }
            match dice.roll(24) {
                0 => Act::Hang,
                1 => Act::Stuck,
                2 => Act::Answer(dice.millis(5000)),
                3 | 4 => Act::Work(dice.millis(3000)),
                _ => Act::Answer(dice.millis(200)),
            }
        });
        let (moods, calm) = (Arc::clone(&self.moods), Arc::clone(&self.calm));
        component.start = Box::new(move || {
            let mut dice = moods.lock().unwrap();
            let works = calm.load(Ordering::Relaxed) || dice.roll(15) > 0;
            (dice.millis(50), works)
        });
        component.lag = self.dice.millis(4);
        Arc::new(component)
    }

    fn step(&mut self) {
        let number = self.sent.len() as u64;
        let chat = CHATS[self.dice.roll(CHATS.len() as u64) as usize];
        match self.dice.roll(40) {
            0..20 => {
                self.sent.push((number, chat, true));
                self.rig.event(chat, number);
            }
            20..27 => {
                self.sent.push((number, chat, false));
                self.rig.action(chat, number);
            }
            27..29 => {
                let place = if self.dice.roll(3) == 0 {
                    Place::Account(place(chat).account)
                } else {
                    Place::Chat(place(chat))
                };
                drop(self.rig.engine.cancel(&place));
                self.forbid(|chat| place.covers(Some(&self::place(chat))));
            }
            29 => {
                let component = self.component();
                self.rig.engine.update(PLUGIN, component);
            }
            30 => {
                if self.dice.roll(2) == 0 {
                    drop(self.rig.engine.disable(PLUGIN));
                }
                let owed = (self.dice.roll(2) == 0).then_some(ReadyReason::Enabled);
                let component = self.component();
                self.rig.engine.enable(PLUGIN, component, owed).unwrap();
                self.forbid(|_| true);
            }
            31..33 => self.rig.engine.resume(PLUGIN),
            _ => {}
        }
    }

    /// None of what was sent for these chats may be given from now on.
    fn forbid(&self, of: impl Fn(&str) -> bool) {
        let numbers = self.sent.iter().filter(|(_, chat, _)| of(chat));
        let mut record = self.rig.world.read();
        record.forbidden.extend(numbers.map(|(number, ..)| *number));
    }

    fn balance(&self) {
        let record = self.rig.world.read();
        for (kind, name) in [(Kind::Event, "event"), (Kind::Action, "ui.action")] {
            let sent = self.sent.iter().filter(|it| it.2 == (kind == Kind::Event));
            let answered = record.answered.iter().filter(|id| id.starts_with(name));
            assert_eq!(
                sent.count() as u64,
                answered.count() as u64 + record.dropped(kind),
                "{name}: sent, and answered or dropped"
            );
        }
        assert!(record.flying.is_empty());
    }
}

async fn live(seed: u64) {
    let rig = Rig::new(Limits {
        idle: Duration::from_millis(400),
        ready: Duration::from_millis(1000),
        deadline: Duration::from_millis(1500),
        cancel: Duration::from_millis(100),
        update: Duration::from_millis(300),
        hooks: 8,
        chats: 3,
        queue: 5,
        delays: [20, 100, 400].map(Duration::from_millis),
        strikes: 3,
        window: Duration::from_secs(4),
    });
    let mut day = Day {
        rig,
        dice: Dice(seed),
        moods: Arc::new(Mutex::new(Dice(!seed))),
        calm: Arc::default(),
        versions: 0,
        sent: Vec::new(),
    };
    let component = day.component();
    let owed = (seed.is_multiple_of(2)).then_some(ReadyReason::Enabled);
    day.rig.engine.enable(PLUGIN, component, owed).unwrap();
    for _ in 0..60 {
        day.step();
        // Some at the same moment, some after a pause.
        if day.dice.roll(3) == 0 {
            sleep(day.dice.millis(400)).await;
        }
    }
    if seed.is_multiple_of(4) {
        // The end of a day like any other.
        let within = Duration::from_millis(20) + day.dice.millis(1000);
        day.rig.engine.shutdown(within).await;
        day.balance();
        assert_eq!(day.rig.world.read().alive, 0);
        return;
    }
    // Left alone and well behaved, nothing may be stuck anywhere.
    day.calm.store(true, Ordering::Relaxed);
    sleep(Duration::from_secs(10)).await;
    day.rig.engine.resume(PLUGIN);
    sleep(Duration::from_secs(10)).await;
    day.balance();
    assert_eq!(day.rig.world.read().alive, 0, "it idles");
    assert!(!day.rig.status().can_resume());
}

#[test]
fn random_days() {
    let seeds = std::env::var("PARLO_ENGINE_SEEDS");
    let seeds = seeds.map_or(SEEDS, |seeds| seeds.parse().unwrap());
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8)) as u64;
    std::thread::scope(|scope| {
        for first in 0..threads {
            scope.spawn(move || {
                for seed in (first..seeds).step_by(threads as usize) {
                    let day = std::panic::AssertUnwindSafe(|| {
                        tokio::runtime::Builder::new_current_thread()
                            .enable_time()
                            .start_paused(true)
                            .build()
                            .unwrap()
                            .block_on(live(seed));
                    });
                    if let Err(panic) = std::panic::catch_unwind(day) {
                        eprintln!("seed {seed}");
                        std::panic::resume_unwind(panic);
                    }
                }
            });
        }
    });
}
