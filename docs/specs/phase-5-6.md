> **Draft.** What a later phase of Parlo's plugin API is expected to be. No Parlo offers these names yet. Those of every step of section 6 are drafts in `plugins/sdk/`, so plugins can already be compiled against them: section 9 has their literals, and where a shape differs the WIT and `parlo-plugin-types` win. The contract is Part I of `docs/PLUGINS.md`. A `PARITY.md` named here is on the branch `feat/plugin-<name>` of its plugin.

# API of phases 5 and 6

For external tools (ET), cross-account forward (CF), message history (MH), HTTP API (HA), call transcription (CT) and MCP. `ET5` is gap 5 of that plugin's `PARITY.md`. It details drafts D5 and D6 of the plan; the invariants written there hold and are not repeated. Names of phase 4 are in `phase-4.md` and only used here.

Behaviour of today was read in `origin/feat/<name>` and `origin/fork-base`. Nothing here was built or run.

Contents: 0 conventions, 1 the names that close most, 2 every name, 3 `Content`, 4 what must survive, 5 every gap, 6 the build order, 7 a crash in each feature, 8 differences and questions for the owner, 9 the names in the SDK, 10 stories.

## 0. Conventions

- Functions are WIT, `async func(request: string) -> result<string, string>` unless a `stream` is shown. Everything else is JSON in kebab-case. A field shown with `?` may be absent.
- A moment is Unix **milliseconds**, in a field named `at` or `*-at`. A length is `seconds` or `*-ms`. The cores that count in seconds divide.
- `ref` is a message, `{ account, chat, id }`; a chat is `{ account, chat }`.
- **`cause`** is the `id` of the delivery a call answers. The host knows what kind of delivery that was and whether it is still good, so one field says three things:

| `cause` names | It proves | Used by |
|---|---|---|
| a `ui.action` whose handler has not ended | a gesture of the user | `ui.copy`, `files.save-as`, `files.open-external`, `composer.compare-and-set` with `how` |
| an open `http` or `cli` delivery | somebody is waiting at the other end | `outbox.send` |
| an accepted `forward.confirmed`, for 24 hours | the user confirmed these messages for these chats | `outbox.send`, `http.fetch`, `process.run` |

  Without the gesture a call needs: `needs-gesture` (phase 4). With a cause that ended or failed: `cancelled`. A `forward.confirmed` whose handler has not answered yet is `needs-gesture`: after a trap the plugin waits for it to come again.

- **Errors.** `message` is technical, in English, and names no address, number or text. When the host has words for the user, they are in `detail.reason`, a `Label`. New codes:

| Code | Meaning | Retryable |
|---|---|---|
| `blocked` | the contact is blocked | no |
| `read-only` | nobody can write in this chat now | no |
| `quote-gone` | the message to reply to is not here or cannot be quoted | no |
| `not-on-whatsapp` | no such number, or one that cannot be written to from here (2.2, rule 9) | no |
| `held` | a guard stopped it and nobody can answer | no |
| `changed` | the message is no longer what the user confirmed | no |
| `cancelled` | the user or the plugin ended it, or its cause is over | no |
| `exists` | `if-absent` found a record; it is in `detail.record` | no |
| `full` | the limit of kept files is reached; nothing was written. That of records stays `too-large`, as in phase 2 | no |
| `not-found`, `not-a-file` | a program or file is not there; the path is no file | no |
| `unreachable` | no connection was made: nothing arrived | yes |
| `timed-out` | time ran out: it may have arrived | no |
| `refused` | WhatsApp, the system or a rule of the host said no for good | no |

`busy` (message box in use), `not-open` and `needs-gesture` come from phase 4.

## 1. One name that closes several

| Name | Closes |
|---|---|
| `Message`, one object with the full `Content` (3), in `messages.read`, `messages.query`, `message.stored`, `forward.confirmed` and the change log | ET5, ET14, CF9, MH1, MH5, CT5, CT16, MCP3 |
| Ticket, one object: `outbox.send`, `outbox.status`, `ticket.changed` (2.2) | ET15, CF2, CF5, CF6, CF7, HA8, HA9, HA10, HA12, HA14, HA16, MCP5 |
| `cause` | ET6, ET10, CF1, CF12, MCP5 |
| `app.started`, taken from 5b into 5 | ET3, CF10, CF13, CT6 |
| `host.info`, in place of `host.locale`, `host.timezone` and `host.env` | ET5, CF11, HA7, CT12, MCP10, MCP11 |
| Moments and lengths as arguments of a `Label` (phase 4) | MH4, CT14 |
| `chats.accounts` | ET7, CF3, CF13, HA3, MCP1 |
| `media.create` and `media.open`: a blob from bytes, and bytes from a blob | HA6, CT13, MCP6 |
| `files.open` answers a blob | CT13, MCP6 |
| The call as owner of records and trees (4) | CT5, CT7, CT16 |
| Codes instead of texts | ET15, CF7, CF8, MCP5, MCP6 |
| Rows with what they accept, checked by the host | ET4, ET5 (sizes), CF3 |

**Names of the drafts with no user in any of the six.** They leave phases 5 and 6; the plan already says that a phase removes them.

| Name | Why |
|---|---|
| `outbox.retry` | the host retries inside the ticket (2.2). What the draft promised of it, that a retry keeps the message id, holds |
| `message.status` | `ticket.changed` says it, also for a ticket with no message yet |
| `composer.get` | the host compares (2.7), so a plugin never reads what is being typed |
| `files.pick` | only saving needs a dialog: `files.save-as`. Folders are chosen in the settings control |
| `flush`, `append` of `files.create` | a rule of the stream (2.10) |
| `files.reveal` | "Open folder" is on the host's `folder` control |
| `files.remove` | only the parts of a recording were deleted, and they are blobs now. It comes back with the recorder account (#59) |
| `schedule.cancel` | `schedule.set` with `at: null` |
| `if-version`, `record.changed`, `stopping`, `opus`, `ready { scope }` | nobody asks for them. `record.changed` stays in 5b |
| `outbox.propose`, `media.play` | not for these six; they stay in D5 for the others, without a function in the WIT until one of them is written |

## 2. The names

### 2.1 Messages, chats, accounts

**`Message`**

```json
{ "ref": {"account": "1", "chat": "5511999990000@s.whatsapp.net", "id": "3EB0A1"},
  "at": 1795000000000, "sender": "5511999990000@s.whatsapp.net", "sender-name": "Ada",
  "from-me": false, "content": {"kind": "text", "text": "Hi"},
  "mentions": [], "view-once": false, "edited": false, "forwarded": false, "status": "none",
  "quoted": {"id": "3EB09F", "sender": "...", "sender-name": "Roberta", "summary": "See you"},
  "summary": "Hi" }
```

- `sender-name` is the name the chat shows. `status` is `none | pending | sent | delivered | read | played | failed`. `summary` is the one line of the chat list, in English.
- `view-once` is read from the original message, so our own view-once photo says so although it is filed as a photo (CF9).

| Name | Request | Answer |
|---|---|---|
| `messages.read` (phase 4) | `{ "messages": [ref], "copy"?: true }` | `{ "messages": [{"message": Message} \| {"error": {"code": "gone"}}] }`, in the order asked |
| `messages.query` | `{ "account", "chat"?, "text"?, "kinds"?, "since"?, "until"?, "limit", "after"? }` | `{ "messages": [Message], "after"? }`, newest first |

`copy` adds the parts of the line Ctrl+C copies, made by Parlo's own `message_copy_row`, so names, mentions, reactions, the quote and the local time are always those of the window. `marker` is replaced by the plugin where it spells a place or a card out:

```json
"copy": {"header": "[22:41, 8/18/2026] Ada: ", "quote": "(replying to Roberta: \"See you\")",
         "marker": "[photo]", "body": "at the beach", "reactions": " (❤️ Roberta)"}
```

`messages.query` searches what the window's search does (text, captions, file names, polls, contacts, places). `since`, `until` and `kinds` apply before `limit` (at most 200). `after` is opaque, present only when more **visible** messages follow; a hit in a chat the plugin may not see is neither listed nor counted, nor can it be told from `after`, which names the last message given. When that one was deleted since, messages of its very second come again.

**`message.stored`** is a `Message` flattened, with `is-new`, `live` and new `unread`: nobody read it on another device yet, and it did not come while Parlo was catching up. It is today's `notify` of `Event::Incoming`, the one condition under which a contact's mention is answered.

**Chats.** All need `messages:read`.

| Name | Request | Answer |
|---|---|---|
| `chats.get` (phase 4) | chat | `Chat` |
| `chats.list` | `{ "account", "limit", "after"? }` | `{ "chats": [Chat], "after"? }`, in the chat list's order, archived ones too |
| `chats.contact` | `{ "account", "id" }` | `{ "id", "saved-name"?, "first-name"?, "profile-name"? }` |
| `chats.lookup-phone` | `{ "account", "to", "ask": false }` | `{ "chat": id \| null, "on-whatsapp": true \| false \| null }` |

```json
Chat: { "chat": {"account": "1", "chat": "..."}, "kind": "direct", "name": "Ada", "archived": false, "pinned": false,
        "muted": false, "unread": 3, "last-at": 1795000000000, "last-summary": "Photo", "can-write": true }
```

The first field is `chat`, as `chats.get` answers since phase 4. The fields after `name` come with `chats.list`, in step H.

`chats.lookup-phone` takes a number of 7 to 15 digits or the id of a person, a privacy id or a group. With `ask: false` it only gives the canonical id (a known privacy id becomes the number, our own ids our own chat), also of a chat that does not exist, and asks nobody (HA5). With `ask: true` it asks WhatsApp and needs the capability `contacts:lookup`. A chat the plugin may not see answers exactly as a number with no chat, `on-whatsapp: false` when asked.

**`chats.accounts`** `{}`:

```json
{ "accounts": [ { "account": "1", "id": "5511888880000@s.whatsapp.net", "name": "Shop", "default": true,
    "open": true, "state": "connected", "reason"?: "..." } ] }
```

In the accounts' order; `account` is the id the HTTP API's clients already use. `id` is `null` until known, and is what external tools send as `conversation.account`. `state`: `starting | needs-linking | connecting | connected | disconnected | logged-out | failed`. `open`: its archive can be read. One that waits for a new link and still has chats is `starting` until it is open. `default`: the account on screen, or the first one of a CLI run.

**`account.changed`** `{ "event", "account", "change": "linked" | "removed" | "state" | "profile", "state" }`. Like any delivery it starts the instance; one lost with a kill is found by comparing `chats.accounts` on `app.started`.

**`app.started`** `{ "event", "account" }`: once per launch for each account in scope, when its archive opens, whether connected or not. (5b had one per launch; `store` answers `unavailable` for an account that is still closed, so one would come too early for some.) A plugin that resumes a send waits for `account.changed { state: connected }`.

**`host.info`** `{}` gives `{ "version": "0.21.3", "os": "windows", "locale": "pt-BR", "time-zone": "America/Sao_Paulo", "env": {"ZAPFAST_MCP_ALLOW_WRITE": "true"} }`. `env` holds only the names the manifest lists in `env = [...]`, a key at its top, shown at consent, and of those only the ones that are set. No capability.

**`manage.mark-read`** `{ "account", "chat", "receipts": false }` gives `{ "unread": 0 }`. Capability `chats:manage`.

### 2.2 Sends

Capability `messages:send`. A ticket is that of D4.

**`outbox.send`**

```json
{ "chat": {"account": "2", "chat": "..."},
  "parts": [ {"kind": "text", "text": "Hi"},
             {"kind": "image", "blob": "b_4", "caption": "The menu", "of": ref} ],
  "client-token": "d_9/0", "cause"?: "d_9", "reply-to"?: "3EB0A1", "retry"?: false,
  "if-parked"?: "wait", "band"?: tree }
```

The answer is the ticket. An error means that no ticket exists. `reply-to` is the id of a message of the same chat. An answer lost with a trap is found again with the same token.

| Part | Fields |
|---|---|
| `text` | `text` |
| `image`, `video` | `blob, mime?, caption?`; `gif?` on a video |
| `audio` | `blob, mime?, name?, voice?`; `seconds?` and `waveform?` for a voice message that is ready as it is |
| `document` | `blob, mime?, name, caption?` |
| `location` | `latitude, longitude, name?, address?` |

Rules of the host:

1. **A text never has a link preview nor mentions.** None of the six sends one, so there is no field.
2. **Media is prepared as the composer does:** a photo is encoded again, and what WhatsApp does not take as that kind (a `.mov`, a HEIC photo) goes as a document. A `voice` without `waveform` is decoded, levelled and encoded, and gets its length and waveform, as the HTTP API does today; one with it goes as it is.
3. **The parts take their places in the chat's line together**, so nothing typed meanwhile gets between them, and leave in order: the next one once WhatsApp answered the last, or after 30 s. For a confirmed send this comes before "the user's own sends never wait": what is typed meanwhile goes after its parts. A paced send holds nothing back: what the user types may go between its parts.
4. **One upload per blob.** The prepared upload is kept while any open ticket of the plugin on that account names the blob. The user's cancel of an upload ends every part waiting for it, in every ticket with the same `cause`, as `cancelled`.
5. **The token** (at most 200 bytes, per plugin and account) is looked up before anything else is checked, and a known one gives back its ticket whatever the request says. It is good until 7 days after the ticket ends, and so is the ticket's own answer. S10 moves it from phase 6 to 5.
6. **The ticket keeps what it needs:** the parts and their blobs, until it ends. Then only the status stays.
7. **A confirmation is credited part by part.** With a `forward.confirmed` as cause, each part names in `of` the message it copies, and the host compares kind, text and file (`Fingerprint::of`) with what the user confirmed: `changed` when it differs, `out-of-scope` for a chat or message that was not confirmed, once per message and chat. For a location the text is its coordinates, name and address. A document keeps the name the user saw: another one is `changed`; for one that had no name the plugin picks it. When the 24 hours are over, what still waits ends as `cancelled`, `by: "plugin"`, with the error `cancelled`. This is how a credit covers "exactly the messages and chats confirmed".
8. **`band`** is the plugin's `message-band` for the new message, stored in the transaction of its row, so the mark "Sent automatically by @X" is there from the first frame.
9. **A number with no chat here is checked with WhatsApp before the ticket leaves**, and a chat the plugin may not see goes through the same check and ends the same way: `not-on-whatsapp`. A group that is not visible is `out-of-scope` at once, locked or not.
10. **Disabling the plugin** ends its queued tickets as `cancelled`; the dialog says how many. Parked ones stay with the user.
11. **A cleared or deleted chat** ends its tickets as `cancelled`, `by: "user"`. Texts and blobs go at once; the token, the ids and the states stay their 7 days, or the plugin would send again.
12. **Hooks see one text.** A guard gets the texts and captions of a ticket joined by a blank line. A `transform` could not say which one it answers, so for a ticket with several its `on-error` decides without calling it. One that changes a text the user confirmed parks the ticket until the user has read the new one.
13. **Caps** (2.13) count per plugin, over the sends that are paced, awaited or answers; past one, the ticket waits as `plugin-cap`. A confirmed send neither counts nor is held by them, and its parts are bounded by what was confirmed.

**Which pace a send gets** is the host's to say, by what it can check:

| It is | Because | Prepares, rests | Intervals, quotas | Offline | If it takes too long |
|---|---|---|---|---|---|
| the user's own | `cause` is a confirmation | no | no; it pushes the next paced one | `offline` | |
| awaited | `cause` is an open `http` or `cli` delivery | no | yes | `offline` | withdrawn when that delivery ends |
| an answer | `reply-to` is somebody else's message of the last 24 hours | no | yes | `offline` | parked after 10 minutes |
| anything else | | yes | yes | waits | waits |

- The last row is one line per account, in order of arrival. A ticket waiting for a retry keeps its place and holds that line; one that is parked or over leaves it at once.
- `retry: true`: after a failure that surely did not leave (`retryable`), the host tries again inside the ticket, with the waits and the number of tries of the pacing settings and the same message id; an upload that failed is made again. After WhatsApp's refusal for the rate nothing is tried: the line waits for the user (P2).
- `if-parked: "fail"`: a ticket that a guard stops ends as `held` instead of waiting for a click. An awaited send always behaves so, as D6 says of the CLI.

**The ticket**

```json
{ "ticket": "t_81", "client-token": "...", "chat": {...}, "state": "queued", "created-at": ..., "updated-at": ...,
  "parts": [ {"state": "sent", "message": ref}, {"state": "failed", "error": Error} ],
  "attempts": 2, "retry-at"?: ..., "pace"?: {...} }
```

- `state`: `checking | parked | queued | sending | ended`. One that ended stays as an answer for 7 days.
- A part: `waiting`; `sending`, handed to WhatsApp and not answered yet, with `message`; `sent`, accepted; `failed`, **surely did not leave**; `unknown`, **may have left**, never sent again; `cancelled`, with `by: user | plugin`.
- Tries used up: `failed` with an error that is still `retryable`. Refused for good: `failed` and not retryable. So `retries_exhausted`, `rejected` and `outcome_unknown` of the HTTP API are read from here.

`pace` is there from the moment the ticket enters the paced line and stays after it ends, if it had prepared:

```json
{ "phase": "waiting-limits", "blocked-by": "quota-hour", "send-at": 1795885290000,
  "rest"?: {"kind": "quiet-window", "until": ...}, "prep-started-at": ..., "prepared-at": ...,
  "read-words": 42, "read-messages": 3, "capped": false, "no-history": false,
  "components-ms": {"read": 12580, "think": 1997, "reflect": 2546, "typing": 53914, "correct": 10584, "media": 0} }
```

`phase`, left out once the ticket ended: `waiting-turn | preparing | waiting-limits | backoff`. `blocked-by`: `offline, clock, prepare, account-interval, chat-interval, no-history, quota-minute, quota-hour, quota-day, retry-backoff, quiet-window, sleep, long-break, short-break` as today, and new `rate-refused` (WhatsApp refused, the user starts it again), `paused` (the user stopped plugins' sends), `plugin-cap`, `cold-chats`. A closed day is `quiet-window`. `rest.kind` is `quiet-window`, `long-break` or `short-break`; the library also has `sleep`, which the host does not give, since it places the night inside the hours without sending. The HTTP API writes `_` for `-`, `type` for `typing`, `read_source` from `read-messages`, and adds the four new names to `swagger.json`.

**`"unpaced": true`** in `pace`, left out when false: the user switched the pace off for all sends of the HTTP API (the owner's decision), as can be done for one batch. Such a send has no preparation, intervals, quotas or rest, so `prep-started-at` and what follows it are not there. The field is there from when the ticket waits until its status is gone. While it waits, `phase` is `waiting-turn`, `waiting-limits` or `backoff`, and `blocked-by` can only be `offline`, `rate-refused`, `paused`, `plugin-cap`, `cold-chats` or `retry-backoff`: the switch lifts the pace, not the caps nor WhatsApp's refusal. The HTTP API writes `"unpaced": true` too, and adds it to `swagger.json`.

| Name | Request | Answer |
|---|---|---|
| `outbox.status` | `{ "account", "ticket" \| "client-token", "wait-ms"?: 20000 }`. `{ "ticket" }` alone is phase 4's, about a send a hook holds, and answers as before | the ticket; with `wait-ms`, when no part is `waiting` or `sending` any more, or when the time is over. `gone` 7 days after it ended, and for one that never was |
| `outbox.withdraw` | the same without `wait-ms` | `{ "withdrawn": true \| false, "ticket" }`, decided in one step of the worker: `true` only when nothing of it left. `false` once it was reserved; with some parts handed over the others are `cancelled` all the same, and the parts say which |
| `ticket.changed` (event) | | `{ "event", "ticket": Ticket }` to the plugin that created it, after the commit, when a state changes. Several changes merge into the newest. One lost with a kill is found by `outbox.status` |

**A chat hidden since.** When the chat of an accepted send was locked, or left the plugin's scope, `outbox.status`, `outbox.withdraw` and a repeated `outbox.send` answer `out-of-scope`, as any call about that chat: no state, message id or name, in the answer or its `detail`. No `ticket.changed` comes either. A withdrawal still takes effect while the part was not handed over. A send to a number that was hidden from the start goes on as one to a number that is not on WhatsApp, or the refusal would say that the chat is there.

**Who waited left.** When the client of an `http` delivery hangs up, or the command ends, what the plugin's handler waits for fails with `cancelled`, and a send that named the delivery as its `cause` is taken back unless it was handed over. One without a `cause` stays.

### 2.3 The change log

Events `message.edited` and `message.revoked`. Naming one of them in `[[events]]` is what D5 calls `messages:read { previous = true }`: it implies the capability, no `[[capabilities]]` entry repeats it, and consent says that earlier and deleted texts can be read.

```json
{ "event": "message.revoked", "seq": 4182, "at": 1795000000000, "ref": ref, "from-me": false,
  "previous": Content, "blobs": {"file": "b_12", "thumbnail": "b_13"} }
```

`message.edited` has `current`, a `Content`, and no `blobs`: the message still has its file.

1. `at` is when it arrived here. `previous` is the whole content, `revoked` comes for our own deletions too (`from-me: true`), whatever path the change took: live, history, another device, a merged privacy id. A deletion made here shows at once but gets its `seq`, and leaves, only once WhatsApp accepted it; a refused one leaves no entry.
2. Two edits in one batch are two entries, in order.
3. `seq` only grows while the account's host tables exist, and records made from it go with the same tables.
4. **The files are blobs of the entry.** The host links the cached file into its own folder after the commit and before the cache drops its copy. Killed in between, the entry still names the cached file, and the next open links it before anything clears the cache. The preview picture is written out as a file. A record takes them over with `blobs`; when the entry is acknowledged, what no record took goes.
5. **When `when` stops holding, the log is emptied in the same transaction**, and `settings.changed` comes only after the entry in flight was answered. So nothing can bring back what turning the setting off deleted.
6. A plugin sets its menu and band again at each entry: the trees it had were bound to the earlier content (S7).

### 2.4 Records

A `put` gains fields, and so does a record that is read:

```json
{"op": "put", "owner": ref, "key": "v/001795000000/00000000000000004182", "value": {...},
 "if-absent": true, "blobs": {"file": "b_12"}}
```

- **`if-absent`**: the whole batch fails with `exists`, and `detail` is `{ "op": 0, "record": Record }`. It is the idempotency key's lookup and the log entry seen twice, in one round trip.
- **`if-present`**, its mirror: the whole batch fails with `gone`, `detail` `{ "op": 0 }`, when there is no such record. A slow answer so never comes back into a chat the user cleared meanwhile, which can have records again. Both on one `put`: `invalid-params`.
- **`blobs`**: names to blob ids. The record holds them, across restarts, until it is deleted or written without them; reading it gives ids good for the instance that reads. Past the limit the batch fails with `full`; the plugin may write again without the file, and message history then says "Media was not downloaded". The oldest never go by themselves.
- **`store.get` still answers the bare value.** Whoever wants the blobs asks `store.list { owner, prefix: "<the key>", limit: 1 }`, since a key comes before every longer one that begins with it (SDK: `store::record`).
- **A key** is any UTF-8 text of 1 to 512 bytes without NUL, ordered by its bytes.
- An owner may also be `{ account, chat, call }` (4) and `{ account, chat, ticket }` (phase 4). A reader tries `call`, `ticket` and `id` before the plain chat.

**Shared records** (first proof: ET reads the pilot's transcripts). Manifest: `[[provides]] type = "parlo.transcript"` for the writer, `[[consumes]] type = "parlo.transcript"`, `optional = true` for the reader. Without `optional = true` the manifest is refused: Parlo does not check that another plugin provides the type.

```json
{"op": "put", "owner": ref, "key": "transcript", "value": {"text": "See you at ten.", "language": "en"},
 "share": "parlo.transcript", "state": "read"}
```

`store.list { "type": "parlo.transcript", "account", "owner"?, "prefix": "", "limit" }` lists other plugins' records of that type; each carries `writer`, `active`, `at`, `state` and `source?`. `state` is `read` when it is left out. `source` is `{ "message": ref, "from-ms"?, "to-ms"? }`. `share` together with `blobs`, or on a record of a ticket: `invalid-params`. In phase 5 `provides` and `consumes` take only types the host knows, today `parlo.transcript`; how a package brings the schema of a type of its own is open, and until then another type is an error in the manifest. A transcript is shared only when it is finished; one that failed or is under way is no record. `parlo.transcript` is `{ "text": string, "language"?: string }`.

### 2.5 Settings

| Type | Manifest | What the plugin reads |
|---|---|---|
| `list` | `fields = [...]`, each a setting without scope; `max` | `[ { "id": "i_3f", "<field>": value, ... } ]`, in the user's order. The host makes the id, which never changes |
| `secret` | `format = "url"`, a whole address; needed in phase 5, since nothing uses another kind | `{ "secret": "set" \| "not-set" \| "unreadable" }`, never the value |
| `choices` | `from = "<list setting>"`, `scope = "chat"`, `empty`, `unusable` | `{ "i_3f": {"since": 1795000000000} }` |
| `folder` | `default = { place: "documents", name: "Parlo calls" }`, which for a plugin that does not come with Parlo lies in `Parlo plugins/<id>`; `multiple`; `env`, not one of the system's own such as `HOME` | `[ { "root": "r_2", "name": "Parlo calls", "writable": true } ]` |

`enum` and `integer` are phase 4; an `integer` with a range over 1,000 is a typed field, not a slider: a wrong number says "Type a number from {min} to {max}." and changes nothing. There is no type `url`: D5 names it and nobody uses it. **`shown-when = { setting \| field, is }`** has the grammar of `enabled-when`; what it leaves out is not drawn, and keeps its value.

```toml
[[settings]]
key = "tools"
type = "list@1"
label = "Tools"
fields = [
  { key = "kind", type = "enum@1", label = "Kind", choices = [{ value = "webhook", label = "Webhook" }, { value = "orca", label = "Orca bot" }], default = "webhook" },
  { key = "name", type = "string", label = "Name" },
  { key = "url", type = "secret@1", format = "url", label = "Address", shown-when = { field = "kind", is = "webhook" } },
  { key = "bot", type = "string", label = "Bot's name", shown-when = { field = "kind", is = "orca" } },
  { key = "answer", type = "bool", label = "Answer", default = true },
  { key = "limit", type = "integer@1", label = "Automatic answers per chat per hour", min = 0, max = 100, default = 10 },
  { key = "prefix", type = "string", label = "Prefix" },
]

[[settings]]
key = "allowed"
type = "choices@1"
label = "Allow tool mentions"
scope = "chat"
from = "tools"
empty = "No external tools. Add one in Settings."
unusable = { field = "answer", is = false, text = "cannot answer" }
```

- **Addresses.** The host checks the address when it is typed and at every request, and says "Use HTTPS, or HTTP on this computer". Plain HTTP goes to this computer only, unless the capability has `lan`. The core's stricter reading of "this computer" (no user name, backslash or short form) is the rule.
- **`choices`** is a chat setting, so S8 already keeps it when the chat is cleared, moves it with a merged id and removes it with a deleted chat or an unlinked account. It can hold no text, so nothing of a cleared chat survives in it. The host adds `since`, drops an item's marks everywhere when it leaves the list, and draws it: `{ "setting": "allowed" }` in a `chat-menu` is a submenu with a check per item and the count in its name; `empty` is the line when the list has no item; `unusable = { field, is, text }` marks "cannot answer"; on the plugin's Settings page the chats with any mark are listed, first marked first, with **Turn off**.
- **`settings.changed`** (phase 4) adds `item`. For a list or a field in it, `key` is the list's and `item` the item that was added, changed or removed; for `choices`, `chat` and `item`, which is left out when all were turned off at once. `value` is what is in force, never a secret.
- **`folder`.** The default counts as granted, "Use default" goes back to it. A folder that was chosen before stays readable, with a line in the control and a way to take it away, so older recordings still open. `env = "ZAPFAST_MCP_FILE_ROOTS"` names a variable whose folders are granted to read, as the plan accepts (P2); it is shown at consent.

### 2.6 `http.fetch` and `process.run`

**`http.fetch`**, capability `net:http { user-origins = true }`:

```json
{ "url": {"setting": "tools", "item": "i_3f", "field": "url"}, "method": "POST",
  "headers": {"accept": "application/json"},
  "body": {"form": [ {"name": "text", "text": "..."},
                     {"name": "messages", "mime": "application/json", "text": "[...]"},
                     {"name": "file", "blob": "b_4", "file-name": "1.jpg", "mime": "image/jpeg"} ]},
  "timeout-ms": 300000, "max-bytes": 65537, "cause"?: "d_9" }
```

`url` is only this reference, `item` and `field` for a field of a list; never a text. `headers` are texts. `body` is `{ "json" }`, `{ "text", "mime" }` or `{ "form" }`. Answer: `{ "status": 200, "content-type": "application/json", "body": "..." }`, `body` as text, with what is not UTF-8 replaced.

- The host writes the form, reading blobs from disk: no file passes through the guest. A MIME type that could end its header line goes as `application/octet-stream`. Blobs in one request: 64 MiB together, else `too-large`.
- It reads at most `max-bytes` (ceiling 16 MiB) and closes; the answer is what it read, not an error. A plugin that takes 64 KiB asks for one byte more.
- It follows no redirect: a 3xx is an answer, without its `Location`. D5's "checked on every redirect hop" has nothing left to check. No cookies. Proxy of Settings, none for this computer. `User-Agent: Parlo/<version>`. At most 5 minutes.
- Errors: `unreachable`; `timed-out`; `too-large`, for the blobs; `cancelled`; `no-key`, the address is not set; `keyring-unavailable`; `refused`, for an address that breaks the rule of 2.5, also once its name was resolved. None names the address, and neither does the log. Where the server repeats the address in its answer, `body` and `content-type` say `<address>`: it is a secret.
- Never tried again by the host.

**`process.run`**, capability:

```toml
[[capabilities]]
kind = "process:exec"
commands = [ { name = "orca", linux = "orca-ide", env-override = "ORCA_CLI_COMMAND", env-remove = ["ORCA_TERMINAL_HANDLE", "..."] } ]
```

```json
{ "command": "orca", "args": ["orchestration", "send", "--body-file", {"file": "the text"}, "--json"],
  "timeout-ms": 30000, "max-output": 1048576, "cause"?: "d_9" }
```

- Answer `{ "exit": 1, "stdout": "...", "stderr": "..." }`, each cut at `max-output`, with what is not UTF-8 replaced. `exit` is `null` when the system ended the program. A program that ends with an error is an answer. Errors: `not-found` (nothing ran), `refused` (its path is not approved, or the program changed since), `timed-out` (killed with its children; it may have done its work), `cancelled`.
- `env-remove` is in the manifest, so consent shows it. No shell: arguments go as they are. `{ "file" }` becomes the path of a private file that is deleted when the command ends, since a message never goes on a command line.
- **`process.file`** `{ "blob", "name" }` gives `{ "path" }`, for files the other program opens later. A link where the disk allows it, kept 7 days, counted in the plugin's 512 MiB, gone earlier when the chat is cleared or deleted or the account unlinked. Needs the same capability.

A confirmation as `cause` is void once the app lock closes before the request or command starts: nothing leaves for a webhook or a bot while the user is away. `outbox.send` is not affected.

### 2.7 Forward, mentions, message box

**`forward.destination`** is set with the key `*`:

```json
{ "rows": [
  { "id": "i_3f", "section": "Tools", "label": {"verbatim": "CRM"}, "note": "Webhook", "icon": "webhook",
    "prompt": {"label": "Prompt (optional)", "max": 4000},
    "accepts": {"max-bytes": 67108864}, "else": {"key": "The selected media is too large for {name}", "args": {"name": "CRM"}} },
  { "id": "account:2", "account": "2", "note": {"key": "Sent from {account} as a new message, without the Forwarded label"},
    "accepts": {"kinds": ["text", "image", "video", "audio", "document", "location"], "view-once": false},
    "else": {"key": "Can't be sent to another account: {kinds}"} } ] }
```

- A row with `account` is a chip under "Send from", in the accounts' order, with that account's picture and name. The plugin gives one per account; the host draws its own for the account on screen, first picked, and none at all when there is no other. Picking a chip shows and searches that account's chats, the host's list, and clears the ticks. A row without it goes to its own second step, above **Chats**, filtered by the same search.
- **The host checks `accepts`** against the selection when the dialog opens, so no plugin is asked and the reason is there from the first frame, in words and in the accessible name. It fills in `{kinds}` with its own words and `{account}` with the name, so a label that names one of them without giving it is no error there, nor is `{name}` in the `line` of `composer.mention`. A size is that declared by the sender. A selection that `accepts` refuses disables a chip, and stops **Send** on a row with a second step.
- The prompt stays after Back and for another row, is empty in a new dialog, takes several lines and is cut at `max`; Ctrl+Enter sends.

**`forward.confirmed`** (kind):

```json
{ "row": "account:2", "from": {"account": "1", "chat": "..."}, "messages": ["3EB0A1", "3EB0A2"],
  "to"?: [ {"chat": {"account": "2", "chat": "..."}, "title": "Ada"} ], "prompt"?: "Summarize this" }
```

`messages` are in the chat's order. The answer `{}` accepts: the dialog closes. The plugin first stores what it needs, answers, and works afterwards. An error keeps the dialog open with `detail.reason`. After 10 s of silence, or an instance that died twice, the dialog says so and the id is void, so late work with it as `cause` gets `cancelled`. Before that the same id may come twice, with a higher `attempt`; once accepted it never comes again, also after the plugin deleted its record. The credit lasts 24 hours and survives a restart.

**`composer.mention`**, key `*`:

```json
{ "trigger": "@", "section": "Tools", "note": "Asks in private",
  "items": [ {"id": "i_3f", "name": "Research bot", "contacts": true} ],
  "line": {"key": "→ @{name} · Asks the tool here; nothing is sent to the chat"} }
```

The host lists the items above the members, in any chat, writes the whole name when one is picked, draws `line` above the message box, and stops the typing state from the first letters that may be a name. **A match:** `@` at the start or after a character that is no letter, digit, `_`, `-` or `@`; then the whole name, in any case; then the end or another such character. The longest name wins.

**`when` gains `mention = true`.** On the `intercept` hook and on this contribution: the text has a match. On `message.stored`: it matches an item with `contacts`, also while the contribution's own `when` does not hold, since contacts may ask with "Ask tools by mention" off. Whether that chat may ask is the plugin's check of its `choices`.

**`intercept`** is a hook of phase 4 with `kinds = ["text"]`, so a caption or an edit never reaches it and the line is not drawn for them. For external tools `on-error = "park"`: a question that could not be taken stays in the host's card, which offers Edit and Delete but no Send, since Send would put it in the chat. It answers `continue`, or `stop` with `restore: "none" | "original"` (the second when left out) and `reason`; it cannot change the text nor park it. `stop { restore: "none" }` ends the ticket; `stop { reason, restore: "original" }` leaves the text and writes the reason above the message box.

**`composer.compare-and-set`**, capability `composer:edit`:

```json
{ "chat": {...}, "text": "Everything the bot said", "expect": ["", "The first answer"] }
{ "chat": {...}, "text": "The answer", "how": "append", "cause": "d_40" }
```

For an open or a closed chat (its draft). It writes when the box holds, trimmed, one of `expect`: nothing, or a text the plugin put there. Else `busy`, which says nothing about what is there. With a gesture as `cause`, `how: "replace" | "append"` always writes. So a plugin never reads what is typed.

**`ui.copy`** `{ "text", "cause" }`. Files: nobody asks.

### 2.8 Anchors and components

| Anchor | Key | Tree |
|---|---|---|
| `timeline-band` | `{ account, chat, item }`, where `item` is the plugin's own id; `ui.set` gets `at` | a band. The host frames it with "Only you see this" and the plugin's name |
| `chat-badge` | a chat | `{ "icon", "tip" }`: the mark in the header, the tip on it and on the chat's row |
| `call-band` | `{ account, chat, call }` | a band on the call's screen |
| `forward.destination`, `composer.mention` | `*` | as above |

- **`timeline-band`** is placed by `at`, after a message of the same second. A new one scrolls into view when the reader is at the end, or when it was set while handling the user's own question; else the list says that something new came. `Stack` gains `align: "start" | "end"`. Its text can be selected and read aloud. A stored tree here may take 128 KiB: a tool's answer may have 64 KiB.
- **`ui.toast`** (phase 4) gains `chat?`: the toast is left out while that chat is on screen, opens it on a click, and is dropped under the app lock.
- **`Text`** gains `small`, and spans gain `background` (a tone) and `strike`.
  Fields of `Text` and its spans, not new components: a host that has them says so with `option:Text.small@1` and `option:Stack.align@1`. A tree set for `timeline-band` without `at`, or anywhere else with it, is `invalid-params`.
- **`MessagePreview`** `{ "content": Content, "blobs"?: {"file", "thumbnail"}, "caption": true }` draws it as a bubble does, with Open and Save as for a document, and no reply, reaction or forward. `caption` is true when left out.
- **`AudioPlayer`** `{ "sources": [ {"root", "path"} | {"blob"} ], "seconds"? }`: several sources play as one sound. One sound at a time in the app; it stops with the dialog.
- **`List`** `{ "items": [Node], "empty": Label }` draws each item on a card of its own, and only what is on screen. In a `dialog` (phase 4) it scrolls at 60% of the window.
- **Session trees** may take 512 KiB and 5,000 nodes, 8 MiB together per plugin, least recently used go first; stored ones keep 64 nodes and 32 KiB. Spans count as bytes, not as nodes: the diff of a long message has some 2,000. A long message and its diff are a session tree. Past that `ui.set` answers `too-large` and the plugin shows the texts without the diff.

### 2.9 Schedules

`schedule.set { "key": "expiry", "account"?, "at": 1795000000000 | null }`; `null` takes it away. Kind `schedule.due { "key", "account"?, "at", "late-ms" }`. `key` as a record's. One with an `account` waits until that account's archive is open. No capability. Something daily sets the next one in its handler. No `every`: nobody needs one.

### 2.10 Blobs and files

```wit
interface media {
    /// `{ name?, mime? }` gives `{ blob, size }`. The length need not be known.
    create: async func(request: string, body: stream<u8>) -> result<string, string>;
    /// `{ blob, from?, length? }`. Taken from 5b.
    open: async func(request: string) -> result<stream<u8>, string>;
}
interface files {
    /// `{ root, path }`. Fails with `exists` if it is there.
    create: async func(request: string, body: stream<u8>) -> result<string, string>;
    // %list, open, write-atomic, open-external, save-as: JSON both ways
}
```

- **A blob lives** while the instance that got it runs, or while a record, a ticket, an entry of the log or a session tree names it, in whatever order those come. It belongs to the plugin, not to an account. Kept by records: 512 MiB per plugin (S10). Held by open tickets: 1 GiB per plugin and account, apart from that. `media.create` whose blob nobody took is deleted with the instance.
- `media.ensure-local` also answers `mime`, `size` and `extension` (`jpg`, without a dot), each left out when it is not known. External tools names its files by them, so this comes with step A.
- **`files.*`** needs `files:folders`, and a `root` the `folder` setting gave. A path is relative, with `/`; `..` is refused, links are resolved, and Parlo's own and credential folders are never reachable.

| Name | Request | Answer |
|---|---|---|
| `files.list` | `{ root, path?, after?, limit }` | `{ entries: [{ path, folder, size, modified-at }], after? }`, one level |
| `files.open` | `{ root, path }` or `{ path }` with a whole path | `{ blob, size, mime, name }`, read in place. `not-found`, `not-a-file`; `out-of-scope` for anything outside, whether it exists or not. A whole path is taken apart once, as it is written and before the system is asked about it: its start and the first names have to be those of a granted folder, and each name after them one that a path with a `root` may have. Of the prefixes of Windows only `\\?\` with a drive is read |
| `files.create` | `{ root, path }`, a stream | `{ size }` when the stream ends. Folders on the way are made. **What the plugin wrote is on disk within a second**, by the host. `refused` for hidden names and for folders whose files start by themselves, such as a shell's profile; the same for `files.write-atomic` |
| `files.write-atomic` | `{ root, path, text }` | `{}` |
| `files.save-as` | `{ root, path, name, cause }` | `{ saved }`. The system's dialog and the copy are the host's; the plugin learns no path |
| `files.open-external` | `{ root, path, cause }` | `{}`. Opens text (`.md`, `.txt`, `.json`) and media whose content the host checked, and reveals the rest in its folder |

**The recording notice** (CT9) is the host's, in its own words, with the part about consent and the law of today's warning, each time the setting that `calls:audio { setting }` names is turned on. Without a `setting`, the plugin hears calls while it is on: the notice comes each time the user turns it on, nothing listens before the yes, and a no turns the plugin off. Adoption does not turn that setting on: if the feature recorded, the notice comes right after the consent, and at each start until it is answered, and nothing listens before.

### 2.11 Calls

**`call.changed`**, capability `calls:audio` or `messages:read`:

```json
{ "event": "call.changed", "call": "9F31", "chat": {"account": "1", "chat": "..."}, "phase": "active",
  "began-at": 1795000000000, "from-me": true, "video": false, "group": false, "link": false, "audio": true }
```

- `phase`: `active`, `ended` (with `outcome`, the words of `CallStatus`); an open list. `chat` is `null` for a call by link. `audio`: this call was set up with the tap, so it can be recorded; never for one by link.
- After any `ready`, the host sends it again for a call that is up. `ended` comes after the sound's stream closed and the call was filed.
- **`when` is judged at call setup.** A call that began with recording on is followed to its end when only that setting is turned off. A plugin that stops, for any reason (turned off, removed, updated, broken, suspended, or the account or chat taken from it), hears no more of any call that is up, and what waited for it is gone. Turned on again it hears the next call, not this one.
- Who calls for the first time has no chat before the call is over. Such a call is told, heard and can own records and trees all the same, in the accounts the plugin may use. From a privacy id whose number is not known it is so only while no chat of the account is locked, since it may be that one.

**`calls.audio`** `{ "account", "call" }` gives `result<stream<u8>, string>`: frames, little endian, one after the other.

| Bytes | Field |
|---|---|
| 0, u16 | length of this header, 20 now; a reader skips what it does not know |
| 2, u8 | side: 0 ours, 1 what the call plays |
| 3, u8 | flags: 1, the first one after a pause |
| 4, u32 | number, per side; counts frames the queue lost, not those of a pause |
| 8, u64 | when it ended, in microseconds on the clock the guest reads as `monotonic-clock` |
| 16, u32 | samples that follow, 960 as the engine gives them (60 ms) |
| 20 | `s16`, 16 kHz, mono |

Both fields are needed: the number tells a short loss from jitter, the clock places a side that is quiet or starts late, and the guest can move its own clock on while nothing comes.

- What the user muted is silence before it enters the queue. The tap sits before the speaker's mute, as today.
- The queue holds the last 30 s of a call from the moment it is active, also while no instance runs. So the first words wait for one that is starting, and a trap loses nothing at the first two restart delays (1 s and 5 s). Past 30 s the oldest frames are lost, and their numbers say so. A call that ends before the instance opened its sound keeps it for 10 s more, and its `ended` comes after.
- The stream ends when the call does. **While it is open the instance is not idle, and an update waits.**
- **`calls.pause`** `{ "account", "call", "paused" }`: the host stops handing sound over, and its mark leaves the strip two seconds after the last sound that was kept. So the mark is always true: it is there while both sides talk and sound is kept for the plugin, whether or not it is being read, and one that pauses again and again keeps it.

For the recorder account (#59), not one of these six, `call.changed` will need `caller`, who is still in the call, and a `ringing` phase.

### 2.12 Listeners and the command line

```toml
[[contributes.listeners]]
id = "api"
label = "HTTP API"
port = 8765
body-max = 104857600
public = ["GET /v1/health", "GET /swagger.json"]
links = [ { label = "API description", path = "/swagger.json" } ]
[contributes.listeners.refusal]
body = '{"error":{"code":"{code}","message":"{message}"}}'
codes = { too-large = "too_large" }
messages = { unauthorized = "Send the token as `Authorization: Bearer <token>`." }

[[contributes.listeners]]      # another plugin
id = "mcp"
port = 8766
body-max = 1048576
token = "waivable"
links = [ { label = "MCP endpoint", path = "/mcp" } ]
help = { key = "claude mcp add --transport http whatsapp {url}" }

[[contributes.cli]]
id = "mcp"
command = "mcp"
alias = "--mcp"
about = "Serves MCP on standard input and output"
args = [ { name = "account", alias = "--mcp-account", value = "id", repeat = true, opens = "account" } ]
```

**The page is the host's, the same for each listener:** address, an IP address, IPv6 too; port, 1024 to 65535, `port` until the user changes it; a wrong one says so and is not saved; the warning for an address that is not this computer; the state in words (closed and why, with Open; starting, listening on an address, could not start and why, no keyring); each link with the address clients reach, 127.0.0.1 in place of a wildcard, and Copy; Copy token, New token; `help` with Copy. "Token needed" is drawn only with `token = "waivable"`, and only for this computer.

**Refused by the host:**

| Status | `{code}` | When |
|---|---|---|
| 401, `WWW-Authenticate: Bearer` | `unauthorized` | token missing or wrong, also for a path that does not exist |
| 403 | `forbidden` | `Host` or `Origin`. Without a token, a page of any other site, also a listed one |
| 413 | `too-large` | over `body-max` |
| 503 | `unavailable` | the app lock without the user's consent, the plugin does not answer, or the client sent nothing of its body for 60 s |

`refusal` gives the body in the API's own shape, with its own code or words where it has them. A body over the limit is refused whatever else is wrong with the request, once the token was right. **Public routes** name a method and a path; the host compares after taking the slashes off both ends, as the plugin's own `route` does. `*` stays refused in `origins`; a public route may itself answer `Access-Control-Allow-Origin: *`, which gives a page nothing it could not read without a browser (question 5). On other routes the host takes such headers out.

**Kind `http`**: `{ "listener": "api", "method": "POST", "path": "/v1/messages", "query": "account=1", "headers": [["content-type", "..."]] }`. The handler's answer is the response: `{ "status": 202, "headers": [["location", "..."]], "body": "..." }`. No feature streams a response, so there is nothing else.

- **The body** is `serve.input { "cause": "<delivery id>" }`, `result<stream<u8>, string>`. The host reads from the client only as the plugin reads, 64 KiB ahead, so a body nobody reads holds the client back: four at once is the plugin's own count.
- A client that leaves, or a body cut short, cancels the delivery, so half an upload never becomes a message. An `http` or `cli` delivery is never sent to an instance twice: when the instance dies the client gets 503, or the run ends with 1.
- 32 requests of a listener are open at once; the next wait. It has 128 connections, and programs of other computers get at most 96 of them. When there is no place left, the oldest connection that has sent no request with the token yet is ended for the new one; one that has is never ended for another. A client that takes nothing of its answer for 60 s loses its connection. The plugin may take as long as it needs.

**Kind `cli`**: `{ "entry": "mcp", "args": {"account": ["2"]} }`. `serve.input` is standard input as bytes, ending with it; `serve.respond { "cause" }` with a `stream<u8>` writes to standard output. The answer is `{ "exit": 0, "error"?: Label }`, `error` on standard error. `--help` is made from `args`. A run opens only the accounts of an argument with `opens = "account"`, else the one used last; one without a session never connects. With the window open the run ends with 1 and says so on standard error, naming the plugin's listener. Lines over 16 MiB are the plugin's to drop. The commands of the plugins that come with Parlo are theirs, also while those are off; a package that wants one another plugin has is refused. Only the command's plugin and those with a hook run; what the others had in the line stays there until the window opens (D6).

### 2.13 New starting values (S10)

| What | Value |
|---|---|
| `client-token` at most; ticket's answer kept | 200 bytes; 7 days (phase 5) |
| Files held by open tickets, per plugin and account | 1 GiB |
| Parts sent by a plugin in a day, per account; to one chat | 200; 60 |
| Parts of one send without a confirmation, past it `too-large`; open tickets per plugin and account, past it `rate-limited`, retryable | 100; 1,000 |
| `process.file` | 7 days |
| Record key; schedule key | 512 bytes |
| One request (64 KiB for the others): `outbox.send`, `http.fetch`, `process.run`, `composer.compare-and-set`, `ui.set`, `ui.open` | 1.25 MiB, as `store.batch`: a WhatsApp text alone may have 65,536 characters |
| `http.fetch`: blobs, answer, time | 64 MiB, 16 MiB, 5 minutes |
| `llm.transcribe`: `timeout-ms` | default 2 minutes, at most 5 |
| Session trees; all of a plugin | 512 KiB and 5,000 nodes; 8 MiB |
| Stored `timeline-band` | 128 KiB |
| Call sound waiting for an instance | 30 s |
| Open requests per listener; body read ahead | 32; 64 KiB |

### 2.14 What 5b takes from here

`outbox.batch` makes tickets of this shape, and its `until` ends a part as `cancelled`; `blocked-by` says why a part waits. `queue-item` uses `item` as `timeline-band` does. Setting types `labels` and `chats` are `choices` over the host's own lists. `app.started`, `host.info.time-zone` and `media.open` come earlier than 5b planned. A label batch is a row of `forward.destination`. The modes add nothing.

## 3. What `Content` gains

Flat fields, all optional but the first of a kind. A reader treats an unknown kind as `unsupported`. `previous` of the change log, `messages.*`, `message.stored` and `MessagePreview` use the same type; `when.kinds` takes these names.

| Kind | Fields; **new in bold** | Who needs the new ones |
|---|---|---|
| `text` | `text` | |
| **`interactive`** | **`text`** | CF, MH, MCP; translation 13 |
| `image` | `caption`, **`mime`, `size`, `width`, `height`, `here`** | ET, CF, MH, MCP |
| `video` | `caption`, `seconds`, **`mime`, `size`, `width`, `height`, `here`, `gif`, `note`** | ET, CF, MH, MCP |
| `audio` | `voice`, `seconds`, `mime`, **`size`, `here`, `waveform`** | ET, CF, MH, MCP |
| `document` | `name`, `caption`, `mime`, **`size`, `here`** | MH, MCP |
| `sticker` | **`mime`, `size`, `width`, `height`, `here`** | MH, MCP |
| **`sticker-pack`** | **`name`, `caption`** | ET, MH, MCP |
| **`location`** | **`latitude`, `longitude`, `name`, `address`** | ET, CF, MH, MCP |
| **`live-location`** | **`latitude`, `longitude`, `accuracy-m`, `ended`** | ET, CF, MH, MCP |
| **`contact`** | **`name`, `vcard`** | ET, CF, MH, MCP |
| **`poll`** | **`question`, `options`** | ET, CF, MH, MCP |
| **`group-invitation`** | **`name`, `caption`** | MH |
| **`call`** | none | CT, MCP |
| **`disappearing-timer`** | none | MH, MCP |
| **`phone-only`** | **`live-location`** | CF, MH, MCP |
| **`revoked`** | none | MH, MCP |
| `unsupported` | none; the words are in `Message.summary` | ET, MCP |

- `size` is what the sender declared, absent when they did not. `here`: the file is on this computer; it is a state, not content, and changing it is no edit and drops no tree. `note`: a round video. `waveform`: 64 numbers. `vcard` is the card as sent: external tools takes every number from it.
- A motion photo is an `image`, its file the photo. Never here: a path, a download key, the preview picture's bytes.
- `sender-name`, `view-once`, `quoted`, `forwarded`, `edited`, `at`, `status`, `summary` belong to the message, not to its content.

## 4. What must survive

S8 as written would delete, or lose, more than the user asked for. Rules of the host:

**1. A call has one identity, whatever row shows it.** `{ account, chat, call }` owns records and keys trees, in `message-band` and `call-band`.

Why: Parlo files a call as `zapfast-call-<call id>`. When the phone's own message for it is stored, `retire_local_call_twins` deletes Parlo's row, and `settle_group_call_entry` deletes a group call's notice from its caller's chat. Both go through `delete_message`, which takes records and trees along. It is worse than CT5 says: when the phone's message comes first, `call_entry_near` stops Parlo's row from ever being filed, and after a kill during the call there is no row until the phone's log arrives.

- The host keeps `(chat, call, began, from-me, entry)` for each call it ran; `entry` is the message that stands for it, or none yet. Every function of `src/backend/worker/calls.rs` that files, finds or retires a call entry points it, in the same transaction, and **before** the deletion: `data::lifecycle::call_entry(connection, chat, call, entry)`.
- The entry is that of the call id; else the nearest in time of the same chat and side within 120 s, one entry per call, worked out again when another entry of that window is filed. Two calls within two minutes so end each with its own.
- `message_deleted` of a row that no call points at removes nothing. Deleted by the user, it takes the call's records and trees.
- A message ref that names a call entry, old or new, is resolved to the call, so a transcription that finishes after the phone's row came is stored and not refused as `gone`.
- A call with no entry lives with its chat: clearing or deleting the chat, or unlinking, removes it. The sweep at open leaves it alone.

**2. Deleted for everyone is an edit, not a deletion.** The row stays with other content, so its records stay (message history's are the point of it) and its trees stop being drawn, by S7. Deleting it here removes both.

**3. A cleared chat keeps its `choices`** as it keeps its other settings (2.5). No record gets an exception from a clear.

**4. A file that a record names is not the cache's.** Emptying the media cache leaves it, and the row in Settings says how much plugins keep. The plugin's page has a button that deletes it.

**5. What a ticket or an accepted confirmation needs stays** until it ends or its 24 hours pass, also over an update and a restart; not over a cleared or deleted source chat for a confirmation, nor an unlinked account for either.

**6. A pointer is not content.** A bot's chat id, or a job, is a record of the chat or of nobody as its author chose, and goes by the plain rules. The files in the recordings folder are the user's: nothing in S8 touches them.

The insertions, not proven with `--stage trial`:

| File, function | Insert |
|---|---|
| `src/backend/worker/calls.rs`, `emit_call` and `file_finished_call` | the call's row, and `call.changed` after the commit |
| the same, `file_call_entry_with_source` | after the insert, and where `call_entry_near` finds another entry |
| the same, `retire_local_call_twins`, `settle_group_call_entry` | in the loop, before `delete_message` |

## 5. Every gap

How: **N** a name or field, **R** a rule of the host, **D** accepted as a difference, **O** the owner decides.

### External tools

| Gap | How | Closed by |
|---|---|---|
| 1 tools in Settings | N, R | `list` with ids, `shown-when`, `secret` with its state; the address rule (2.5) |
| 2 choice per chat from the user's list | N | `choices` (2.5) |
| 3 Parlo starting | N | `app.started`; the plugin marks what waited as interrupted, or goes on reading the bot's chat |
| 4 `forward.destination` | N, R | rows with `prompt`, `forward.confirmed`; the prompt's life is the host's (2.7) |
| 5 what a message says | N | `Message`, `Content`, and `copy` for the line itself; `host.info` |
| 6 app lock during a send | R | a lock voids the confirmation as `cause` of a request or command (2.6) |
| 7 the account's own number | N | `chats.accounts`, `id` |
| 8 `http.fetch` | N, R | 2.6 |
| 9 `process.run` | N, R; O for wrapper scripts | 2.6; `{ "file" }`, `process.file` for 7 days; question 1 |
| 10 box of a closed chat | N, D | `compare-and-set` on a draft; an answer that finds the box in use becomes a `timeline-band` with Copy and Approve |
| 11 `composer.mention`, `intercept` | N, R | items, matching, `line`, `kinds = ["text"]`, `on-error = "park"` without Send (2.7) |
| 12 keys of `timeline-band` | N, R | `item`, `at`; when it scrolls (2.8) |
| 13 what is on screen | N | `ui.toast { chat }`, `chat-badge.tip` |
| 14 `message.stored` | N | `at`, `edited`, `unread` |
| 15 automatic reply | N, R | `reply-to`, `band`, the codes, part states |

### Cross-account forward

| Gap | How | Closed by |
|---|---|---|
| 1 the confirmation | N, R | `forward.confirmed`; never again once accepted |
| 2 `client-token` | N | in phase 5; a copy handed over before a trap is found, no longer "may not have been sent" |
| 3 the row | N, R | `account`, `note`, `accepts`, `else`: the host reads the selection, no plugin is asked |
| 4 content of a send | N, R | parts and the composer's fallback (2.2) |
| 5 several copies as one | N, R | `parts`, one ticket per chat |
| 6 one upload per file | R | rule 4 of 2.2; it also carries a cancel to the next chats |
| 7 status values | N | part states; `parked`; an error means no ticket |
| 8 blocked, read-only | N | codes, with the app's words in `detail.reason` |
| 9 `messages.read` | N | 2.1, `view-once` on every message |
| 10 `ready` at every start | N | `app.started` |
| 11 arguments of a `Label` | N | a `Label` as argument (phase 4), `{kinds}` by the host, `host.info.locale` |
| 12 edited since | N, R | `of`, `changed` |
| 13 a removed account | N, R | `account.changed` starts the instance; else `chats.accounts` on `app.started` |

A copy that a guard parks: the forward ends for that chat with "waits for your answer in {chat}", and the card is there.

### Message history

| Gap | How | Closed by |
|---|---|---|
| 1 fields of an entry | N | 2.3; blobs, which a record takes over |
| 2 the log when the setting goes off | R | emptied in that transaction; `settings.changed` comes last |
| 3 `seq` never again | R | 2.3 |
| 4 local time in a tree | N | `{ "at", "style": "moment" }` (phase 4) |
| 5 the preview picture | N | `blobs.thumbnail`; `MessagePreview` with `caption` |
| 6 a field for one choice | N | `shown-when = { setting = "retention", is = "other" }` |
| 7 size of a band | R | session trees of 512 KiB; past it, without the diff |
| 8 no tree after a change | R | every entry is delivered, our own deletions too |
| 9 kept files at their limit | N | `full`; the version is kept without its file |
| 10 adoption | N, R (D3) | item `message-history.versions`, oldest first: `{ message, number, kind: "edited" \| "deleted", content, at, blobs? }`, `blobs` as in an entry of the log. A row becomes a record under `legacy_key`. `message_history` is `enabled`; `message_history_days` is `retention` (`7`, `30`, `90`, `null` as `never`), else `other` with `days` |
| 11 emptying the cache | D | kept files stay; Settings says so (4) |
| 12 two edits in a batch | R | two entries |

The band's smaller type: `Text { small }`.

### HTTP API

| Gap | How | Closed by |
|---|---|---|
| 1 listener settings | N, R | 2.12 |
| 2 the host's refusals | N | `refusal`; `public` with a method; slashes |
| 3 `chats.accounts` | N | ids of today, `state` |
| 4 kind `http` | R | 32 open, the body held back by its reader |
| 5 a chat from an address | N | `chats.lookup-phone { ask: false }` |
| 6 kept files | N, R | `media.create` from a stream; a record, then the ticket, hold it; 1 GiB in tickets |
| 7 version | N | `host.info` |
| 8 `outbox.status` | N | `pace`, `attempts`, `parts`, 7 days |
| 9 `outbox.withdraw` | N | `{ withdrawn, ticket }` |
| 10 order and retries | N, R | `retry: true` inside the ticket, which keeps its place |
| 11 content of a send | N, R | 2.2; the token is looked up first |
| 12 when a ticket changes | N | `ticket.changed` |
| 13 pacing settings without a control | O | question 2 |
| 14 a guard that parks | N | `if-parked: "fail"`: the job is `failed`, `rejected`, "Held by a check in Parlo" |
| 15 locked chats | R, D | rule 9 of 2.2: as a number that is not on WhatsApp. Today it sends to them |
| 16 refused for its rate | N | `rate-refused` |
| 17 record keys | R | 512 bytes of any text |
| 18 adoption | R (D3) | a queued job becomes a queued ticket, token the job's id, with its plan, attempts, `retry-at` and message id; one left `sending` is settled by the archive, `sent` or `unknown`; a finished one an ended ticket for the rest of its 7 days. Job ids and keys stay as records |

**The queue is the host's line.** A job is a record that names its ticket; `outbox.send` is called at once, when the job is stored, and the job's state is read from the ticket. `line/`, `reserve_http_send`, `settle_http_job` and `recover_http_job` of the core are then not needed; the count for `queue_full` is that of jobs whose ticket has not ended.

### Call transcription

| Gap | How | Closed by |
|---|---|---|
| 1 a frame | N | the table in 2.11 |
| 2 mute; the first words | R | silence before the queue; 30 s kept |
| 3 `call.changed` | N | 2.11 |
| 4 an instance that dies during a call | N, R | the event again after `ready`, 30 s of sound, the open stream keeps it alive; the second file is part of the same call: `AudioPlayer.sources` |
| 5 the entry changes its id | R | 4 |
| 6 at each launch | N | `app.started` |
| 7 key of `call-band` | N | `{ account, chat, call }` |
| 8 pause in the host | N | `calls.pause` |
| 9 the notice | R | each time it is turned on, the host's words |
| 10 turned off during a call | R | `when` is judged at setup |
| 11 `folder` | N, R | `default`; earlier folders stay readable |
| 12 local time | N | `host.info.time-zone` |
| 13 a part as a blob | N | `files.open`, `media.open` in pieces, `media.create` for each part; so no part is ever written in the user's folder. `llm.transcribe { timeout-ms: 300000 }` |
| 14 dates and lengths | N | `Label` arguments `at` and `seconds` |
| 15 save a copy | N | `files.save-as` |
| 16 adoption | R (D3) | rows name chat, call and start, which is the call's identity (4): nobody has to look for an entry |
| 17 someone's words in a `Label` | N, R | `verbatim`, and arguments never translated (phase 4) |

### MCP

| Gap | How | Closed by |
|---|---|---|
| 1 accounts | N | `chats.accounts` with `state`, `open`, `default` |
| 2 `chats.list` | N | `Chat` |
| 3 `messages.query` | N | 2.1, 3 |
| 4 `chats.contact` | N | 2.1 |
| 5 sends | N, R | `cause`, `outbox.status { wait-ms }`, codes; parked is `held`, late is withdrawn |
| 6 files | N, R | `files.open` with a whole path, its codes, a blob for `outbox.send`; the plugin picks the kind from `mime`; `folder` with `multiple` and `env` |
| 7 `manage.mark-read` | N | `{ unread }` |
| 8 the listener's page | N | `links`, `help`, `token = "waivable"`, `port` |
| 9 `serve` and `cli` | N, R | 2.12 |
| 10 time zone | N | `host.info` |
| 11 version | N | `host.info` |
| 12 a number whose chat is locked | R | `chats.lookup-phone` and rule 9 of 2.2 answer the same |

### Found on the way, in no `PARITY.md`

| What | Closed by |
|---|---|
| A tool may answer 64 KiB, and a stored tree ends at 32 | 128 KiB for `timeline-band` |
| Orca reads the message from a file (`--body-file`), which no draft can write | `{ "file" }` in `args` |
| A call whose own entry is never filed (the phone's came first, or a kill) | 4 |
| A second MCP send waits up to 25 s for the first one's interval, longer than the 20 s a tool waits today | difference 4 |
| What disabling a plugin does to its queued sends | rule 10 of 2.2 |

## 6. Build order

What each step gives, and what may go on beside it. From phase 4, all of it needs `ui.toast`, `settings.changed`, `Label` arguments, `messages.read` and `chats.get`; B and C also `dialog`, and nothing of the send pipeline, so they need not wait for it; D to H need tickets, and E the hooks.

| Step | Builds | Needs | Then possible |
|---|---|---|---|
| A | `Content` and `Message` whole, `app.started`, `schedule`, `host.info`, `chats.accounts`, `account.changed`, `if-absent`, `blobs` on records, `cause` | those names of phase 4 | |
| B | the change log, `shown-when`, `MessagePreview`, `List`, `Text` additions, larger session trees | A | **message history**, whole |
| C | the call's identity (4), `call.changed`, `calls.*`, `call-band`, `media.create` and `open`, `folder`, `files.*`, `AudioPlayer` | A | **call transcription**, whole |
| D | `outbox.send` with parts, tokens and credit, `ticket.changed`, `forward.destination` | A | **cross-account forward**, whole |
| E | `list`, `secret`, `choices`; `http.fetch`, `process.*`; `composer.mention`, `when.mention`, `intercept`; `timeline-band`, `chat-badge`, `compare-and-set`, `ui.copy`; shared records | A; D for the Forward dialog | external tools without automatic answers |
| F | the pacing ledger and page, the caps, `retry`, `pace` | D | **external tools**, whole |
| G | listeners, `serve`, `chats.lookup-phone` | A; C for `media.create` | health, queue and description of the HTTP API |
| H | `chats.list`, `chats.contact`, `messages.query`, `manage.mark-read`, `cli` | G | MCP reading only |
| | F and G together | | **HTTP API**, whole |
| | F, H and `files.open` of C | | **MCP**, whole |

- **After A, steps B, C and D share no name and go side by side**, and so do their three features. E starts beside them; only its Forward rows wait for D.
- After D, F and G go side by side; then HTTP API and MCP do.
- They meet in files of upstream, not in names: B and D in `worker.rs` (`revoke_here`, the sends), C in `worker/calls.rs` and `calls.rs`, D and E in `ui/dialogs.rs`, E alone in the composer and the transcript. One person at a time per file.
- Call transcription depends on nothing else of phase 6, so it can leave its branch during phase 5. The HTTP API leaves last of the sends, and until then its branch keeps a ledger of its own (P2).
- What may start now, in the cores: seconds to milliseconds at the edge; `Record.audio` as a list of files in CT; one ticket per chat in CF, so `begun` becomes "handed over" and `lost` is asked by token; HA's job as a view of a ticket; `choices` in place of `allowed` in ET.

## 7. A crash in each

"Killed" is Parlo's process, at the point marked with ✂.

### External tools: a contact's mention

1. `message.stored` with `unread` and `mention`, in a chat whose `choices` has the tool. One batch stores the hour's count and `auto/<message id>` as `asking`, `if-absent`.
2. `http.fetch`. ✂ Next launch, `app.started`: the record says `asking`, so the question may have arrived. It is not asked again. The record becomes a `timeline-band`, "@CRM did not answer Ada's mention: Parlo was closed".
3. The answer comes: the record becomes `answered`, with the text. ✂ Before `outbox.send`: on `app.started` the plugin sends with the token `auto/<message id>/1`, if the question is less than 10 minutes old; else the bubble.
4. `outbox.send { reply-to, band, client-token }`. ✂ After it: the same token gives the same ticket. Its part says `sent`, `unknown` (the bubble says it may have gone) or `failed`.

A question typed by the user: the note and its bubble are stored inside `intercept`, before `stop { restore: none }`. ✂ In between: the ticket of phase 4 still has the text, parked, with Edit and Delete; the plugin finds a note with no answer and marks it interrupted. An answer from an Orca bot goes on: the record has the bot's chat and the message's mark, and reading starts again.

### Cross-account forward: five messages to three chats

1. `forward.confirmed`, `d_9`. The plugin stores `job/d_9` (ids, titles) and answers; the dialog closes. ✂ Before the answer: nothing was accepted, nothing goes, and the plugin drops a job whose cause is `cancelled`. If only the instance trapped, `d_9` comes again; until it is answered `outbox.send` says `needs-gesture`.
2. `messages.read`, `media.ensure-local` for each file. ✂ On `app.started` it starts over from the ids.
3. `outbox.send` per chat: token `d_9/0`, `d_9/1`, `d_9/2`, five parts each. ✂ After the second ticket, with two parts of the first sent and the third in flight.
4. Next launch. The host settles the third part by the archive: `sent`, or `unknown`, never sent again. Parts four and five surely did not leave and go when the account connects, in order; the second ticket too.
5. The plugin reads the messages and files again, waits for `connected`, and calls `outbox.send` with the three tokens: two give their tickets, the third is made, on the credit that is left. A message edited meanwhile gives `changed` for that chat.
6. `ticket.changed` until the three ended; one toast; the job is deleted. A kill now repeats at most the toast.

### Message history: a photo deleted for everyone

1. The transaction writes `revoked` and entry 4182, which names the cached file. ✂ Before the commit: the row is unchanged, and the deletion comes again from the phone.
2. After the commit the file is linked into the host's folder, then the cache drops its copy. ✂ In between: the next open links what the entry names, before anything clears the cache.
3. The entry is delivered. ✂ It is delivered again.
4. One batch puts `v/<time>/<seq>` with `if-absent` and both blobs; then `ui.set` for the menu. ✂ Before the answer: delivered again, `exists`, which is a success, and the menu is set again.
5. The setting is turned off. The log is emptied, the entry in flight ends, `settings.changed` arrives and the plugin deletes `v/` in every account. ✂ In the middle: on `app.started` `expired` finds the setting off and deletes the rest.

### HTTP API: a photo

1. `POST /v1/messages`. The body streams into `media.create`. ✂ No job, no answer to the client, the blob goes with the instance.
2. One batch: `job/<id>` with text and blob, `key/<idempotency key>` with `if-absent`. `exists` gives the first job, 202. ✂ After it: the client has no answer, but on `app.started` a job without a ticket is sent with its id as token. If the client repeats the request with its key, it gets that job.
3. `outbox.send { client-token: "<id>", retry: true, if-parked: "fail" }`; the ticket holds the photo, the record lets it go; 202 with `Location`. ✂ The ticket stands in the line and prepares, or goes on preparing, after the restart.
4. The send is reserved and the ticket is `sending`. ✂ Settled by the archive: `sent`, or `unknown`, which the API calls `outcome_unknown`. The reservation stays counted.
5. `ticket.changed`: the job's record takes the end; `GET` reads the ticket for 7 days.

### Call transcription: killed during a call

1. `call.changed { active, audio }`. The plugin stores `state: recording` under the call, writes the `.json`, opens `calls.audio` and `files.create`, and sets the pill.
2. ✂ The process dies: the file has all but the last second. The call ends; Parlo filed no entry.
3. Next launch, `app.started`: `files.list` finds a `.json` that says `recording`. `files.open` and `duration` give the length; it becomes `transcribing`, or `recorded` with transcription off.
4. Each ten minutes become a blob and an `llm.transcribe`; finished parts are kept in the record. ✂ Here: it goes on from the part that was missing. The request in flight is asked again: it costs money, but tells nobody anything twice.
5. The transcript is stored under the call and the band is set, still with no entry. When the phone's log arrives the host points the call at that entry, and the band is there.

When only the instance traps, during the call: after `ready`, `call.changed` comes again, sound of the last 30 s waits in the queue, and a second file of the same call begins.

### MCP: `whatsapp_send_message` over HTTP

1. `http` delivery `d_70`. `chats.lookup-phone`, then `outbox.send { cause: "d_70", reply-to }`.
2. The instance traps ✂ before the send was reserved: the delivery is over, the ticket ends `cancelled`, the client gets 503, and nothing leaves later. After it: the part goes on to `sent` and the client sees 503. An agent that asks `whatsapp_get_messages` sees the message.
3. Parlo is killed ✂: the same at the next start. A ticket whose cause is gone and that was not reserved never leaves; one that was is settled by the archive. The plugin has nothing to resume, and its sessions answer 404, so clients open new ones.
4. Without a crash: `outbox.status { wait-ms }`. Sent: `sent`. In flight: `pending` with the message id. Still waiting: `outbox.withdraw`, and an error that says it was not sent and when to try again.

## 8. Differences and questions

### Accepted differences, besides P2

1. An answer that finds the message box in use becomes a bubble with Copy and Approve (ET10).
2. A renamed tool keeps its chats: its id did not change. Today it is a new one, checked nowhere.
3. A new bubble no longer jumps to the end while the user reads older messages.
4. MCP: a second message soon after the first waits for the interval, up to 25 s at the recommended values. The plugin waits 45 s instead of 20 and then takes the message back. In the same chat the interval is up to 60 s, so there it is taken back, with the time to try again.
5. HTTP API: a number with no chat is first checked with WhatsApp; a locked chat ends as one that cannot be reached; a message that a guard stops is `failed`. Job states are otherwise those of today.
6. An Orca bot can open a file for 7 days; today, until the media cache is emptied.
7. Emptying the media cache leaves what message history keeps.
8. A forward goes on after Parlo was closed, within 24 hours of the click. Today it is lost in silence.
9. `User-Agent` is `Parlo/<version>`, no longer `ZapFast/<version>`.
10. Clearing a chat removes its calls' transcripts from the archive; the files and the list stay.

### Questions for the owner

No gap needed an invariant to be weakened. These five are open; until they are answered, the recommendation holds.

1. **May the program a user approves be a script?** D5 refuses "interpreters". Orca installs `orca.exe` on Windows; on Linux and macOS it was not checked. Recommended: a script with its own `#!` line is accepted if the user approved its path and no plugin can write to it, since the plugin cannot choose what runs; `.cmd` and `.bat` stay refused.
2. **Who can still change the finer pacing values** adopted from the HTTP API (typing speed, waits between tries, tries)? D5 keeps them out of the page. Recommended: they can only be put back to the recommended ones; whoever tuned them by hand loses the way to change them.
3. **May Parlo ask WhatsApp whether an unknown number exists before the HTTP API's first message to it?** It is one more query than today, at most 20 a day. Without it, a send to a locked chat would fail faster than one to a number that does not exist, and tell the client that the chat is there. Recommended: yes.
4. **Parlo or ZapFast** in `swagger.json`, in the texts of the HTTP API and in MCP's `serverInfo` (`zapfast-mcp`)? Clients may compare them. Recommended: Parlo in the texts people read, the names programs match as they are.
5. **`Access-Control-Allow-Origin: *` on a public route.** D6 refuses `*` among extra origins and lets public routes skip the `Origin` check, since they hold no user data. `/swagger.json` sends that header today, so that a Swagger page can read it. Recommended: allowed as the plugin's own header on a public route, never in `origins`. If it is not, the description must be downloaded first.

### What the host does where this said nothing

- The anchors are `listeners@1` and `cli@1`, as every draft: `[[contributes."listeners@1"]]`, `host.has("anchor:listeners@1")`.
- The checks go in this order: `Host` 403, `Origin` 403, token 401, size 413, app lock or no answer 503. A public route needs no token and no `Origin`, but the right `Host` and no app lock.
- On an address of every interface (`0.0.0.0`, `::`) the names of the computer are not known, so `Host` is not looked at; the token is always needed there.
- A page whose origin the manifest lists is let in with the token, and the host answers its browser's preflight. Without a token no page is let in, be it one whose browser only says `Sec-Fetch-Site`.
- An `http` or `cli` delivery has no deadline while somebody waits, and the usual one once they left.
- WhatsApp is asked for at most 30 numbers in an hour, by plugin and account. That a number a send goes to exists is asked apart: one at a time, once it is that send's turn. An answer that does not come is asked for again after 5 seconds, then 15, a minute, 5 and 15 minutes, and the others go on meanwhile, as do those to chats that are here while WhatsApp refuses to look up any number; only WhatsApp's "no" ends the send.
- What a plugin sends ends when the user turns it off or removes it, also in an account that is not open then: it ends there before anything of the plugin can leave, however much later that is. When it cannot run for another reason (broken, safe mode, its package gone, the list not readable) its sends wait for it, and nothing the user writes waits for them. What the user confirmed still ends with its 24 hours, and what they released on its card goes as their own.
- `llm.transcribe` takes `timeout-ms` (two minutes, at most five), and says `{ "empty": true }` in `detail` when nobody spoke.
- An update waits while the plugin has the sound of a call open.
- A command opens only the accounts it names, or the one used last, and no listener. What the HTTP API had queued stays until the window is open, and no adoption is finished.
- At the switch, gap 18 as it was built:
  - The consent says how many messages wait and that they are sent once it is allowed, and has a switch that cancels them instead. Nothing leaves before.
  - One that never left goes on as the ticket `http-<job id>`, with its place, tries, `retry-at`, message id and preparation. A try counts as not left only when the old branch queued the message again, which it did for errors that say so, and the archive does not still wait for an answer to it.
  - One that may have left is `unknown`. So is one older than seven days, as in the plugin.
  - One whose chat was cleared since is `cancelled`. One to a chat the phone locked ends as a number that is not on WhatsApp, one to a chat the plugin may not use and one whose file is gone as `failed`.
  - It is one transaction for each account, with a mark of the last place in the old line. Ended Parlo in between, either all of it was done or none. The old rows stay, but those that waited read as `cancelled` there, or an older Parlo that is started again would send them too. One that cannot be read stays as it was. What such a Parlo queues afterwards is taken over at the next start, whatever the user answered about what waited then, and the plugin files its keys; what it sent counts for the pace as soon as the archive opens. It brings no pace and no limits, which an account linked since has as every other. A message whose key has one here already leaves once: one of the two is `cancelled` while both wait, and when the older Parlo sent it, or may have, the one here ends the same way.
  - The limits of what plugins send without a click are raised to what the HTTP API sent a day, if it was on, and the consent says so. So is that it goes on answering while an app lock is set, as it did. Days on which it sent at any hour and slept at night get the recommended hours, since the host has no other sleep.
  - When the keyring is locked at that moment nothing is taken over, the listener does not open and no new token is made. It is tried again whenever a plugin with a listener starts or its page changes one, and at the next start.
  - Unlinking an account deletes its old rows and files: they were for that number.
- `legacy.read` has `account`: only that account's rows, at once, and `unavailable` while it is not open. A program's first request for an account does not wait for the others.

## 9. The names in the SDK

Steps A, B, D, E and F are behind the feature `phase-5`, steps C, G and H behind `phase-6`, which includes the other.

**The feature `phase-5`** of `parlo-plugin` and `parlo-plugin-types` turns them on. Without it every type is as in phase 4, so a plugin written before builds with no change: its `match` over `Content`, `Event` or `UiKey` still names every case. The JSON is the same either way. The host turns it on when it takes these names in; its own literals then need the new fields.

```toml
parlo-plugin = { path = "../sdk/parlo-plugin", features = ["phase-5"] }
```

| Kind | Literals, as the manifest, the JSON and `host.has` write them |
|---|---|
| Function, in a package of its own | `schedule.set`, `composer.compare-and-set`, `http.fetch`, `process.run`, `process.file` |
| Function, in the draft package of its interface | `chats.accounts`, `outbox.send`, `outbox.withdraw`, `ui.copy` |
| Event | `app.started@1`, `account.changed@1`, `message.edited@1`, `message.revoked@1`, `ticket.changed@1` |
| Hook | `intercept@1` |
| Kind of delivery, with the name that causes it | `schedule.due` (`schedule.set`), `forward.confirmed` (`forward.destination@1`) |
| Anchor | `forward.destination@1`, `composer.mention@1`, `timeline-band@1`, `chat-badge@1` |
| Component | `MessagePreview@1`, `List@1` |
| Setting type | `list@1`, `secret@1`, `choices@1` |

**Fields of something older** have no revision in the JSON. A host that does not know one ignores it, which is harmless for `small` and not for `if-absent`, so `host.has` answers for them under a new kind of name, `option:<where>.<field>@1`. A Parlo of phase 4 answers `false` to it:

| Name | Covers |
|---|---|
| `option:host.info.version@1` | `version`, `os`, `time-zone`, `env` |
| `option:messages.read.details@1` | the whole `Message` and `Content` (2.1, 3) but `copy`, in `message.stored` too |
| `option:messages.read.copy@1` | `copy` |
| `option:media.ensure-local.mime@1` | `mime`, `size`, `extension` |
| `option:store.batch.if-absent@1` | `if-absent`, `if-present` |
| `option:store.batch.blobs@1` | `blobs` |
| `option:store.batch.share@1` | `share`, `state`, `source`; `type` in `store.list`; `[[provides]]`, `[[consumes]]` |
| `option:Text.small@1` | `small`, and `background` and `strike` of a span |
| `option:Stack.align@1` | `align` |
| `option:ui.toast.chat@1` | `chat` |
| `option:when.mention@1` | `mention` in a `when` |
| `option:settings.shown-when@1` | `shown-when` |
| `option:settings.list@1`, `option:settings.secret@1`, `option:settings.choices@1` | the setting types |

The new forms of `outbox.status` and the state `ended` come with `outbox.send`. A manifest key an older Parlo does not know (`mention`, `shown-when`, `[[provides]]`) makes it refuse the manifest, as it should.

Capabilities a manifest has to name: `messages:send`, `composer:edit`, `net:http` (`user-origins`, `lan`), `process:exec` (`commands`). The events and anchors above imply `messages:read`.

**The feature `phase-6`** adds:

| Kind | Literals |
|---|---|
| Function, in a package of its own | `media.create`, `media.open`, `files.list`, `files.open`, `files.create`, `files.write-atomic`, `files.save-as`, `files.open-external`, `calls.audio`, `calls.pause`, `serve.input`, `serve.respond`, `manage.mark-read` |
| Function, in the draft package of its interface | `chats.list`, `chats.contact`, `chats.lookup-phone`, `messages.query` |
| Event | `call.changed@1` |
| Anchor | `call-band@1`, `listeners@1`, `cli@1` |
| Component | `AudioPlayer@1` |
| Setting type | `folder@1` |
| Kind of delivery, with the name that causes it | `http` (`listeners@1`), `cli` (`cli@1`) |
| Option | `option:Label.seconds@1`, `option:store.batch.call@1` (a call as owner), `option:chats.get.details@1`, `option:settings.folder@1`, `option:hook.sender@1` (`sender` of a hook: a plugin makes the send; and its `created-at`), `option:plugin.one-switch@1` (its listeners are open while it is on, `calls:audio` needs no `setting`, and an update that takes its own switch away starts nothing) |
| Capability | `calls:audio`, `files:folders`, `contacts:lookup`, `chats:manage` |

- Listeners and commands stand under `[[contributes]]`, so they are written as the anchors are: `[[contributes."listeners@1"]]`, `[[contributes."cli@1"]]`, and `host.has("anchor:listeners@1")`. The sections above leave the revision out.
- `media.open`, `calls.audio` and `serve.input` answer a stream, so `media` is in a draft package although it is also an interface of the kernel.
- The frames of `calls.audio` are read and written by `Frame` and `Frames` of `parlo-plugin-types`, and `calls::clock_us` of the SDK reads the clock they are timed by.

**Whom the decisions of 2026-12-29 touch**

| Decision | Whom |
|---|---|
| `if-present`; no `if-version`, no `record.changed`; `too-large` for records; only known types are shared | the host's records, external tools |
| The order of link, commit and drop; a deletion made here waits for WhatsApp | the change log |
| `needs-gesture` for a confirmation not answered yet; `gone` for a token that never was | sends, cross-account forward, external tools |
| `chat`, not `ref`, in `Chat` | step H, MCP |
| No `url` type, a `secret` is an address, header values are texts, `<address>`, no `Location` | the host's exits, external tools |
| Requests of 1.25 MiB | the host's runtime (`most` in `runtime/link.rs`) |
| The host's own arguments in a label (`{kinds}`, `{account}`, `{name}`) | the host's check of trees |
| A typed `integer` over 1,000; spans count as bytes | the host's settings and trees, message history |

## 10. Stories

What `parlo plugin test` needs for these names. **A proposal in text: no Parlo reads any of it yet,** and `plugins/README.md` has what works. Whoever builds a step of section 6 in the host adds its rows here to `src/plugins/story/`. The rules of today hold: an unknown key is an error, a check waits up to ten seconds, what is left out is not looked at, inside a table such as `json` too.

**Before the steps**

| Block | Step | Keys |
|---|---|---|
| `env` | A | a table of variables, for `host.info` |
| `[[accounts]]` | A | `id`, `name`, `number`, `state` (`connected`), `open` (`true`). Without any there is one, `1`. The first is on screen |
| `[[chats]]` | A | also `account`, `name`, `can-write`, `blocked` |
| `[[messages]]` | A | `kind` takes every kind of section 3, and `content` the other fields of that kind as a table; also `from`, `at`, `edited`, `view-once`, `unread` (`true`), `quoted` |
| `[[shared]]` | E | a record of another plugin: `type`, `writer`, `active`, `message` or `chat`, `state`, `value` |
| `[[http]]` | E | the answers of `http.fetch`, in order: `status`, `content-type`, `body`; or `fails` with a code |
| `[[processes]]` | E | those of `process.run`, in order: `exit`, `stdout`, `stderr`; or `fails` with a code |
| `[[outcomes]]` | D | how WhatsApp takes the parts that are sent, in order: `state` (`sent`, `failed`, `unknown`), `code`, `retryable`, `rate`. Without any, all are `sent` |

A `list@1` in `[settings]` is an array of tables with an `id` of the story's choice; a `secret@1` is any text, which only the host sees; a `choices@1` in `settings` of a chat is an array of those ids. A chat without a `name` is called by its id.

**What happens**

| Step | Build step | |
|---|---|---|
| `starts = { account }` | A | the archive of an account that was not `open` opens: `app.started` |
| `account = { id, state }` | A | its state changes; `state = "removed"` unlinks it, an `id` that is not there links a new one |
| `passes = { days, hours, minutes, seconds }` | A | the story's clock goes on, the one the plugin reads too: schedules, the pace, the 24 hours of a confirmation. Nothing waits for real |
| `changes = { message, text }` | B | an edit arrives from its sender; for one of ours, from another device. `edit` stays the user's own |
| `revokes = { message }` | B | its sender deletes it for everyone. Its file goes with the entry, unless the message is `missing` |
| `deletes = { message }` | B | the user deletes it here |
| `forward = { from, messages, row, to, prompt }` | D | the user confirms the Forward dialog: `row` is the id of a row, `to` chats |
| `types = { chat, text }` | E | the message box holds this |
| `locks = true` | E | the app lock closes; `false` opens it |
| `paces = "refused"` | F | WhatsApp refuses for the rate; `"resume"` is the user's click, `"pause"` and `"unpause"` those of the plugins' sends |
| `restart = { how = "close", after = "store.batch", times = 1 }` | A | `times` is 1 when left out. The same as `restart = "close"` or `"trap"`, but later: right after the plugin made that call for the `times`th time from here on, in a delivery or in a task that goes on after one, and before it hears the answer. Written before the step that causes the call. The kills of section 7 are written with it |

**What must then hold**

| Step | Build step | |
|---|---|---|
| `menu`, `band`, `spot`, `click` | B, E | `at` also takes `timeline-band`, with `item` when there is more than one, and `chat-badge`, whose one line is the tip. A `MessagePreview` is a line, `<image>` with its kind, then its text or caption if it is drawn; a struck span is `~~text~~`; a moment in a label is `{moment}`, since its words depend on the reader |
| `rows = { from, messages, items, refused }` | D | the rows of the Forward dialog for this selection: their labels, or the account's name, and in `refused` a table from a row's id to the reason |
| `dialog = "closed"` | D | how the last `forward` went; otherwise the reason the dialog shows |
| `outgoing = [ { chat, account, kind, text, reply-to, blob, state } ]` | D | the parts plugins sent, in the order they left; `state` is that of the part. `sent` stays the user's own texts |
| `tickets = { waiting, parked, ended }` | D | how many of the plugin's there are |
| `pace = { chat, blocked-by }` | F | why the first waiting send of that chat waits |
| `mentions = { chat, text, items, line }` | E | what is offered for this text, and the line above the box |
| `copied = "..."` | E | the clipboard |
| `box = { chat, text }` | E | the message box or draft of a chat; the plain text stays phase 4's |
| `fetched = [ { url, method, form, json, headers } ]` | E | the requests made so far. `url` is what the setting holds; a file in `form` is its name |
| `ran = [ { command, args } ]` | E | the commands run so far; a `{ file }` is its text |
| `toasts = ["..."]` | A | those shown since the last such step |
| `record` | A | also `account`, for one of an account; and `blobs`, the names of the files it keeps |

A first story per plugin: message history, a photo revoked, `restart` after `store.batch`, and one version with `blobs = ["file", "thumbnail"]`; cross-account forward, two messages to two chats, `restart` after the first `outbox.send`, and four `outgoing`, none twice; external tools, a contact's mention answered once, and one whose `http.fetch` was cut by a `restart`, which is never asked again.
