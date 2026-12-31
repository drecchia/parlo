# send-pacing

Pacing for a queue of outgoing messages: each message gets a preparation time
modelled from its content, then waits for hard limits that always win, and
nothing prepares or goes while the account rests (a quiet window, and a daily
sleep and breaks). No burst of 50 messages at once, and no fixed "one every 5
seconds" cadence.

The crate is pure Rust with no IO: no clock, no randomness, no storage of its
own. The host passes the time, a random source and what it stored, and stores
what it gets back. Every decision can be reproduced in a test.

It models durations. It does not prove human behaviour, avoid detection,
or make anything compliant with a platform's terms, and it never shortens a
configured limit.

## The model

When a message becomes the head of its account's queue it starts preparing,
at once or at the end of the rest it falls in:

```text
read    = ceil(60000 × min(context_words, read_max_words) / reading_wpm)
think   = think_ms
reflect = min(reflect_max_ms, reflect_ms_per_word × max(0, words − reflect_free_words))
typing  = ceil(12000 × graphemes / typing_wpm)       # 5 graphemes = 1 word
correct = 0 without text, else correct_fixed_ms + ceil(60000 × words / reading_wpm)
media   = <kind>_prepare_ms                         # 0 for text
each    = ceil(base × profile × variation / 10^6)   # per mille factors
work    = min(max_prepare_ms, sum)
ready   = the instant `work` ms of time outside the rest have passed since start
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
| `prepare` | `ready` (`Schedule::prepared_at`) |
| `account_interval` | last send of the account + `min_account_interval_ms` + `jitter_ms` |
| `chat_interval` | last send to the chat + `min_chat_interval_ms` |
| `no_history` | `ready` + `no_history_penalty_ms`, for a chat with no history |
| `quota_minute`, `quota_hour`, `quota_day` | the N-th most recent send + 60 s, 1 h or 24 h |
| `retry_backoff` | the retry time after a temporary failure |
| rest (`quiet_window`, `sleep`, `long_break`, `short_break`) | if the above falls in it: its end + `jitter_ms` (or its end, when that lands in the next rest) |

Quotas are rolling windows. The quiet window is local wall time
(`quiet_start` inclusive, `quiet_end` exclusive, equal times turn it off);
times that do not exist or repeat at a daylight saving change resolve as
RFC 5545's "compatible". Limits are inclusive: a message is due exactly at the
time computed.

### Hours by day

The quiet window holds every day until a day has sending hours of its own:
`saturday` and `sunday` take `"09:00-13:00"`, `"all_day"` (no limit by hour)
or `"closed"` (nothing is sent on that date), and `weekdays_closed` closes
Monday to Friday, whose hours stay the quiet window's. Hours whose end is not
after their start run into the next day, up to its midnight when that day is
closed. A host changes them with `Config::set_hours`, which leaves the other
days as they were, and asks `Pacer::hours_at` when the hours of a moment end.

### Rest

The account rests in the union of the quiet window and each day's own rest:

- **sleep**: from `sleep_start` ± `sleep_start_spread_ms`, lasting `sleep_ms`
  ± `sleep_spread_ms`, within 6 to 10 h (a `sleep_start` before noon is the
  next morning's);
- **short breaks**: `short_breaks_per_block` per `short_break_block_ms` of
  waking time counted from the wake (the end of the night before, merged
  with the quiet window it touches), one per equal slot of a block, at least
  `short_break_gap_ms` apart, `short_break_min_ms..=short_break_max_ms` long;
  a shorter last block gets its share rounded down;
- **long breaks**: in the first 15 waking hours from the wake (a day never
  has more than 18), one starting in `lunch_from..=lunch_to` every day, one
  in `dinner_from..=dinner_to` on `second_long_break_permille` days in 1000
  (a window outside those hours gives way to their middle or last third),
  `long_break_min_ms..=long_break_max_ms` long.

Lengths are the mean of two uniform draws (they favour the middle, never
leave the range); start times in a slot or a meal window are uniform. A day
is derived from a [`RestSeed`] drawn once per account and the local date, by
SplitMix64, apart from the messages' draws: nothing the queue does redraws a
day, and nothing is stored but the seed. Overlapping or touching intervals
merge; the one that ends last names the rest. Intervals are `[from, until)`.
A preparation the rest interrupts resumes its remaining work at its end;
[`Pacer::checkpoint`] records the work done before a configuration change.
Searches through the days stop after `HORIZON_DAYS` (400): settings that
leave no time awake hold the message, they never loop. `rest = false` leaves
only the quiet window.

With `sleep = false` the rest has no night of its own: the hours in which
nothing is sent are the night, so a message can go at the minute they end, and
each day's breaks are placed in its sending hours.

## Use

```toml
[dependencies]
send-pacing = { path = "crates/send-pacing", features = ["serde"] }
```

```rust
use send_pacing::{Clock, Config, Context, Draft, Outgoing, Pacer, Profile, Random, RestSeed, Sends, TimeZone};

let pacer = Pacer::new(config, TimeZone::system())?;     // refuses an invalid config, naming the field

// Once per account, stored:
let seed = RestSeed::draw(&mut rng);
let profile = Profile::draw(pacer.config(), &mut rng);

// When a message becomes the head, once, stored with the message:
let mut context = Context::new();
for text in unseen_received_texts { context.add(text); }   // then mark them seen, in the same transaction
let start = pacer.start_at(now, seed);
let plan = pacer.plan(start, &Draft { message: Outgoing::Text(&body), context: &context, new_chat }, profile, &mut rng);

// On every wake, and again right before reserving:
let schedule = pacer.schedule(&plan, &Sends { account: &recent_sends, last_in_chat }, retry_at, now, seed);
if schedule.is_due(now) {
    // In one transaction: record the send at `now`, mark the message sending, count the attempt.
    // Then send it.
} else {
    // Wake at `schedule.at`. `schedule.blocked_by` says why; `pacer.rest_at(now, seed)` whether it rests now.
}

// After a temporary failure:
match pacer.retry_at(attempts, now) { Some(at) => { /* queued again until `at` */ } None => { /* failed: retries exhausted */ } }

// Before a new configuration replaces `pacer` while the head prepares:
store(pacer.checkpoint(&plan, now, seed));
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
- Storage of the profile, the rest seed, each message's `Plan` (with its
  checkpoint), the account's sends (reservations, never given back, kept at
  least 24 hours), the retry time, the attempts, and the clock's mark.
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
| `saturday` / `sunday` | none | `"HH:MM-HH:MM"`, `"all_day"` or `"closed"`; none: as Monday to Friday |
| `weekdays_closed` | false | |
| `rest` | true | |
| `sleep` | true | |
| `sleep_start` / `sleep_start_spread_ms` | 23:00 / 1800000 | 00:00..=23:59 / 0..=1800000 |
| `sleep_ms` / `sleep_spread_ms` | 28800000 / 2700000 | 21600000..=36000000 / 0..=3600000 |
| `short_breaks_per_block` / `short_break_block_ms` | 2 / 21600000 | 0..=6 / 3600000..=43200000 |
| `short_break_min_ms` / `short_break_max_ms` / `short_break_gap_ms` | 120000 / 420000 / 2700000 | 30000..=1800000, min ≤ max / 0..=10800000; per_block × (max + gap) ≤ block |
| `long_break_min_ms` / `long_break_max_ms` | 1500000 / 3600000 | 300000..=7200000, min ≤ max |
| `lunch_from` / `lunch_to` / `dinner_from` / `dinner_to` | 11:30 / 13:30 / 18:30 / 20:30 | 00:00..=23:59, from ≤ to |
| `second_long_break_permille` | 500 | 0..=1000 |
| `max_attempts` / `backoff_first_ms` / `backoff_max_ms` | 5 / 30000 / 900000 | 1..=10 / 1000..=3600000, first ≤ max |

The defaults are starting hypotheses, not measurements of a "normal" person.

## Reusing it elsewhere

The crate depends only on `jiff` (the time zone of the quiet window and the
rest, re-exported as `send_pacing::TimeZone`) and `unicode-segmentation`,
plus `serde` behind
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
media, and refused configurations. `tests/rest.rs` checks the rest: sixty
days against every rule (counts, lengths, gaps, windows, the middle-favouring
lengths), the union without double counting, starts and ends to the
millisecond, a preparation across a break, a night and several days against
a separate walk of the intervals, a quota and a rest combined, the
checkpoint, settings that leave no time awake, midnight and daylight saving
changes, and the configuration's checks. `tests/hours.rs` checks the hours by
day: the same hours on every day rest as the one window does over a year and
both clock changes, closed days, hours past midnight, and a rest without a
sleep of its own.

`examples/burst.rs` runs bursts of 100, 500 and 1000 messages through the
library on a virtual clock over several days and checks every send and
preparation; `examples/burst_plot.py` draws them.
