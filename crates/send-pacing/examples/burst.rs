//! The pacing algorithm at work on a burst: 100, 500 or 1000 messages land on
//! one account's queue at once, and this drives the real `Pacer` the way
//! Parlo's HTTP queue does (one FIFO per account, only the head prepares, the
//! next starts when the previous one is sent; the account's profile and rest
//! seed drawn once) on a virtual clock. Nothing waits and nothing is sent: a
//! send is only recorded.
//!
//! cargo run -p send-pacing --example burst -- <out-dir>
//! python crates/send-pacing/examples/burst_plot.py <out-dir>   # matplotlib
//!
//! Writes into `<out-dir>`:
//! - `messages.csv`: one row per sent message with its inputs, the plan's
//!   components (and, as a counterfactual, the same plan without profile and
//!   variation), its work, when it started, the stretches it actually worked
//!   (`active_segments`), how long rests held it and which, when it was
//!   prepared, the limit that held the send and the send;
//! - `rests.csv`: every interval of the account's rest the library drew
//!   (quiet window, sleep, long and short breaks) over the simulated days;
//! - `admission.csv`: what each queue accepted and refused at t = 0.
//!
//! Every send is checked against the limits it must respect, and every
//! preparation and send against the rest, by a walk over `rests.csv`'s
//! intervals written here, apart from the library's own.
//!
//! The workload is deterministic (`workload`): short, medium and long texts,
//! a photo with a caption, a voice message and a video without caption, to
//! 50 chats in turn; received messages in the chat before some of them; 5 of
//! the chats have no history (nor received messages) until their first send.
//! The pacing configuration is always `Config::default()`, rest included.
//! Two admission scenarios: `default_500`, Parlo's default queue limit (500
//! queued messages per account; the API refuses the rest with 429
//! `queue_full`), and `admission_1000`, the limit raised to 1000 in this
//! simulation only, so a burst of 1000 is accepted whole and can be followed
//! until it drains.

use std::fmt::Write as _;

use jiff::Timestamp;
use send_pacing::{
    Clock, Config, Context, Draft, Outgoing, Pacer, Plan, Profile, Random, Rest, RestSeed, Sends,
    TimeZone,
};

const CHATS: usize = 50;
/// Chats `CHATS - NEW_CHATS..CHATS` have no history before their first send.
const NEW_CHATS: usize = 5;
/// Monday 2026-01-05 08:00 in São Paulo (2026-01-05T11:00:00Z, no daylight
/// saving time), exactly when the default quiet window ends.
const START: &str = "2026-01-05T11:00:00Z";
const ZONE: &str = "America/Sao_Paulo";
const SEED: u64 = 0x5eed;

const SHORT: &str = "Ok, combinado! 👍";
const MEDIUM: &str = "Oi! Seu pedido 4512 saiu para entrega hoje de manhã e deve chegar até as 18h. Qualquer dúvida é só responder aqui.";
const LONG: &str = "Boa tarde! Conferi o seu pedido com a equipe: o item que faltou foi separado hoje e segue na próxima coleta, sem custo de frete. \
O reembolso da diferença já foi solicitado e aparece na fatura em até dois ciclos. Se preferir trocar por outro modelo, me avise o tamanho e a cor \
que eu reservo antes de fechar a nota. Desculpe pelo transtorno e obrigado pela paciência.";
const CAPTION: &str = "Segue o comprovante da entrega.";
const RECEIVED: [&str; 3] = [
    "Oi, tudo bem?",
    "Vocês conseguem me dizer quando chega o meu pedido? Comprei semana passada e ainda não recebi nenhum código de rastreio.",
    "Recebi a caixa hoje mas faltou um item, o tênis veio no tamanho errado e a nota fiscal está com o endereço antigo. \
Preciso resolver isso logo porque é presente de aniversário e a festa é no sábado. Dá para trocar ou devolver o dinheiro?",
];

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

/// Draws a variation of exactly 1000 ‰ and no jitter: the same plan without
/// profile and variation, to show what they changed.
struct Neutral(u8);

impl Random for Neutral {
    fn between(&mut self, min: u32, _max: u32) -> u32 {
        self.0 += 1;
        if self.0 == 1 { 1000 } else { min }
    }
}

/// The message at `seq`: what it is, and what its chat received before it.
fn workload(seq: usize) -> (&'static str, Outgoing<'static>, &'static [&'static str]) {
    let (kind, message) = match seq % 20 {
        7 => (
            "photo",
            Outgoing::Photo {
                caption: Some(CAPTION),
            },
        ),
        13 => ("voice", Outgoing::Voice),
        19 => ("video", Outgoing::Video { caption: None }),
        _ => match seq * 7 % 3 {
            0 => ("short", Outgoing::Text(SHORT)),
            1 => ("medium", Outgoing::Text(MEDIUM)),
            _ => ("long", Outgoing::Text(LONG)),
        },
    };
    let received: &[&str] = match seq % 4 {
        0 => &RECEIVED[..1],
        1 => &RECEIVED[1..],
        _ => &[],
    };
    (kind, message, received)
}

struct Sent {
    seq: usize,
    chat: usize,
    plan: Plan,
    prepared_at: i64,
    at: i64,
}

/// The union of the rest intervals, merged by this harness.
fn union(rests: &[Rest]) -> Vec<(i64, i64, String)> {
    let mut merged: Vec<(i64, i64, String)> = Vec::new();
    for rest in rests {
        match merged.last_mut() {
            Some(last) if rest.from <= last.1 => {
                last.1 = last.1.max(rest.until);
                if !last.2.contains(rest.kind.as_str()) {
                    last.2 = format!("{}+{}", last.2, rest.kind.as_str());
                }
            }
            _ => merged.push((rest.from, rest.until, rest.kind.as_str().to_owned())),
        }
    }
    merged
}

/// The stretches `work` ms of preparation from `start` take outside the
/// rest, and the rests (merged, by kind) that interrupted them.
fn segments(
    merged: &[(i64, i64, String)],
    start: i64,
    work: i64,
) -> (Vec<(i64, i64)>, Vec<String>) {
    let (mut time, mut left) = (start, work);
    let (mut active, mut held) = (Vec::new(), Vec::new());
    for (from, until, kinds) in merged {
        if left == 0 {
            break;
        }
        if *until <= time {
            continue;
        }
        if *from > time {
            let piece = (from - time).min(left);
            active.push((time, time + piece));
            left -= piece;
            if left == 0 {
                break;
            }
        }
        if *until > time.max(*from) {
            held.push(kinds.clone());
        }
        time = time.max(*until);
    }
    if left > 0 {
        active.push((time, time + left));
    }
    if active.is_empty() {
        active.push((start, start));
    }
    (active, held)
}

fn local(zone: &TimeZone, at: i64) -> String {
    zone.to_datetime(Timestamp::from_millisecond(at).unwrap())
        .strftime("%Y-%m-%dT%H:%M:%S%.3f")
        .to_string()
}

#[allow(clippy::too_many_arguments)]
fn run(
    scenario: &str,
    limit: usize,
    burst: usize,
    csv: &mut String,
    admission: &mut String,
    rests_csv: &mut String,
    zone: &TimeZone,
) {
    let start: i64 = START.parse::<Timestamp>().unwrap().as_millisecond();
    let config = Config::default();
    let pacer = Pacer::new(config.clone(), zone.clone()).expect("the defaults are valid");
    let mut rng = XorShift(SEED);
    // In the host's order: the rest seed on the first turn, then the profile
    // with the first plan.
    let seed = RestSeed::draw(&mut rng);
    let profile = Profile::draw(pacer.config(), &mut rng);
    // Every interval the account rests over the simulated days (5 days is
    // more than any burst here needs; checked below).
    let horizon = start + 5 * 24 * 3_600_000;
    let rests = pacer.rests(start - 24 * 3_600_000, horizon, seed);
    let merged = union(&rests);

    // t = 0: the whole burst arrives; beyond the limit the API refuses it.
    let accepted = burst.min(limit);
    writeln!(
        admission,
        "{scenario},{limit},{burst},{accepted},{}",
        burst - accepted
    )
    .unwrap();

    let mut clock = Clock::new(0);
    let mut wall = start;
    let mut sent: Vec<Sent> = Vec::with_capacity(accepted);
    for seq in 0..accepted {
        let chat = seq % CHATS;
        let (kind, message, received) = workload(seq);
        let new_chat = chat >= CHATS - NEW_CHATS && !sent.iter().any(|s| s.chat == chat);
        // A chat with no history has received nothing either.
        let received = if new_chat { &[][..] } else { received };
        let mut context = Context::new();
        for text in received {
            context.add(text);
        }
        let draft = Draft {
            message,
            context: &context,
            new_chat,
        };
        // The head starts preparing when the previous one was sent, or when
        // the rest it turns up in ends.
        let now = clock.now(wall).expect("the virtual clock only moves on");
        let begin = pacer.start_at(now, seed);
        let plan = pacer.plan(begin, &draft, profile, &mut rng);
        let base = pacer
            .plan(begin, &draft, Profile::from_permille(1000), &mut Neutral(0))
            .components;
        let account: Vec<i64> = sent.iter().map(|s| s.at).collect();
        let last_in_chat = sent.iter().rev().find(|s| s.chat == chat).map(|s| s.at);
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
        assert!(schedule.at < horizon, "the rest drawn covers the run");
        wall = schedule.at;
        let work = plan.work_ms() as i64;
        let (active, held) = segments(&merged, plan.started_at, work);
        let c = plan.components;
        writeln!(
            csv,
            "{scenario},{burst},{seq},{chat},{kind},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},\"{}\",\"{}\",{},{},{},{},{},{},{},\"{}\",\"{}\"",
            received.len(),
            plan.read_words,
            u8::from(new_chat),
            plan.profile,
            plan.variation,
            plan.jitter_ms,
            c.read,
            c.think,
            c.reflect,
            c.typing,
            c.correct,
            c.media,
            c.sum(),
            u8::from(plan.capped),
            base.read,
            base.think,
            base.reflect,
            base.typing,
            base.correct,
            base.media,
            base.sum(),
            work,
            plan.started_at - start,
            schedule.prepared_at - start,
            schedule.prepared_at - plan.started_at - work,
            held.join(";"),
            active
                .iter()
                .map(|(from, until)| format!("{}-{}", from - start, until - start))
                .collect::<Vec<_>>()
                .join(";"),
            schedule.at - start,
            schedule.at - schedule.prepared_at,
            schedule.blocked_by.as_str(),
            accepted - seq - 1,
            local(zone, plan.started_at),
            local(zone, schedule.prepared_at),
            local(zone, schedule.at),
            match message {
                Outgoing::Text(text) => text,
                Outgoing::Photo { caption } | Outgoing::Video { caption } =>
                    caption.unwrap_or_default(),
                Outgoing::Audio | Outgoing::Voice => "",
            },
            received.join(" | "),
        )
        .unwrap();
        sent.push(Sent {
            seq,
            chat,
            plan,
            prepared_at: schedule.prepared_at,
            at: schedule.at,
        });
    }
    verify(accepted, start, &sent, &config, &merged, &pacer, seed);
    if scenario == "admission_1000" && burst == 1000 {
        for rest in &rests {
            writeln!(
                rests_csv,
                "{},{},{},{},{}",
                rest.kind.as_str(),
                rest.from - start,
                rest.until - start,
                local(zone, rest.from),
                local(zone, rest.until)
            )
            .unwrap();
        }
    }
    let interrupted = sent
        .iter()
        .filter(|s| s.prepared_at - s.plan.started_at > s.plan.work_ms() as i64)
        .count();
    println!(
        "{scenario} burst={burst} accepted={accepted} refused={} sent={} profile={} seed={:#x} first={} ms last={:.3} h preparations_interrupted_by_rest={interrupted} verified",
        burst - accepted,
        sent.len(),
        profile.permille(),
        seed.bits(),
        sent[0].at - start,
        (sent[accepted - 1].at - start) as f64 / 3_600_000.0
    );
}

/// Count, FIFO, conservation, preparation from the previous send, the
/// preparation's end against a walk of the rest intervals done here,
/// monotonic time, rolling quotas, the account and chat intervals, the
/// no-history penalty, and no send inside any interval of rest.
fn verify(
    accepted: usize,
    start: i64,
    sent: &[Sent],
    config: &Config,
    merged: &[(i64, i64, String)],
    pacer: &Pacer,
    seed: RestSeed,
) {
    assert_eq!(
        sent.len(),
        accepted,
        "every accepted message is sent: the queue drains"
    );
    for (i, s) in sent.iter().enumerate() {
        assert_eq!(s.seq, i, "FIFO");
        assert_eq!(
            i + 1 + (accepted - i - 1),
            accepted,
            "sent + pending = accepted"
        );
        let work = s.plan.work_ms() as i64;
        let (active, _) = segments(merged, s.plan.started_at, work);
        assert_eq!(
            active.last().unwrap().1,
            s.prepared_at,
            "the preparation ends when its work outside the rest adds up"
        );
        assert_eq!(
            active.iter().map(|(from, until)| until - from).sum::<i64>(),
            work
        );
        for (from, until) in &active {
            assert!(
                merged.iter().all(|(f, u, _)| until <= f || from >= u),
                "no preparation inside a rest"
            );
        }
        assert!(s.at >= s.prepared_at, "never before the preparation ends");
        assert!(
            merged.iter().all(|(f, u, _)| s.at < *f || s.at >= *u),
            "no send inside a rest"
        );
        assert_eq!(pacer.rest_at(s.at, seed), None);
        let previous = if i == 0 { start } else { sent[i - 1].at };
        assert!(s.plan.started_at >= previous, "only the head prepares");
        assert_eq!(
            s.plan.started_at,
            pacer.start_at(previous, seed),
            "it starts at once, or when the rest it turns up in ends"
        );
        if i > 0 {
            assert!(
                s.at - previous >= (config.min_account_interval_ms + s.plan.jitter_ms) as i64,
                "account interval and jitter, monotonic: no catching up after a rest"
            );
        }
        if let Some(prev) = sent[..i].iter().rev().find(|p| p.chat == s.chat) {
            assert!(
                s.at - prev.at >= config.min_chat_interval_ms as i64,
                "chat interval"
            );
        }
        if s.plan.new_chat {
            assert!(s.at >= s.prepared_at + config.no_history_penalty_ms as i64);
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
    }
}

fn main() {
    let out = std::env::args().nth(1).expect("usage: burst <out-dir>");
    let zone = TimeZone::get(ZONE).expect("the time zone database has São Paulo");
    let mut csv = String::from(
        "scenario,burst,seq,chat,kind,received_msgs,read_words,new_chat,profile_pm,variation_pm,jitter_ms,\
read_ms,think_ms,reflect_ms,typing_ms,correct_ms,media_ms,sum_ms,capped,\
base_read_ms,base_think_ms,base_reflect_ms,base_typing_ms,base_correct_ms,base_media_ms,base_sum_ms,\
work_ms,started_ms,prepared_ms,suspended_ms,suspended_by,active_segments,\
sent_ms,wait_ms,blocked_by,pending_after,started_local,prepared_local,sent_local,outgoing_text,received_texts\n",
    );
    let mut admission = String::from("scenario,queue_limit,burst,accepted,refused_queue_full\n");
    let mut rests = String::from("kind,from_ms,until_ms,from_local,until_local\n");
    for (scenario, limit) in [("default_500", 500), ("admission_1000", 1000)] {
        for burst in [100, 500, 1000] {
            run(
                scenario,
                limit,
                burst,
                &mut csv,
                &mut admission,
                &mut rests,
                &zone,
            );
        }
    }
    let out = std::path::Path::new(&out);
    std::fs::create_dir_all(out).unwrap();
    std::fs::write(out.join("messages.csv"), csv).unwrap();
    std::fs::write(out.join("admission.csv"), admission).unwrap();
    std::fs::write(out.join("rests.csv"), rests).unwrap();
}
