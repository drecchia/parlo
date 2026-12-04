# HTTP API pacing

Parlo paces the messages queued through the [local HTTP API](HTTP_API.md).
Each account sends one message at a time, oldest first, and each message
waits for a preparation time modelled from its content, then for hard limits
that always win. Fifty messages queued at once do not go out together, and
they do not go out at a fixed cadence either.

The model is the [`send-pacing`](../crates/send-pacing/README.md) library,
kept in this repository (`crates/send-pacing/`). It has no IO and knows
nothing about Parlo; this page is about how Parlo uses it.

It models durations. It does not make the sends look human to WhatsApp,
avoid detection, or protect the number from a ban, and it does not make
automated use acceptable under WhatsApp's terms. See the risk in
[HTTP_API.md](HTTP_API.md#risk).

## What a message waits for

When a job becomes the head of its account's queue (the one before it was
sent, failed or was cancelled), it starts preparing: at once, or at the end
of the quiet window if it is inside it. Its preparation is:

- **Reading**: the received messages new in that chat (see below), at 200
  words a minute.
- **Thinking**: 2 seconds.
- **Reflecting**: 150 ms per word past the first 15 of the text, up to 8 s.
- **Typing**: the text's length at 40 words a minute (5 characters a word,
  counted as Unicode graphemes, so an emoji is one).
- **Correcting**: 1 s plus rereading the text at 200 words a minute.
- **Media**: picking a ready file: 4 s for a photo, 6 s for a video, 4 s for
  an audio file or a voice message. A caption adds the text parts; the file's
  length never counts.

Each part is multiplied by the account's profile (drawn once, 0.9 to 1.1)
and the message's own variation (drawn once, 0.85 to 1.15); the whole is
capped at 10 minutes. Then the message goes at the latest of:

- the end of its preparation;
- 15 s after the account's last send, plus a jitter of 0 to 10 s drawn once
  per message;
- 60 s after the last send to the same chat;
- 2 minutes more for a chat with no history at all (no message in the
  archive and no earlier send);
- room in the rolling quotas: 3 sends in any 60 s, 30 in any hour, 200 in
  any 24 h;
- the retry time after a temporary failure;
- outside the quiet window, 22:00 to 08:00 in the computer's local time
  (daylight saving changes included), plus the message's jitter.

Every number above is a setting (below). The worked example in the library's
tests: a 180-grapheme, 32-word answer with 42 words of new context costs
81 621 ms of preparation and, after 30 sends in the last hour, goes at
14:01:30, held by the hourly quota.

The first job only starts once the window has handed the settings to the
account, a moment after Parlo starts.

### Received messages read

Reading counts only what this computer's encrypted archive holds: messages
received in the destination chat (texts and captions), from up to 24 hours
before the preparation starts, that no earlier preparation read. Each
received message is counted once, even when the job that read it is later
cancelled or fails; one arriving during a preparation, even in the same
second, is left for the next job to that chat. Nothing is fetched, no read
receipt or answer is waited for, and the API takes no context from the
caller. With nothing new, reading costs nothing.

## Sends, failures and restarts

- A send is **reserved** at the moment it starts: in one write to the
  archive, the send is recorded and the job becomes `sending` with one more
  attempt. The limits are computed again from the current settings right
  before. A reserved send always counts in the intervals and quotas, even if
  it fails.
- **Offline** when it is due: the job waits, spending no attempt and no
  send, and its status says `offline`.
- **Temporary failure** (WhatsApp's rate limit, no connection before the
  send, a query the send makes first): queued again after 30 s, then 60, 120
  and 240 s, keeping its preparation, its draws and its WhatsApp message id
  (the retry sends the same message again). The 5th failure is final:
  `failed` with `failure: "retries_exhausted"`.
- **Possibly sent** (the connection broke while sending): `failed` with
  `failure: "outcome_unknown"`, never sent again. Other failures: `failed`
  with `failure: "rejected"`.
- **Cancelled** while queued (waiting its turn, preparing, waiting for a
  limit or a retry): it gives nothing back. If it was the head, the next job
  starts preparing at that instant. A `sending` job cannot be cancelled.
- **Restart**: a job keeps its preparation and draws. A head whose
  preparation already ended goes when the limits allow, and only the head:
  the next one prepares from then on. A job left `sending` becomes `sent` if
  the archive shows its message as sent, else `failed` with
  `outcome_unknown`.
- **Clock**: the queue's clock never runs backwards. If the computer's clock
  is set back, nothing is scheduled until it catches up with the latest time
  the queue saw. A jump forward (or a suspend, or Parlo closed for hours)
  frees at most the head; every later job still prepares and waits its
  intervals.

Messages sent from Parlo's own window are not paced and do not count in these
limits.

## Status

`GET /v1/messages/{id}` (and the answers of `POST` and `DELETE`) carry a
`pacing` object, `null` for a job that never started preparing and is no
longer queued. Times are milliseconds since the Unix epoch.

```json
"pacing": {
  "phase": "waiting_limits",
  "blocked_by": "quota_hour",
  "send_at": 1795885290000,
  "prep_started_at": 1795885200000,
  "prepared_at": 1795885281621,
  "read_source": "archive",
  "read_words": 42,
  "read_messages": 3,
  "capped": false,
  "no_history": false,
  "components_ms": {"read": 12580, "think": 1997, "reflect": 2546, "type": 53914, "correct": 10584, "media": 0}
}
```

| Field | Meaning |
| --- | --- |
| `phase` | While queued: `waiting_turn` (not the head), `preparing`, `waiting_limits` or `backoff`. |
| `blocked_by` | For the head: `offline`, `clock` (set back), `prepare`, `account_interval`, `chat_interval`, `no_history`, `quota_minute`, `quota_hour`, `quota_day`, `retry_backoff` or `quiet_window`. |
| `send_at` | For the head: the earliest send by what is known now. An estimate: the check right before the send decides. |
| `prep_started_at`, `prepared_at` | When its preparation started and ends. |
| `read_source`, `read_words`, `read_messages` | `archive` when received messages were read, else `none`; the words charged (at most 500) and the messages read. |
| `capped`, `no_history` | The preparation hit its cap; the chat had no history. |
| `components_ms` | The modelled parts, after the profile and variation. |

A failed job's `failure` is `rejected`, `retries_exhausted` or
`outcome_unknown`.

## Settings

The settings live in the settings file under `http_api_pacing` (there is no
page for them in Settings yet). Close Parlo before editing it, since Parlo
rewrites the file. A missing field takes its default, so files from before
this feature keep working; a field of the wrong type or out of range goes
back to its default, and the log names the field (never its value).

| Field | Default | Valid |
| --- | --- | --- |
| `reading_wpm` / `typing_wpm` | 200 / 40 | 50 to 1000 / 10 to 200 |
| `think_ms` | 2000 | 0 to 60000 |
| `reflect_free_words` / `reflect_ms_per_word` / `reflect_max_ms` | 15 / 150 / 8000 | 0 to 1000 / 0 to 2000 / 0 to 120000 |
| `correct_fixed_ms` | 1000 | 0 to 60000 |
| `photo_prepare_ms` / `video_prepare_ms` / `audio_prepare_ms` / `voice_prepare_ms` | 4000 / 6000 / 4000 / 4000 | 0 to 300000 each |
| `profile_min` / `profile_max` (per mille) | 900 / 1100 | 500 to 2000, min ≤ max |
| `variation_min` / `variation_max` (per mille) | 850 / 1150 | 500 to 2000, min ≤ max |
| `max_prepare_ms` | 600000 | 1000 to 3600000 |
| `read_max_words` / `context_max_age_s` | 500 / 86400 | 0 to 10000 / 0 to 604800 |
| `min_account_interval_ms` / `account_jitter_ms` | 15000 / 10000 | 1000 to 3600000 / 0 to 600000 |
| `min_chat_interval_ms` / `no_history_penalty_ms` | 60000 / 120000 | 0 to 86400000 each |
| `per_minute` / `per_hour` / `per_day` | 3 / 30 / 200 | at least 1, minute ≤ hour ≤ day |
| `quiet_start` / `quiet_end` | `"22:00"` / `"08:00"` | `"HH:MM"`; equal times turn the window off |
| `max_attempts` / `backoff_first_ms` / `backoff_max_ms` | 5 / 30000 / 900000 | 1 to 10 / 1000 to 3600000, first ≤ max |

```json
"http_api_pacing": {
  "per_minute": 2,
  "per_hour": 20,
  "quiet_start": "21:00",
  "quiet_end": "09:00"
}
```

A tighter limit applies at once, also to a job already prepared; its
preparation stays as planned. A changed preparation setting applies from the
next job that starts preparing. The defaults are starting hypotheses, not
measurements of a typical person.

## Storage

All in the account's encrypted archive, added beside the queue's own table:
`http_api_plans` (each job's preparation: started and ready times, the six
parts, profile, variation, jitter, words read), `http_api_sends` (the
reservations: time, chat, job; kept 24 hours), `http_api_context_seen` (the
chat and id of each received message read, with its time; kept 7 days), a
`failure` column on `http_api_jobs`, and two `meta` entries
(`http_api_pacing_profile`, `http_api_pacing_high_water`). Opening an
archive from before adds them and changes nothing else. No message text is
copied anywhere; logs name jobs by their id and give durations only.
Unlinking the account deletes its queue (jobs not yet sent included), their
uploaded files and all of this; the pacing settings stay.

## Limits of this version

- The settings have no page in Settings; edit the file.
- The send time is checked on a timer of its own and every 5 seconds; a send
  may leave a few milliseconds after its time, never before it.
- Which WhatsApp errors are temporary is read from the error's text, matched
  to whatsapp-rust's error variants by a test. An error the list does not
  know is final, never retried.
- Typing presence ("typing...") is not shown while a job prepares.
