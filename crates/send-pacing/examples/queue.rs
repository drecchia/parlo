//! A minimal host: one account's queue held in memory, a simulated clock,
//! and every send succeeding at once. Prints when each message would go.
//!
//! cargo run -p send-pacing --example queue

use send_pacing::{
    Clock, Config, Context, Draft, Outgoing, Pacer, Profile, Random, RestSeed, Sends, TimeZone,
};

/// A small deterministic generator; a real host would use its own RNG.
struct XorShift(u64);

impl Random for XorShift {
    fn between(&mut self, min: u32, max: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        let span = u64::from(max - min) + 1;
        min + (self.0 % span) as u32
    }
}

fn main() {
    let pacer = Pacer::new(Config::default(), TimeZone::UTC).expect("the defaults are valid");
    let mut rng = XorShift(0x5eed);
    // Drawn once per account, then stored with it: its speed and its rest
    // days (sleep and breaks on top of the quiet window).
    let profile = Profile::draw(pacer.config(), &mut rng);
    let seed = RestSeed::draw(&mut rng);

    let queue = [
        (
            "chat-a",
            Outgoing::Text("Hi! Your order left the warehouse this morning."),
        ),
        (
            "chat-b",
            Outgoing::Photo {
                caption: Some("The receipt"),
            },
        ),
        ("chat-a", Outgoing::Text("ok")),
        ("chat-c", Outgoing::Voice),
    ];
    // Stored by the host: every reservation, and the clock's mark.
    let mut sends: Vec<(i64, &str)> = Vec::new();
    let mut clock = Clock::new(0);
    // 2026-01-01T10:00:00Z, outside the default quiet window.
    let mut wall = 1_767_261_600_000;
    if let Some(rest) = pacer.rest_at(wall, seed) {
        println!("resting ({}) until {}", rest.kind.as_str(), rest.until);
    }

    for (chat, message) in queue {
        // This message became the head now: plan it once and keep the plan.
        let now = clock.now(wall).expect("the simulated clock only moves on");
        let mut context = Context::new();
        if chat == "chat-a" {
            context.add("Where is my order?");
        }
        let draft = Draft {
            message,
            context: &context,
            new_chat: !sends.iter().any(|(_, sent)| *sent == chat),
        };
        let plan = pacer.plan(pacer.start_at(now, seed), &draft, profile, &mut rng);

        // Each wake recomputes the schedule from what is stored.
        let account: Vec<i64> = sends.iter().map(|(at, _)| *at).collect();
        let last_in_chat = sends
            .iter()
            .rev()
            .find(|(_, sent)| *sent == chat)
            .map(|(at, _)| *at);
        let schedule = pacer.schedule(
            &plan,
            &Sends {
                account: &account,
                last_in_chat,
            },
            None,
            now,
            seed,
        );
        wall = schedule.at;
        // Due: reserve (atomically with "sending", in a real host), then send.
        sends.push((schedule.at, chat));
        println!(
            "{chat}: prepared in {:>6} ms of work, ready {:>7} ms and sent {:>7} ms after the start, held by {}",
            plan.work_ms(),
            schedule.prepared_at - 1_767_261_600_000,
            schedule.at - 1_767_261_600_000,
            schedule.blocked_by.as_str()
        );
    }
}
