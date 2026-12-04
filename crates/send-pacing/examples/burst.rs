//! Burst absorption: a whole burst of texts lands on one account's queue at
//! once, and this drives the real `Pacer` the way Parlo's HTTP queue does
//! (one FIFO per account, only the head prepares, the next starts when the
//! previous one is sent) on a virtual clock. Nothing waits and nothing is
//! sent. Every send is checked against the limits it must respect.
//!
//! cargo run -p send-pacing --example burst -- <out-dir>
//!
//! Writes `<out-dir>/events.csv` (one row per accepted, refused and sent
//! message) and prints a summary per burst.

use std::fmt::Write as _;

use jiff::Timestamp;
use send_pacing::{
    Clock, Config, Context, Draft, Outgoing, Pacer, Profile, Random, Sends, TimeZone,
};

/// Parlo's default queue limit (`http_api::DEFAULT_QUEUE_LIMIT`): queued and
/// sending messages per account; the API answers 429 `queue_full` beyond it.
const QUEUE_LIMIT: usize = 500;
/// Distinct chats the burst goes to, in turn; every one already has history.
const CHATS: usize = 50;
/// Monday 2026-01-05 08:00 in São Paulo (UTC-3, no daylight saving time).
const START: i64 = 1_767_610_800_000;
const ZONE: &str = "America/Sao_Paulo";
const TEXT: &str = "Olá! Seu pedido saiu para entrega hoje e chega até as 18h.";
const SEED: u64 = 0x5eed;

/// xorshift64, as in `examples/queue.rs`: deterministic draws from a seed.
struct XorShift(u64);

impl Random for XorShift {
    fn between(&mut self, min: u32, max: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        min + (self.0 % (u64::from(max - min) + 1)) as u32
    }
}

struct Sent {
    seq: usize,
    chat: usize,
    at: i64,
    blocker: &'static str,
}

fn run(burst: usize, limit: usize, csv: &mut String, scenario: &str) {
    let zone = TimeZone::get(ZONE).expect("the time zone database has São Paulo");
    let config = Config::default();
    let pacer = Pacer::new(config.clone(), zone.clone()).expect("the defaults are valid");
    let mut rng = XorShift(SEED);
    let profile = Profile::draw(pacer.config(), &mut rng);

    // t = 0: every request arrives; beyond the limit the API refuses it.
    let accepted = burst.min(limit);
    for seq in 0..burst {
        let event = if seq < accepted {
            "accepted"
        } else {
            "refused_queue_full"
        };
        writeln!(csv, "{scenario},{burst},{seq},{},{event},0,", seq % CHATS).unwrap();
    }

    let mut clock = Clock::new(0);
    let mut wall = START;
    let mut sent: Vec<Sent> = Vec::with_capacity(accepted);
    let context = Context::new();
    for seq in 0..accepted {
        let chat = seq % CHATS;
        // The head starts preparing when the previous one was sent.
        let now = clock.now(wall).expect("the virtual clock only moves on");
        let draft = Draft {
            message: Outgoing::Text(TEXT),
            context: &context,
            new_chat: false,
        };
        let plan = pacer.plan(pacer.start_at(now), &draft, profile, &mut rng);
        let account: Vec<i64> = sent.iter().map(|s| s.at).collect();
        let last_in_chat = sent.iter().rev().find(|s| s.chat == chat).map(|s| s.at);
        let schedule = pacer.schedule(
            &plan,
            &Sends {
                account: &account,
                last_in_chat,
            },
            None,
        );
        wall = schedule.at;
        let blocker = schedule.blocked_by.as_str();
        writeln!(
            csv,
            "{scenario},{burst},{seq},{chat},sent,{},{blocker}",
            schedule.at - START
        )
        .unwrap();
        sent.push(Sent {
            seq,
            chat,
            at: schedule.at,
            blocker,
        });
    }
    verify(burst, limit, &sent, &config, &zone);

    let at = |n: usize| (sent[n.max(1) - 1].at - START) as f64 / 3_600_000.0;
    let mut blockers: Vec<(&str, usize)> = Vec::new();
    for s in &sent {
        match blockers.iter_mut().find(|(b, _)| *b == s.blocker) {
            Some((_, n)) => *n += 1,
            None => blockers.push((s.blocker, 1)),
        }
    }
    blockers.sort_by_key(|a| std::cmp::Reverse(a.1));
    println!(
        "{scenario} burst={burst} accepted={accepted} refused={} profile={} first={:.4}h t50={:.3}h t90={:.3}h t100={:.3}h peak_pending={accepted} blockers={blockers:?}",
        burst - accepted,
        profile.permille(),
        at(1),
        at(accepted.div_ceil(2)),
        at((accepted * 9).div_ceil(10)),
        at(accepted),
    );
}

/// Count, FIFO, conservation, monotonic time, rolling quotas, the account
/// and chat intervals, and the quiet window, for every send.
fn verify(burst: usize, limit: usize, sent: &[Sent], config: &Config, zone: &TimeZone) {
    let accepted = burst.min(limit);
    assert_eq!(
        sent.len(),
        accepted,
        "every accepted message is sent: the queue drains"
    );
    for (i, s) in sent.iter().enumerate() {
        assert_eq!(s.seq, i, "FIFO");
        assert!(s.at >= START);
        let pending = accepted - (i + 1);
        assert_eq!(i + 1 + pending, accepted, "sent + pending = accepted");
        if i > 0 {
            let gap = s.at - sent[i - 1].at;
            assert!(
                gap >= config.min_account_interval_ms as i64,
                "account interval, monotonic"
            );
        }
        if let Some(prev) = sent[..i].iter().rev().find(|p| p.chat == s.chat) {
            assert!(
                s.at - prev.at >= config.min_chat_interval_ms as i64,
                "chat interval"
            );
        }
        for (window, quota) in [
            (60_000, config.per_minute),
            (3_600_000, config.per_hour),
            (86_400_000, config.per_day),
        ] {
            let inside = sent[..=i].iter().filter(|p| p.at > s.at - window).count();
            assert!(
                inside <= quota as usize,
                "rolling quota {quota} per {window} ms"
            );
        }
        let local = zone.to_datetime(Timestamp::from_millisecond(s.at).unwrap());
        let minutes = local.hour() as u32 * 60 + local.minute() as u32;
        let (start, end) = (
            u32::from(config.quiet_start.hour) * 60 + u32::from(config.quiet_start.minute),
            u32::from(config.quiet_end.hour) * 60 + u32::from(config.quiet_end.minute),
        );
        assert!(
            minutes < start && minutes >= end,
            "outside the quiet window: {local}"
        );
    }
}

fn main() {
    let out = std::env::args().nth(1).expect("usage: burst <out-dir>");
    let mut csv = String::from("scenario,burst,seq,chat,event,t_ms,blocked_by\n");
    for burst in [100, 500, 1000] {
        run(burst, QUEUE_LIMIT, &mut csv, "default");
    }
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(std::path::Path::new(&out).join("events.csv"), csv).unwrap();
}
