//! Everything in any order: sends of every kind, changed settings, refusals, a
//! clock that jumps, no connection, and Parlo killed at any step.

use std::collections::{BTreeMap, BTreeSet};

use super::*;

const KINDS: [&str; 7] = [
    "api",
    "prepared",
    "answer",
    "awaited",
    "batch/a",
    "batch/b",
    "batch/c/-/unpaced",
];

struct Storm {
    world: World,
    dice: Dice,
    /// Every reservation so far, by its row, and how many arrivals were
    /// checked against them.
    ledger: BTreeMap<i64, (i64, String)>,
    arrived: usize,
}

impl Storm {
    fn new(seed: u64) -> Self {
        let mut world = World::new();
        world.rng = Box::new(Dice(seed ^ 0xabcdef));
        Self {
            world,
            dice: Dice(seed),
            ledger: BTreeMap::new(),
            arrived: 0,
        }
    }

    /// Whatever somebody might do. An error is Parlo that was killed.
    fn act(&mut self) -> rusqlite::Result<()> {
        let world = &mut self.world;
        match self.dice.below(17) {
            0..=3 => {
                let kind = KINDS[self.dice.below(KINDS.len() as u32) as usize];
                let by = if kind.starts_with("batch") && !kind.ends_with("unpaced") {
                    // One deadline a batch, passed or not.
                    format!("{kind}/{}", at("2026-01-02T12:00:00Z"))
                } else {
                    kind.to_owned()
                };
                let chat = format!("p{}", self.dice.below(30));
                world.first(&by, &chat, "a few words to write");
            }
            4 => own(&world.db, world.moment.wall)?,
            5 => {
                let mut draft = settings(&world.db)?;
                draft.pace.per_minute = 1 + self.dice.below(10);
                draft.pace.per_hour = 10 + self.dice.below(100);
                draft.pace.min_account_interval_ms = 5_000 + u64::from(self.dice.below(20_000));
                draft.pace.set_hours(
                    Days::Weekdays,
                    [hours("08:00-22:00"), hours("06:00-20:00"), Hours::AllDay]
                        [self.dice.below(3) as usize],
                );
                draft.pace.rest = self.dice.below(2) == 0;
                let asks = settings(&world.db)?.review(&draft).asks;
                save(&world.db, &world.moment, &draft, &asks)?;
            }
            16 => {
                let paced = self.dice.below(2) == 0;
                set_api_paced(&world.db, &world.moment, paced, &[Ask::ApiUnpaced])?;
            }
            6 => world.moment.online = !world.moment.online,
            7 => {
                // A jump, back or forward.
                let jump = i64::from(self.dice.below(3_600_000)) - HOUR / 2;
                world.moment.wall += jump;
            }
            8 if self.dice.below(3) == 0 => start_again(&world.db)?,
            _ => {
                let answer = match self.dice.below(40) {
                    0 => Answer::Refuses,
                    1..=4 => Answer::Loses,
                    _ => Answer::Takes,
                };
                if let Some(next) = world.step(answer)? {
                    world.moment.wall = world.moment.wall.max(next);
                }
            }
        }
        Ok(())
    }

    /// What holds after every step, killed or not.
    fn check(&mut self) {
        let world = &self.world;
        if !ledger::exists(&world.db, "plugin_pacing").unwrap() {
            assert!(world.arrived.is_empty());
            return;
        }
        let rows: BTreeMap<i64, (i64, String)> = world
            .db
            .prepare("SELECT seq, at, ticket FROM plugin_pacing_sends")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let high_water = ledger::state(&world.db).unwrap().high_water;
        for (seq, row) in &self.ledger {
            assert!(
                rows.get(seq) == Some(row)
                    || row.0 <= high_water.max(world.moment.wall) - 24 * HOUR,
                "a reservation was given back"
            );
        }
        let once: BTreeSet<_> = world.arrived.iter().map(|(_, ticket)| ticket).collect();
        assert_eq!(once.len(), world.arrived.len(), "one went twice");
        // With the clock set back, a send counts at the latest time seen.
        for send in &world.arrived[self.arrived..] {
            assert!(
                rows.values()
                    .any(|(at, ticket)| *at >= send.0 && *ticket == send.1),
                "{send:?} was not counted"
            );
        }
        self.arrived = world.arrived.len();
        let reserved: Vec<_> = rows.values().cloned().collect();
        let pace = settings(&world.db).unwrap();
        for (index, seq) in rows.keys().enumerate() {
            if self.ledger.contains_key(seq) {
                continue;
            }
            let (at, ticket) = &reserved[index];
            let by: String = world
                .db
                .query_row(
                    "SELECT by FROM plugin_tickets WHERE id = ?1",
                    [ticket],
                    |row| row.get(0),
                )
                .unwrap();
            let unpaced: bool = world
                .db
                .query_row(
                    "SELECT plan IS NULL FROM plugin_pacing_plans WHERE ticket = ?1",
                    [ticket],
                    |row| row.get(0),
                )
                .unwrap();
            if unpaced {
                assert!(by == "api" || by.ends_with("unpaced"), "{by}");
                continue;
            }
            assert!(!by.ends_with("unpaced"));
            // Refused in the same step: what was in force then is gone.
            if stopped(&world.db).unwrap().is_some() {
                continue;
            }
            let before = &reserved[..index];
            let since = |window: i64| {
                before
                    .iter()
                    .filter(|(then, _)| *then > at - window)
                    .count()
            };
            if let Some((last, _)) = before.last() {
                assert!(at - last >= pace.pace.min_account_interval_ms as i64);
            }
            assert!(since(MINUTE) < pace.pace.per_minute as usize, "{by}");
            assert!(since(HOUR) < pace.pace.per_hour as usize, "{by}");
            if by.starts_with("batch") {
                assert!(*at < self::at("2026-01-02T12:00:00Z"), "after its deadline");
                let share = (pace.pace.per_hour as usize * 667 / 1000).max(1);
                assert!(since(HOUR) < share, "more than a batch's share");
            }
            if by.starts_with("batch") || by == "prepared" || by == "api" {
                let pacer = pace.pacer(settings::Rules::Whole, &world.moment.zone);
                let seed = ledger::state(&world.db).unwrap().seed.unwrap();
                assert_eq!(pacer.rest_at(*at, seed), None, "{by} while it rests");
            }
        }
        self.ledger.extend(rows);
    }
}

#[test]
fn nothing_goes_twice_uncounted_or_too_soon_whenever_parlo_ends() {
    const SEEDS: u64 = 12;
    let (mut sent, mut kills, mut stops) = (0, 0, 0);
    for seed in 1..=SEEDS {
        let mut storm = Storm::new(seed * 7_919);
        for _ in 0..250 {
            if storm.dice.below(12) == 0 {
                fuse::light(storm.dice.below(4));
            }
            let was_stopped = stopped(&storm.world.db).unwrap().is_some();
            let before = storm.world.reserved().len();
            let done = storm.act();
            if fuse::burnt() {
                kills += 1;
                storm.world.restart();
            } else {
                done.unwrap();
            }
            fuse::remove();
            if was_stopped {
                assert!(
                    storm.world.reserved().len() <= before,
                    "stopped, and one left"
                );
            }
            stops += u64::from(!was_stopped && stopped(&storm.world.db).unwrap().is_some());
            storm.check();
        }
        sent += storm.world.arrived.len() as u64;
    }
    // It did what it says.
    assert!(
        sent > 10 * SEEDS && kills > 4 * SEEDS && stops > SEEDS / 4,
        "{sent} {kills} {stops}"
    );
}
