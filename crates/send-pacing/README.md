# send-pacing

Pacing for a queue of outgoing messages: each message gets a preparation time
modelled from its content, then waits for hard limits that always win. No
burst of 50 messages at once, and no fixed "one every 5 seconds" cadence.

The crate is pure Rust with no IO: no clock, no randomness, no storage of its
own. The host passes the time, a random source and what it stored, and stores
what it gets back. Every decision can be reproduced in a test.

It models durations. It does not prove human behaviour, avoid detection,
or make anything compliant with a platform's terms, and it never shortens a
configured limit.

## The model

When a message becomes the head of its account's queue it starts preparing,
at once or at the end of the quiet window:

```text
read    = ceil(60000 × min(context_words, read_max_words) / reading_wpm)
think   = think_ms
reflect = min(reflect_max_ms, reflect_ms_per_word × max(0, words − reflect_free_words))
typing  = ceil(12000 × graphemes / typing_wpm)       # 5 graphemes = 1 word
correct = 0 without text, else correct_fixed_ms + ceil(60000 × words / reading_wpm)
media   = <kind>_prepare_ms                         # 0 for text
each    = ceil(base × profile × variation / 10^6)   # per mille factors
ready   = start + min(max_prepare_ms, sum)
```

Text is measured as given (no trimming or normalization): extended grapheme
clusters, and UAX #29 words that hold a letter or a digit (an ideograph is a
word; punctuation or an emoji alone is none). A photo or video costs its
preparation plus its caption; an audio file or voice message only its
preparation, never its length.

The `profile` is drawn once per account; the `variation` and a `jitter_ms`
once per message, in that order. Then the message may be sent at the latest
of:

| Limit | Ends at |
|---|---|
| `prepare` | `ready` |
| `account_interval` | last send of the account + `min_account_interval_ms` + `jitter_ms` |
| `chat_interval` | last send to the chat + `min_chat_interval_ms` |
| `no_history` | `ready` + `no_history_penalty_ms`, for a chat with no history |
| `quota_minute`, `quota_hour`, `quota_day` | the N-th most recent send + 60 s, 1 h or 24 h |
| `retry_backoff` | the retry time after a temporary failure |
| `quiet_window` | if the above falls in it: its end + `jitter_ms` |

Quotas are rolling windows. The quiet window is local wall time
(`quiet_start` inclusive, `quiet_end` exclusive, equal times turn it off);
times that do not exist or repeat at a daylight saving change resolve as
RFC 5545's "compatible". Limits are inclusive: a message is due exactly at the
time computed.

## Use

```toml
[dependencies]
send-pacing = { path = "crates/send-pacing", features = ["serde"] }
```

```rust
use send_pacing::{Clock, Config, Context, Draft, Outgoing, Pacer, Profile, Random, Sends, TimeZone};

let pacer = Pacer::new(config, TimeZone::system())?;     // refuses an invalid config, naming the field

// Once per account, stored:
let profile = Profile::draw(pacer.config(), &mut rng);

// When a message becomes the head, once, stored with the message:
let mut context = Context::new();
for text in unseen_received_texts { context.add(text); }   // then mark them seen, in the same transaction
let start = pacer.start_at(now);
let plan = pacer.plan(start, &Draft { message: Outgoing::Text(&body), context: &context, new_chat }, profile, &mut rng);

// On every wake, and again right before reserving:
let schedule = pacer.schedule(&plan, &Sends { account: &recent_sends, last_in_chat }, retry_at);
if schedule.is_due(now) {
    // In one transaction: record the send at `now`, mark the message sending, count the attempt.
    // Then send it.
} else {
    // Wake at `schedule.at`. `schedule.blocked_by` says why.
}

// After a temporary failure:
match pacer.retry_at(attempts, now) { Some(at) => { /* queued again until `at` */ } None => { /* failed: retries exhausted */ } }
```

`Clock` turns the wall clock into the scheduler's time: it returns `None`
while the wall clock is behind the latest time it showed, so a clock set back
shortens nothing. Store `clock.high_water()` with every state change and
resume with `Clock::new(stored)`.

`examples/queue.rs` is a whole host in 60 lines:
`cargo run -p send-pacing --example queue`.

### What the host owns

- One FIFO queue per account; only the head prepares and sends; the next
  message starts preparing when the previous one is finished (sent, failed or
  cancelled), never earlier, so no credit builds up while the queue is idle.
- Storage of the profile, each message's `Plan`, the account's sends
  (reservations, never given back, kept at least 24 hours), the retry time,
  the attempts, and the clock's mark.
- The atomic "reserve, then send" step, a fresh `schedule` right before it,
  and the connection check (offline: wait, spend nothing).
- Which received messages are context, each counted once ever.
- Which failures are temporary. A failure after the message may have left is
  not retried.

## Configuration

`Config::default()` holds the defaults below; `Config::validate` (and
`Pacer::new`) refuse the whole configuration when any field is invalid and
name the first one. `Config::repaired` replaces each invalid field of a
stored configuration with its default and returns the names it replaced. With
the `serde` feature a missing field takes its default, and times are `"HH:MM"`.

| Field | Default | Valid |
|---|---|---|
| `reading_wpm` / `typing_wpm` | 200 / 40 | 50..=1000 / 10..=200 |
| `think_ms` | 2000 | 0..=60000 |
| `reflect_free_words` / `reflect_ms_per_word` / `reflect_max_ms` | 15 / 150 / 8000 | 0..=1000 / 0..=2000 / 0..=120000 |
| `correct_fixed_ms` | 1000 | 0..=60000 |
| `photo_prepare_ms` / `video_prepare_ms` / `audio_prepare_ms` / `voice_prepare_ms` | 4000 / 6000 / 4000 / 4000 | 0..=300000 each |
| `profile_min` / `profile_max` (‰) | 900 / 1100 | 500..=2000, min ≤ max |
| `variation_min` / `variation_max` (‰) | 850 / 1150 | 500..=2000, min ≤ max |
| `max_prepare_ms` | 600000 | 1000..=3600000 |
| `read_max_words` / `context_max_age_s` | 500 / 86400 | 0..=10000 / 0..=604800 |
| `min_account_interval_ms` / `account_jitter_ms` | 15000 / 10000 | 1000..=3600000 / 0..=600000 |
| `min_chat_interval_ms` / `no_history_penalty_ms` | 60000 / 120000 | 0..=86400000 each |
| `per_minute` / `per_hour` / `per_day` | 3 / 30 / 200 | ≥ 1, minute ≤ hour ≤ day |
| `quiet_start` / `quiet_end` | 22:00 / 08:00 | 00:00..=23:59 |
| `max_attempts` / `backoff_first_ms` / `backoff_max_ms` | 5 / 30000 / 900000 | 1..=10 / 1000..=3600000, first ≤ max |

The defaults are starting hypotheses, not measurements of a "normal" person.

## Reusing it elsewhere

The crate depends only on `jiff` (the quiet window's time zone, re-exported
as `send_pacing::TimeZone`) and `unicode-segmentation`, plus `serde` behind
its feature. Nothing in it knows about Parlo, WhatsApp, SQLite or a UI. To
use it in another project:

1. Copy `crates/send-pacing/` into that project (or into a repository of its
   own) and depend on it by path. Its tests and example come with it:
   `cargo test --all-features` inside the folder runs them.
2. Implement `Random` over your RNG (`rand::random_range(min..=max)`, for
   one), store what the host loop above stores, and call it from your queue.
3. To publish it, remove `publish = false` from its `Cargo.toml` and give it
   a version of its own.

Parlo uses it from `src/backend/worker/http_queue/` (see
`docs/HTTP_API_PACING.md`).

## Tests

`tests/contract.rs` checks the documented behaviour through the public
interface only, with fixed clocks and draws: the worked example
(81 621 ms, sent at 14:01:30-03:00, held by the hourly quota), 50 short texts
(sends at +2 984 ms, then 15 s, 15 s, 30 s in turn; the 31st at +3 602 984 ms),
every limit to the millisecond, daylight saving changes, retries, the clock,
media, and refused configurations.
