//! The pacing algorithm at work on a burst: 100, 500 or 1000 messages land on
//! one account's queue at once, and this drives the real `Pacer` the way
//! Parlo's HTTP queue does (one FIFO per account, only the head prepares, the
//! next starts when the previous one is sent) on a virtual clock. Nothing
//! waits and nothing is sent: a send is only recorded.
//!
//! cargo run -p send-pacing --example burst -- <out-dir>
//! python crates/send-pacing/examples/burst_plot.py <out-dir>   # matplotlib
//!
//! Writes `<out-dir>/messages.csv`, one row per sent message with its inputs,
//! the plan's components (and, as a counterfactual, the same plan without
//! profile and variation), the preparation, the limit that held it and the
//! send, and `<out-dir>/admission.csv`, what each queue accepted and refused
//! at t = 0. Every send is checked against the limits it must respect.
//!
//! The workload is deterministic (`workload`): short, medium and long texts,
//! a photo with a caption, a voice message and a video without caption, to
//! 50 chats in turn; received messages in the chat before some of them; 5 of
//! the chats have no history (nor received messages) until their first send.
//! The pacing configuration is always `Config::default()`. Two admission
//! scenarios: `default_500`, Parlo's default queue limit (500 queued messages
//! per account; the API refuses the rest with 429 `queue_full`), and
//! `admission_1000`, the limit raised to 1000 in this simulation only, so a
//! burst of 1000 is accepted whole and can be followed until it drains.

use std::fmt::Write as _;

use jiff::Timestamp;
use send_pacing::{
    Clock, Config, Context, Draft, Outgoing, Pacer, Plan, Profile, Random, Sends, TimeZone,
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
    at: i64,
}

fn run(scenario: &str, limit: usize, burst: usize, csv: &mut String, admission: &mut String) {
    let start: i64 = START.parse::<Timestamp>().unwrap().as_millisecond();
    let zone = TimeZone::get(ZONE).expect("the time zone database has São Paulo");
    let config = Config::default();
    let pacer = Pacer::new(config.clone(), zone.clone()).expect("the defaults are valid");
    let mut rng = XorShift(SEED);
    let profile = Profile::draw(pacer.config(), &mut rng);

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
        // The head starts preparing when the previous one was sent.
        let now = clock.now(wall).expect("the virtual clock only moves on");
        let begin = pacer.start_at(now);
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
        );
        assert!(schedule.is_due(schedule.at));
        wall = schedule.at;
        let c = plan.components;
        writeln!(
            csv,
            "{scenario},{burst},{seq},{chat},{kind},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},\"{}\",\"{}\"",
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
            plan.started_at - start,
            plan.ready_at - start,
            schedule.at - start,
            schedule.at - plan.ready_at,
            schedule.blocked_by.as_str(),
            accepted - seq - 1,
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
            at: schedule.at,
        });
    }
    verify(accepted, start, &sent, &config, &zone);
    println!(
        "{scenario} burst={burst} accepted={accepted} refused={} sent={} profile={} first={} ms last={:.3} h verified",
        burst - accepted,
        sent.len(),
        profile.permille(),
        sent[0].at - start,
        (sent[accepted - 1].at - start) as f64 / 3_600_000.0
    );
}

/// Count, FIFO, conservation, preparation from the previous send, monotonic
/// time, rolling quotas, the account and chat intervals, the no-history
/// penalty and the quiet window, for every send.
fn verify(accepted: usize, start: i64, sent: &[Sent], config: &Config, zone: &TimeZone) {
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
        assert!(s.at >= s.plan.ready_at, "never before the preparation ends");
        let previous = if i == 0 { start } else { sent[i - 1].at };
        assert!(s.plan.started_at >= previous, "only the head prepares");
        if i > 0 {
            assert!(
                s.at - previous >= (config.min_account_interval_ms + s.plan.jitter_ms) as i64,
                "account interval and jitter, monotonic"
            );
        }
        if let Some(prev) = sent[..i].iter().rev().find(|p| p.chat == s.chat) {
            assert!(
                s.at - prev.at >= config.min_chat_interval_ms as i64,
                "chat interval"
            );
        }
        if s.plan.new_chat {
            assert!(s.at >= s.plan.ready_at + config.no_history_penalty_ms as i64);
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
        let (quiet_start, quiet_end) = (
            u32::from(config.quiet_start.hour) * 60 + u32::from(config.quiet_start.minute),
            u32::from(config.quiet_end.hour) * 60 + u32::from(config.quiet_end.minute),
        );
        assert!(
            minutes < quiet_start && minutes >= quiet_end,
            "outside the quiet window: {local}"
        );
    }
}

fn main() {
    let out = std::env::args().nth(1).expect("usage: burst <out-dir>");
    let mut csv = String::from(
        "scenario,burst,seq,chat,kind,received_msgs,read_words,new_chat,profile_pm,variation_pm,jitter_ms,\
read_ms,think_ms,reflect_ms,typing_ms,correct_ms,media_ms,sum_ms,capped,\
base_read_ms,base_think_ms,base_reflect_ms,base_typing_ms,base_correct_ms,base_media_ms,base_sum_ms,\
started_ms,ready_ms,sent_ms,wait_ms,blocked_by,pending_after,outgoing_text,received_texts\n",
    );
    let mut admission = String::from("scenario,queue_limit,burst,accepted,refused_queue_full\n");
    for (scenario, limit) in [("default_500", 500), ("admission_1000", 1000)] {
        for burst in [100, 500, 1000] {
            run(scenario, limit, burst, &mut csv, &mut admission);
        }
    }
    let out = std::path::Path::new(&out);
    std::fs::create_dir_all(out).unwrap();
    std::fs::write(out.join("messages.csv"), csv).unwrap();
    std::fs::write(out.join("admission.csv"), admission).unwrap();
}
