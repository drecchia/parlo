> **Draft, built.** The host on `feat/plugin-host` offers these names, with their draft revisions (`transform@1`, `ticket-band@1`), so they can be called and may still change. Where a shape differs, `plugins/sdk/wit/plugin.wit` and `parlo-plugin-types` win; `host.has` says what a given Parlo offers. Section 6, adoption, is phase 3's work (D3 in `docs/PLUGINS.md`). The numbered gaps are those of each plugin's `PARITY.md`, on its branch `feat/plugin-<name>`.

# API of phase 4: translation and tone guard

Turns draft D4, D3 step 2 and the lists "What the draft API lacks" of `plugins/translation/PARITY.md` (**T1** to **T17**) and `plugins/tone-guard/PARITY.md` (**G1** to **G21**) into one API. Read against `origin/fork-base` at `ad60bd15`, `origin/feat/translation` at `a24992aa` and `origin/feat/tone-guard` at `7a395b8d`, which are the heads on the remote on 2026-12-28.

Everything here is a draft in the sense of S6: a function lives in `parlo:draft-<interface>@0.0.1`, and an event, hook, anchor, component or option carries its revision in the literal until parity (`ticket-band@1`). The suffixes are left out below, as in the plan; section 3.0 has the literals. JSON keys are kebab-case. Every moment is Unix milliseconds, in a field named `at` or ending in `-at`. No invariant of D3 or D4 is weakened; where a gap could only be closed that way it stays a difference and a question (section 8).

Shared with `phase-5-6.md`: labels, `messages.read`, the ticket's states, `outbox.status`, `host.info`, `cause`, `enabled-when = { setting, is }`.

## What changes in D4's list of names

| Name in D4 | Now | Why |
|---|---|---|
| `outbox.resolve(ticket, continue \| stop)` | `outbox.resolve { ticket, text?, mentions?, cause }`, which only lets the ticket go on | giving the text back is `outbox.restore`; one function, one meaning |
| `outbox.withdraw` | not in phase 4 | no behaviour of either plugin uses it: Cancel and Delete are the host's button. Phase 5 adds it with proposals |
| `restore: none \| original \| text` in `stop` | gone; `stop` always gives back what was typed | only `original` has a user, and `none` would drop what was typed |
| `outbox.get` (asked by G13) | `outbox.status` | the name D5 already has, one phase earlier |
| `ticket?` on `message.stored` | gone; `original?` and `accepted?` stay | nobody reads it |
| `host.locale` | `host.info`, with `locale` | phase 5 and 6 need the time zone too: a field, not a function |
| `digest` in `ui.needed` | gone | the plugin compares a digest of its own, which it stored before the plugin existed |
| `ui.changed`, `Card`, `Toggle`, `Choice`, setting type `number`, `source?` on a finding | not in phase 4 | no user here. `ui.changed` and `source` have users in 5b |
| `composer-band { message, poll }` | two anchors, `composer-band` and `poll-band` | the same chat has a different tree in each place, and a key holds one tree |
| not there | `outbox.status`, `host.info`, a record's and a tree's owner `{ account, chat, ticket }`, `cause`, `accepted`, `answer` on a hook, and the fields of section 4 | each names its gap in section 5 |

---

## 1. The ticket

### 1.1 What gets one

A ticket is the host's record of one send. The gate makes one for a text, an edit, or one composer Send with files (**one** ticket, however many files and pastes), when

- an enabled hook matches it (`kinds`, `when`, scope), whether or not the host may call that hook now; or
- an older ticket of the same chat is `checking` or `queued`. Then it is born `queued` even with no hook, so texts leave in the order they were sent.

Anything else goes out exactly as today, with no write and no wait. Kinds in phase 4: `text`, `edit`, `media`. Voice, stickers, GIFs, locations, contacts, polls, reactions, forwards and answers to buttons have none and may overtake a held text, as they do today in both branches. This closes the "Open: kinds" of D4 for this phase.

`origins` has one value, `user`, and limits nothing: what plugins send, which phase 5 brought, gets a ticket too and goes through every `transform` and `guard` but those of its own plugin. Until phase 6 a `Command::SendText` of the MCP branch counts as the user's (P2).

### 1.2 The record

Two tables of the host in the account's `archive.db`, beside those of `plugins::data`:

```sql
CREATE TABLE plugin_tickets (
    id TEXT PRIMARY KEY,            -- opaque; sorts by the time it was made
    chat TEXT NOT NULL,             -- canonical; re-keyed like every host table
    origin TEXT NOT NULL,           -- 'user'
    kind TEXT NOT NULL,             -- 'text' | 'edit' | 'media'
    state TEXT NOT NULL,            -- 'checking' | 'queued' | 'sending' | 'parked'
    holder TEXT,                    -- the transform that runs or parked it; NULL once all passed
    passed TEXT NOT NULL,           -- JSON: ids of the transforms that are done with it
    typed TEXT NOT NULL,            -- what the user wrote; never changes
    typed_mentions TEXT NOT NULL,   -- JSON: ids
    text TEXT NOT NULL,             -- what would go out; only a transform changes it
    mentions TEXT NOT NULL,
    quote TEXT, quote_chat TEXT,    -- upstream's ReplyTarget
    editing TEXT,                   -- the message an edit is for
    reason TEXT,                    -- JSON label: why its holder parked it
    findings TEXT NOT NULL,         -- JSON, 2.3
    checked_at INTEGER,             -- when every guard had answered
    created_at INTEGER NOT NULL
);
CREATE TABLE plugin_ticket_parts (
    ticket TEXT NOT NULL,
    part INTEGER NOT NULL,          -- the order they were staged
    state TEXT NOT NULL,            -- 'waiting' | 'sending' | 'unknown' | 'failed'
    path TEXT, size INTEGER, modified_at INTEGER,      -- a file, by reference
    bytes BLOB, width INTEGER, height INTEGER,         -- a pasted picture, PNG
    documents INTEGER NOT NULL DEFAULT 0,
    view_once INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (ticket, part)
);
```

- A text and an edit have one part with no file. The caption, its mentions and the quote go with part 0, as today.
- Files are kept by path, never copied. A pasted picture has no file, so its bytes are in the encrypted archive. They are encoded off the worker; the first hook waits for that write.
- A link preview stays in memory only: a text released after a restart goes without one, as in the tone guard branch.
- The user's tickets are **deleted** in the transaction that ends their last part. Nothing of a message sent stays in these tables. The state `ended` exists from phase 5, for tickets a plugin made.
- A record may belong to a ticket: owner `{ "account", "chat", "ticket" }`. It is deleted in the transaction that deletes the ticket. `plugin_records` needs a column `ticket`, `''` for none, in its UNIQUE key; it is cheapest to add before phase 2 ships its schema.
- Both tables join `plugins::data::lifecycle`: a deleted or cleared chat takes its tickets, a merged privacy id re-keys them, an unlinked account drops the tables. Any hook that runs for a ticket which goes this way is cancelled first.

### 1.3 States and who may change them

| State | Meaning | Holds the chat's line |
|---|---|---|
| `checking` | hooks run: the transforms one by one, then every guard at once | yes, until its deadline |
| `queued` | nothing to wait for but older tickets of the chat | yes, only as long as something older is `checking` |
| `sending` | committed before the send is handed to upstream; from here it may have left | no |
| `parked` | waits for the user | no |

Deadline of a `checking` ticket: the sum of its transforms' timeouts plus the longest of its guards'. Tickets of one chat are checked at the same time and leave in order.

| # | From, to | Who causes it | Written in one transaction |
|---|---|---|---|
| 1 | none → `checking` | the user's Send, a hook matches | ticket, its parts, `holder` = first transform or NULL |
| 2 | none → `queued` | the user's Send, no hook, something ahead | ticket, its parts |
| 3 | `checking` → `checking` | a transform answers `continue`, or fails under `pass` | `text`, `mentions`, `passed`, next `holder` or NULL |
| 4 | `checking` → `parked` | a transform answers `park`, or fails under `park` | `reason`; `holder` stays that transform |
| 5 | `checking` → gone | a transform answers `stop`, and the message box took the text | the chat's row in `drafts` (not for an edit), ticket deleted |
| 6 | `checking` → `parked` | the same, and the box could not take it | `reason`, as 4 |
| 7 | `checking` → `queued` | the last guard answered and nothing new was found | `findings` (only answered ones), `checked_at` |
| 8 | `checking` → `parked` | the last guard answered, or its timeout passed, and something is new | `findings`, `checked_at` |
| 9 | `queued` → `sending` | the host, nothing older of the chat being `checking` or `queued` | `state`, parts `sending`. **Committed alone, before anything can leave** |
| 10 | `sending` → gone | the host, when the last part ends | with the row of the archive, 1.4 |
| 11 | `sending` → `parked` | the host: refused before it left, or a part failed | a host finding (2.3); only parts that did not go stay |
| 12 | `parked` → `checking` | the user: a button in the holder's `ticket-band`, through `outbox.resolve`. Or Send on the host's card when `checked_at` is missing or older than the longest `timeout` | as 3; for Send, `accepted-at` on each finding answered |
| 13 | `parked` → `queued` | the user: Send on the host's card, every answer given, checks still fresh | `accepted-at` on each finding answered |
| 14 | `checking`, `queued`, `parked` → gone | the user: Edit or Delete on the host's card, or a plugin's button through `outbox.restore` | for Edit and restore, the chat's row in `drafts` (not for an edit); ticket deleted |
| 15 | any → gone | the chat was cleared or deleted, the account unlinked | with upstream's own rows |
| 16 | `checking` → `parked` | the user turned off or removed a plugin whose hook was running | host finding `interrupted` |

No plugin appears in this table without the user, except by the verdict of its own hook (3 to 8). A guard never moves a ticket: it returns findings.

### 1.4 How a part ends, and with which row

`sending` is committed first (9). Then the gate runs upstream's own path, and each part ends once:

| Part | Ends when | In which transaction |
|---|---|---|
| text | `archive_message` inserted the row | the insert of the message, before upstream spawns the network task |
| file, picture | the upload is done and `archive_message` inserted the row | the same |
| edit | `edit_settled` with an accepted edit | right after `set_edited_content`; killed between the two, the card of 1.5 shows an edit that already holds, and sending it again changes nothing |
| edit superseded by a newer one | `edit_settled`, not the newest | alone |
| file, picture | the user cancelled the upload | alone |
| anything | upstream refused it (`Refusal`, `EditRefused`), the block list or a read-only chat stopped it, the file is gone, the upload failed | not ended: `failed`, and the ticket parks |

**As built:** no transaction holds a ticket and a row of upstream's, so that damage to one costs nothing of the other. The id of the message is written on the part first, alone, and a start looks whether that message exists. Where the table says "the same transaction", read "right after it".

After the last part the ticket is deleted, then its records, and `message.stored` leaves after the commit with `original` and `accepted`.

A refusal of a ticket is kept from upstream's window code: `App::restore_text` drops a refused text when the chat is open and something else was typed (`src/app.rs` 7806). The host swallows that `SendRefused` or `EditRefused` and parks the ticket instead, with upstream's sentence as the finding. Without a connection the gate refuses a text or files before any hook, with the same event as today, so nothing is paid for a send that cannot leave.

The app lock does not stop a ticket: the user pressed Send before it. No button of a card can be used while it is on.

### 1.5 What a restart does

One statement when the archive opens, after the `meta` marker check, before any plugin starts and before a connection exists. **Nothing is sent and no hook runs because Parlo started or reconnected.** Tickets not newer than their chat's `removal_point` are dropped first (S8).

| State when Parlo died | At the next start | The card says | The user can |
|---|---|---|---|
| `checking`, a transform running | `parked`, same `holder` | "Parlo closed before this was sent." and the holder's `ticket-band`, asked for again through `ui.needed` | the band's buttons, Edit, Delete |
| `checking`, the guards running | `parked`, `holder` NULL, no `checked_at` | "Parlo closed before this was sent." | Send (runs the guards), Edit, Delete |
| `queued` | the same | the same | the same |
| `sending`, a file or picture without a row | `parked`, that part `waiting` | the same: upstream sends a file only after its row is stored | Send, Edit, Delete |
| `sending`, a text or an edit not ended | `parked`, that part `unknown` | "Parlo closed while this was being sent. Look in the chat before you send it again." | "Send it again" and Send, Edit, Delete |
| `parked` | `parked` | as before | as before |

A text without a row almost surely did not leave, since the row is stored first; but upstream sends a text even when its row could not be stored, so the card does not promise it. A message whose row exists is upstream's, with its clock, as today.

Between the click on Send and transaction 1 or 2 the text is as safe as a text being typed. The App queues `SaveDraft ""` just before the send, so a draft stored earlier is already gone in that instant; it lasts one turn of the worker and is the same today.

### 1.6 The card, `ticket-band`

Drawn by the host above the message box, newest at the bottom, in a frame that scrolls; also while messages are selected, in a chat that became read-only and over a blocked contact. It shows, in this order: "Edit of an earlier message" if it is one, the text that would go out (selectable; names for mentions), file names, the worst finding first, each plugin's `ticket-band` under its name, the buttons.

- It appears after 300 ms of `checking`, at once when parked. `queued`: "Waits for the message before it."
- **Edit** gives back what the user *typed*, never the transformed text. It works when the chat is open and the box is empty; otherwise the host says "Empty the message box first" and nothing changes. **Delete** is always there. During `sending` there is neither; an upload has its own Cancel, as today.
- **Send** is there only when `holder` is NULL and no guard is running. While a transform holds the ticket, or parked it, the host offers no Send: it could not say which text it means (T4). If that plugin was turned off or removed, the card says "Translation is off. Edit it to send it as you wrote it." and has Edit and Delete.
- Send is disabled while a finding that needs a click has none. It accepts every `warn`.
- A plugin's `ticket-band` is drawn, and its buttons delivered, in every state but `sending`, **also while its own hook runs** (T1). Actions have a lane of their own, so a hook that waits never delays them.
- Parking in a chat that is not on screen shows a toast: "A message to Ada was not sent." (G12). A locked chat outside its open folder: "A message was not sent.", without a name.
- The preview of a transform and the findings of the guards are the same card. Guards run after the user approved the preview, on the text approved: usually one stop, two when a guard objects, as with both branches today. This closes that "Open" of D4.
- A parked preview delays nothing. Translation refuses the next text itself (2.2).

---

## 2. Hooks

### 2.1 Declaration

```toml
[[hooks]]
stage = "guard"                     # "transform" | "guard"
kinds = ["text", "edit"]            # "text" | "edit" | "media"
origins = ["user"]                  # the one value there is; limits nothing (1.1)
when = { setting = "guarded" }      # the grammar of S3
on-error = { setting = "fail-open" }        # "pass" | "park", or a bool setting: on is pass, off is park
answer = { setting = "allow-send-anyway" }  # a bool setting; only for a guard
timeout = 120                       # seconds, at most 600
```

- `when.setting` holds only if that setting is not disabled by its `enabled-when`, and so on up the chain (already so in `src/plugins/condition.rs`). `guarded` waits for `enabled`, so one name says "the guard is on, and this chat is guarded" (G1).
- `answer` (G19): when the host has to write the finding for this guard, because it failed under `park`, that finding can be answered only while the setting is on. Without the key it can.
- Order: each `transform` in the user's order (Order of changes on the Plugins page; at first the order they were enabled), then all guards at once on the final text.

### 2.2 `transform`

Kind `hook`. `id` stays the same when a try is repeated because something else ended the instance; `attempt` counts from 0 and rises.

```json
{
  "id": "hook-18c5f2a1-7",
  "account": "3f0c",
  "attempt": 0,
  "payload": {
    "stage": "transform",
    "ticket": "01KDR8Q2V4",
    "chat": { "account": "3f0c", "chat": "15550003333@s.whatsapp.net" },
    "kind": "text",
    "text": "Isso está errado DE NOVO. @15550001111 leu isso?",
    "mentions": ["15550001111@s.whatsapp.net"]
  }
}
```

`kind` says edit (T5): the plugin needs nothing else about it, the quote and the files stay in the ticket. For `media` the text is the caption, `""` without one. `text` is what the transform before left.

`sender` is absent when the user wrote what is sent. When another plugin sends it, it is `{ "confirmed": bool }`: true once the user let it go themselves, in the Forward dialog or with Send on its card, which a proposal always needs. Which plugin it is stays untold, as a plugin does not learn what else is installed.

`created-at` is when the user pressed Send, in Unix milliseconds: the ticket's own time, the same for every hook of it, after a new check and after a start of Parlo. Of what a plugin sends, or proposes, it is when the plugin made it.

Both are drafts (feature `phase-6` of the SDK) under one name, `host.has("option:hook.sender@1")`. An older Parlo has neither, so ask before taking the absence of `sender` for the user.

| Answer | Example | The host |
|---|---|---|
| go on | `{ "verdict": "continue" }` | next hook, text unchanged |
| go on with another text | `{ "verdict": "continue", "text": "This is wrong AGAIN. Did @15550001111 read it?", "mentions": ["15550001111@s.whatsapp.net"] }` | takes both. `text` without `mentions` keeps those that the new text still names. An empty `text` is a failure |
| wait for the user | `{ "verdict": "park", "reason": { "key": "Translation to {language}, not sent yet", "args": { "language": "English" } } }` | parks; `reason` is announced to a screen reader, and drawn only while the plugin has no tree for this ticket |
| give it back | `{ "verdict": "stop", "reason": "Send or edit the translation waiting above first. Your text is back in the composer." }` | the typed text goes back to the message box and `reason` is a toast; if the box is in use or the chat not open, the ticket parks with `reason`. `reason` may be left out |

### 2.3 `guard`

The payload is the same with `"stage": "guard"` and, when there are any, `accepted`: the ids of this guard's findings the user already passed over on this ticket (G15). The text of a ticket never changes once the guards ran, so an answer holds until the ticket ends.

```json
{
  "id": "hook-18c5f2a1-9",
  "account": "3f0c",
  "attempt": 0,
  "payload": {
    "stage": "guard",
    "ticket": "01KDR8Q2V4",
    "chat": { "account": "3f0c", "chat": "15550003333@s.whatsapp.net" },
    "kind": "text",
    "text": "This is wrong AGAIN. Did @15550001111 read it?",
    "mentions": ["15550001111@s.whatsapp.net"],
    "accepted": ["rejected"]
  }
}
```

Answer, `[]` meaning pass:

```json
{
  "findings": [
    {
      "id": "rejected",
      "level": "stop",
      "text": { "key": "Blocked by: {questions}", "args": { "questions": "complies, tone" } },
      "answer": "Send anyway"
    }
  ]
}
```

| Level | With `answer` | Without |
|---|---|---|
| `stop` | needs its own click, then Send | only Edit and Delete |
| `unchecked` | needs its own click, then Send | only Edit and Delete (G18) |
| `warn` | Send accepts it | Send accepts it |

`unchecked` without `answer` was not settled by D4. Blocking is the safe reading, and a guard that wants a plain remark has `warn`. The tone guard no longer needs its second finding, `held`.

A finding is the same one when guard and `id` are the same. The host shows a new one, never one already answered. The ticket keeps:

```json
{ "by": "parlo.tone-guard", "id": "rejected", "level": "stop", "text": "...", "answer": "Send anyway", "accepted-at": 1798455120000 }
```

**Accepted across a second call.** Send on a card older than the longest `timeout` calls every guard again, with `accepted`. The tone guard answers `[]` at once when `accepted` is not empty, without a request: "Send anyway is never checked again" (G15). Another guard may return something new, and the card stays open with only that.

**The host's own findings**, `"by": "host"`:

| `id` | `level` | Text | `answer` |
|---|---|---|---|
| `interrupted` | `warn` | "Parlo closed before this was sent.", or "Tone guard was turned off while it checked this." | |
| `maybe-sent` | `stop` | "Parlo closed while this was being sent. Look in the chat before you send it again." | "Send it again" |
| `unchecked:<plugin>` | `unchecked` | "Tone guard could not check this: {reason}" | "Send unchecked", if the hook's `answer` allows it |
| `refused` | `warn` | upstream's sentence: "Unblock this contact to send messages.", "Not sent: the message you're replying to isn't available on this computer...", the reason of an edit (T17) | |
| `file` | `warn` | "report.pdf is no longer there.", "Could not send report.pdf." | |
| `picture` | `stop` | "The pasted picture was not saved. Edit to get the text back." | |
| `converted` | `stop` | "Held by the tone guard" (D3) | "Send anyway" |

The host's findings go when the ticket leaves `parked`; those of guards stay with their answers. A `warn` parks once; Send tries again, with every check at sending. Every file is there or nothing of the ticket goes. A file that changed size or date since is sent as it is now, as today; if a guard with `media` had seen it, the guards run again first.

### 2.4 When a hook cannot answer

These are failures: an error as the answer, an answer that does not match its schema, the timeout, a second trap, a suspended kind, a plugin that did not start, a locked chat without "Include locked chats", the app's archive locked. Then `on-error` decides, and the plugin is told nothing in a locked chat.

A handler that fails on purpose says why for the user in `detail.reason`, a label. `message` is for the log.

```json
{
  "code": "failed",
  "message": "classifier: HTTP 503",
  "retryable": true,
  "detail": { "reason": { "key": "The provider answered HTTP {code} for {model}", "args": { "code": "503", "model": "typesafe/jev-1.13" } } }
}
```

- `park`, a guard: finding `unchecked:<plugin>` with that reason.
- `park`, a transform: the ticket parks, held by that transform, so its `ticket-band` still works. Without one the card says "Translation did not answer." with Edit and Delete.
- `pass`, a guard: the message goes, and a line above the message box says "Not checked by Tone guard since 10:12: The provider answered HTTP 503 for typesafe/jev-1.13" (G11). It names the latest reason, is kept per plugin and account in memory, and goes with the next check that succeeds or when the plugin is turned off.
- `pass`, a transform: the text goes on unchanged, with "Not changed by X since ...". Translation never uses it.

**Trap.** The hook during which the instance ended is called once more in the new one, with the same `id` and a higher `attempt`, like any other in flight. The one that traps while alone counts as a failure (S4) and `on-error` decides. The time spent counts against the same `timeout`, which starts at the first delivery.

**Limits.** 8 hooks of a plugin at once, over all chats and also within one chat: translation must be able to refuse a second text while the first is being translated. More wait, inside their deadline. Failures count per kind, as in S4; a suspended `hook` kind answers with `on-error` at once.

**Cancelling.** On a timeout, on Delete or Edit, when `outbox.resolve` or `outbox.restore` answers for the running hook, or when the chat goes:

1. the host ignores what the handler still answers;
2. its pending host calls end with `cancelled`, and new ones are refused with the same code, as far as the host can tell which dispatch calls (M10 of the spike). If it cannot, only step 1 and step 3 apply;
3. an instance with a task left 30 s later is recycled once nothing else is pending.

A `cancelled` call to a provider aborts the request. The plugin keeps running and other deliveries are not touched.

### 2.5 The rest of the send on `message.stored`

`message.stored` is the `Message` of `messages.read` (3.2) with `is-new` and `live`, and two fields that only a ticket brings:

```json
{
  "event": "message.stored",
  "ref": { "account": "3f0c", "chat": "15550003333@s.whatsapp.net", "id": "3EB0A1" },
  "sender": "15550009999@s.whatsapp.net",
  "from-me": true,
  "is-new": true,
  "live": true,
  "content": { "kind": "text", "text": "This is wrong AGAIN. Did @15550001111 read it?" },
  "original": "Isso está errado DE NOVO. @15550001111 leu isso?",
  "accepted": [{ "id": "rejected", "at": 1798455120000 }]
}
```

- `original`: what was typed, when a hook changed it. Every subscriber gets it: it is the user's own text and reading messages is already granted.
- `accepted`: only this guard's own findings.
- **Edits and captions** (T8): the event also comes when an edit that went through a ticket is accepted, with `is-new: false` and the new content, and for a caption when its message is stored after the upload, on the first file only. An edit without a ticket brings none: that is `message.edited`, in phase 5.

---

## 3. Calls

Requests and answers are JSON strings, errors are the one shape of S6. Beside each function: its capability, and whether it reads or is an exit. `Any` below means the codes every call can answer: `invalid-params`, `out-of-scope`, `unavailable`, `cancelled`.

New codes: `cancelled`, `busy` (the message box is in use), `not-open` (its chat is not on screen), `needs-gesture`.

**`cause`.** A call that is allowed only in answer to the user carries the `id` of the `ui.action` it answers. The host keeps the last actions it delivered to each plugin. For `outbox.*` the action must have been drawn for that ticket, is good for one call that succeeds, and lasts until the ticket changes or 10 minutes: "Try again" with the preview off sends when the translation is back. For `ui.open` any action of the plugin counts, for 10 seconds.

### 3.0 Versions and names

- The kernel, `parlo:plugin@0.0.1`, has no new function, so `api` in the manifest stays `0.0.1` and a plugin built before this loads as it did. The new functions are in packages of their own in the same `plugins/sdk/wit/plugin.wit`: `parlo:draft-host`, `-store`, `-llm`, `-ui`, `-messages`, `-chats` and `-outbox`, each `@0.0.1`. An incompatible change to one raises only its version.
- A plugin that needs them says so in the manifest, by a literal an older Parlo refuses: `[[hooks]] stage = "guard@1"`, `[[contributes."ticket-band@1"]]`, `[[events]] event = "settings.changed@1"`, `type = "enum@1"`. One that can do without marks the entry `optional` and asks `host.has`.
- The literals: `transform@1`, `guard@1`; `settings.changed@1`; `ticket-band@1`, `composer-band@1`, `poll-band@1`, `settings-band@1`, `dialog@1`; `Input@1`, `Collapsible@1`; `enum@1`, `integer@1`. `parlo-plugin-types` has them as constants in `draft`. The payload of a hook says `"stage": "transform"` or `"guard"`, without a revision: the manifest's literal decides its shape.
- `host.has` answers for `"host.info"`, `"outbox.resolve"` and the like as for the kernel's functions, and for `"hook:guard@1"` beside `event:`, `anchor:` and `component:`.
- New fields on what exists (labels, menu items, `tip`, `original`, `values`) are optional, and an older reader leaves them out. An older Parlo reads `{ "verbatim" }` as no label and refuses the tree, so a plugin that needs one asks first for a literal above.
- `legacy.read` and `legacy.finish` are phase 3's, in `parlo:draft-legacy@0.0.1`. D3 of `docs/PLUGINS.md` says how they were built, and wins where section 6 differs.

### 3.1 `outbox`

Capability: a `[[hooks]]` block. Reads and changes only tickets the plugin's hook ran for or that carry its converted record (6.2). Any other id answers `gone`, like one that ended, so that asking tells nothing.

**`outbox.status`** (G13, T3)

```json
{ "ticket": "01KDR8Q2V4" }
```
```json
{
  "ticket": "01KDR8Q2V4",
  "chat": { "account": "3f0c", "chat": "15550003333@s.whatsapp.net" },
  "state": "parked",
  "holder": "parlo.translation",
  "text": "This is wrong AGAIN. Did @15550001111 read it?",
  "mentions": ["15550001111@s.whatsapp.net"]
}
```

`holder` is the plugin's own id, or absent when the ticket does not wait for it. Codes: Any, `gone` (it ended). Phase 5 adds fields and the state `ended`.

**`outbox.resolve`**: lets a ticket go on that this transform holds (T2). What goes is what was shown: a `text` that was neither on the card nor a whole text (`markup`, or spans that are all `verbatim`) of the plugin's own tree at the click is taken, but the ticket parks once more. The plugin is done with it then, and the host's card shows the new text with its own Send. Folded parts and inputs do not count as shown.

```json
{ "ticket": "01KDR8Q2V4", "text": "This is wrong AGAIN. Did @15550001111 read it?", "mentions": ["15550001111@s.whatsapp.net"], "cause": "ui.action-18c5f2a1-31" }
```
```json
{}
```

Without `text` it goes on as it is ("Send original"). While the hook still runs it is that hook's verdict. The later transforms and all guards follow. Codes: Any, `gone` (it ended, or no longer waits for this plugin), `needs-gesture`.

**`outbox.restore`**: puts a text in the message box, with the ticket's quote or as the edit of the same message, and ends the ticket (G14, T10).

```json
{ "ticket": "01KDR8Q2V4", "text": "Could you check this once more, please?", "mentions": [], "cause": "ui.action-18c5f2a1-35" }
```
```json
{}
```

Without `text`, what was typed. The window is asked first; only when the box took it does the worker delete the ticket, in one transaction with the draft. Codes: Any, `gone`, `needs-gesture`, `busy`, `not-open`. On an error nothing changed. Allowed to the holder and to a guard with a finding on the ticket.

### 3.2 `messages`, `chats`

**`messages.read`**, capability `messages:read`, reads.

```json
{ "messages": [{ "account": "3f0c", "chat": "15550003333@s.whatsapp.net", "id": "3EB0B2" }] }
```
```json
{
  "messages": [
    {
      "message": {
        "ref": { "account": "3f0c", "chat": "15550003333@s.whatsapp.net", "id": "3EB0B2" },
        "from-me": false,
        "content": { "kind": "interactive", "text": "Your order is ready" }
      }
    }
  ]
}
```

One entry for each asked, in that order: `{ "message" }` or `{ "error" }` with `gone` or `out-of-scope`. At most 100. Phase 4 has `ref`, `content` and `from-me`, which its plugins use; phase 5 fills the object further. `Content` gains `{ "kind": "interactive", "text" }` (T13): the text of upstream's `Content::Interactive`, without its buttons.

**`chats.get`**, capability `messages:read`, reads. For the name in the scenario editor.

```json
{ "chat": { "account": "3f0c", "chat": "15550003333@s.whatsapp.net" } }
```
```json
{ "chat": { "account": "3f0c", "chat": "15550003333@s.whatsapp.net" }, "name": "Ada", "kind": "direct" }
```

### 3.3 `llm`

Capability `llm:use`, an exit. The provider must be one the user picked in a `provider` setting of this plugin.

**`llm.chat`** (T6)

```json
{
  "provider": "p-7c1",
  "model": "google/gemma-4-26b-a4b-it",
  "messages": [
    { "role": "system", "content": "Translate the chat message..." },
    { "role": "user", "content": "<text>\nIsso está errado DE NOVO.\n</text>" }
  ],
  "options": { "max-tokens": 256, "temperature": 0, "timeout-ms": 45000, "reasoning": "none" }
}
```
```json
{ "text": "This is wrong AGAIN.", "tokens": 57 }
```

- `role`: `system`, `user`. `reasoning: "none"` is sent only where the provider takes it (OpenRouter today); absent, nothing is said. `timeout-ms` is at most 600000.
- `tokens` is the provider's total, 0 when it counts none. An answer that is empty or null is `"text": ""` with its tokens, not an error: the plugins count what a failed translation cost.

**`llm.request`** (G9): a `POST` of JSON to a path of the provider's **origin**, not under its endpoint. The path must be written in the manifest, and consent lists it:

```toml
[[capabilities]]
kind = "llm:use"
paths = ["/api/alpha/decisions"]
```
```json
{ "provider": "p-7c1", "path": "/api/alpha/decisions", "body": { "model": "typesafe/jev-1.13", "state": {}, "questions": [] }, "options": { "timeout-ms": 20000 } }
```
```json
{ "body": "{\"answers\":[]}" }
```

`body` comes back as the text received, at most 1 MiB: reading it, and refusing `<html>`, is the plugin's. No redirect is followed, no header can be set, and a path with `..`, `//`, `?` or `#` is `invalid-params`.

**Failures of both** (T7, G9). `message` is one of these sentences, which both catalogs already have; `detail` has the parts. The provider's body is never in either.

| Case | `code` | `message` | `detail` |
|---|---|---|---|
| HTTP 401, 403 | `failed` | The provider refused the API key (HTTP 401) | `{ "status": 401 }` |
| HTTP 429 | `rate-limited`, with `retry-after-ms` when the provider says it | The provider is limiting requests (HTTP 429). Try again later. | `{ "status": 429 }` |
| another status | `failed`; `retryable` from 500 on | The provider answered HTTP 503 for typesafe/jev-1.13 | `{ "status": 503, "model": "typesafe/jev-1.13" }` |
| not reached, or timed out | `unavailable`, `retryable` | The provider at openrouter.ai could not be reached: invalid peer certificate: UnknownIssuer | `{ "host": "openrouter.ai", "cause": "invalid peer certificate: UnknownIssuer" }` |
| cut off while reading | `failed` | The provider's answer could not be read | |
| not JSON of a completion (`llm.chat`) | `failed` | The provider's answer was not understood | |
| no provider, key or keyring | `provider-unknown`, `no-key`, `key-other-origin`, `keyring-unavailable` | as in Settings > Providers | |

### 3.4 `host`

**`host.info`** `{}` answers `{ "locale": "pt-BR" }`, the language of the interface. Capability none. **`host.sleep`** `{ "ms": 30000 }` answers `{}`; it counts as a live task, so the instance is not idle, and ends early with `cancelled`. Capability none.

### 3.5 Settings

**`store.set-setting`** `{ "key": "contact-language", "chat": { "account": "3f0c", "chat": "15550003333@s.whatsapp.net" }, "value": "English" }` answers `{}`; `"value": null` goes back to the default. Capability none: only this plugin's own settings. A setting of type `provider` is refused with `capability-denied`, since choosing one is what lets the plugin use it. Codes: Any, `gone`, `too-large`.

**Event `settings.changed`**, capability none:

```json
{ "event": "settings.changed", "key": "classifier-model", "value": "typesafe/jev-1.14" }
```

With `chat` when it is a chat's. It comes once when an edit **ends** (G3): the field lost the focus or Enter was pressed, the slider was let go, the switch flipped, the adoption finished. Never at each key, and never for the plugin's own `set-setting`. `value` is what is in force now. Only settings named in `[[events]] event = "settings.changed", keys = [...]` are told.

**Fields a declared setting gains:**

| Field | Example | For |
|---|---|---|
| `type = "enum"`, `choices` | `choices = [{ value = "block", label = "Block and mark" }, { value = "block-and-rewrite", label = "Block, mark and offer a rewrite" }]` | tone guard, mode |
| `type = "integer"`, `min`, `max`, `unit` | `min = 50, max = 99, unit = "%"`, drawn as a slider | threshold |
| `enabled-when = { setting, is }` | `enabled-when = { setting = "mode", is = "block" }`; a plain string keeps its meaning | G6, and its opposite, since an `enum` names each value |
| `placeholder` | shown while empty. On a `provider` it also says that empty is a valid choice, with these words: `placeholder = "The classifier's provider"` | G2, T15 |
| `hidden = true` | kept, adopted and wiped like any setting; the plugin draws the control in a band or dialog | the scenarios |

The `label`, `description` and choices of declared settings, and the labels a `settings-band` shows, are what the search of Settings looks in.

### 3.6 `ui`

`ui.set` stays as it is, with the new anchors and keys. Its answers and rules that this phase needs:

- **A ticket is a key**: `{ "account", "chat", "ticket" }`. A reader must try it before `{ "account", "chat" }`, which would accept it. Such a tree is always `session`.
- `"key": "*"` in `ui.action` where the anchor has no chat (`settings-band`), as an exception to S7.
- `{ "tree": null, "keep": "stored" }` means "there is nothing to draw": remembered with the content, and not asked for again until it changes. `plugin_trees.tree` must be able to hold that.
- `{ "tree": null, "keep": "session" }` takes the session tree away and forgets that it was asked for, so an `on-demand` key on screen is asked again (the queue of translation drops its oldest that way).
- A tree with nothing to draw, `{ "type": "Stack", "children": [] }`, draws nothing, not even a frame. As a `session` tree it hides the stored one until Parlo closes (T12).

**`on-demand = true`** on a contribution of `message-band`, `composer-band`, `ticket-band`, `poll-band` or `settings-band`: when a key **on screen** has no tree and its `when` holds, the host sends kind `ui.needed`, in a lane of its own:

```json
{ "id": "ui.needed-18c5f2a1-12", "account": "3f0c", "attempt": 0,
  "payload": { "anchor": "message-band", "key": { "account": "3f0c", "chat": "15550003333@s.whatsapp.net", "id": "3EB0B2" } } }
```

Once per key and content; once more if the plugin ended before it answered with `ui.set`. The answer to `ui.needed` itself is `{}`. Menus are never asked for. "Near the screen" is decided as "on screen", as in the branch.

**`ui.refresh`** `{ "anchor": "message-band", "chat": { "account": "3f0c", "chat": "15550003333@s.whatsapp.net" } }` answers `{}`: forgets what was asked for and every "nothing to draw" of that anchor there, or everywhere without `chat`. What is drawn stays until it is replaced. Capability as `ui.set`.

**`ui.toast`** `{ "text": { "key": "Translation test failed: {error}", "args": { "error": { "key": "The provider answered HTTP {code} for {model}", "args": { "code": "404", "model": "m" } } } }, "tone": "danger" }` answers `{}`. Shown with the plugin's name. At most 5 a minute, then `rate-limited`. Never for a locked chat: the host cannot know, so the author must not name one.

**`ui.open`**, **`ui.close`**: anchor `dialog`.

```json
{
  "anchor": "dialog",
  "key": { "account": "3f0c", "chat": "15550003333@s.whatsapp.net" },
  "title": "Tone guard scenario",
  "tree": { "type": "Stack", "children": [
    { "type": "Text", "spans": [{ "text": { "verbatim": "Ada" }, "strong": true }] },
    { "type": "Input", "name": "scenario", "label": "Tone guard scenario", "value": "", "lines": 5, "max": 4000,
      "placeholder": { "verbatim": "Formal, always friendly, no swearing" }, "submit": "save" },
    { "type": "Button", "label": "Save", "action": "save", "tone": "accent", "if-changed": true }
  ] },
  "cause": "ui.action-18c5f2a1-40"
}
```

Answers `{}`. One plugin dialog at a time: `busy` when any dialog is open, except its own with the same key, whose title and tree it replaces without a `cause`. The host adds the plugin's name, a close button and Escape; the first `Input` gets the focus when it opens. Closing sends nothing and drops what was typed, as today. `ui.close { "anchor": "dialog", "key": {...} }` answers `{}` also when it is closed already. A dialog closes when its chat goes, when the plugin ends or is turned off, and is covered by the app lock.

#### Labels

| Form | Meaning |
|---|---|
| `"Save"` | a source string, translated |
| `{ "key", "args" }` | the same with parts. A part that is a **string** is data and is never translated; one that is a label is translated (T14, G20); `{ "at": 1798455120000, "style": "moment" }` is written by the host in the reader's language and zone, as today's "Compiled {when}" (G4) |
| `{ "verbatim": "Delete" }` | the user's or a model's own words, never translated (G21) |

#### Anchors

| Anchor | Place | Key | Shape |
|---|---|---|---|
| `ticket-band` | inside the host's card (1.6) | the ticket | `band`, `session` only |
| `composer-band` | above the message box, under a reply | a chat, or `*` | `band` |
| `poll-band` | the dialog that creates a poll, under its title | a chat, or `*` | `band` |
| `settings-band` | the plugin's section of Settings, under its declared settings | `*` | `band` |
| `dialog` | a dialog of the host | a chat, or `*` | `surface` |

In the bands of a ticket, `Text { markup }` shows names for the ticket's mentions.

#### Components

| Component | Fields | For |
|---|---|---|
| `Text`, `Button` | `tip?: label` (on hover and focus, and read aloud), `icon?` (as in a menu item) | G5 |
| `Button` | `if-changed?: true`: enabled while some `Input` of the tree differs from its `value`. `menu-only?: true`: not drawn in the band, only in the message's menu, where S7 already repeats a band's buttons | Save (G7); "Hide translation" (T11) |
| `Input` | `name`, `label`, `value`, `lines?` (1), `max?` (characters, at most 10000), `placeholder?`, `submit?`: the action of Ctrl+Enter, or of Enter in one line, under the same condition as `if-changed` | G7 |
| `Collapsible` | `label`, `children`, closed at first | the compiled questions |

Every action of a tree delivers its inputs: `{ "anchor", "key", "action": "save", "values": { "scenario": "Informal, short" } }`. A new tree never loses a draft: an `Input` the user touched keeps what was typed, an untouched one takes the new `value` ("Start from the global scenario"). This closes `reset` and focus of D4's "Open"; `ui.changed`, and so the debounce, is not in this phase.

#### Menus

```json
{ "items": [
  { "label": "Automatic translation", "icon": "assets/languages.svg", "when": { "setting": "enabled" }, "items": [
    { "label": "Turn off", "action": "turn-off", "when": { "setting": "auto" } },
    { "heading": "The contact writes in" },
    { "label": { "verbatim": "English" }, "action": "contact:English", "checked": true },
    { "input": "language", "label": "Other language…", "action": "contact" }
  ] }
] }
```

- `items` makes a submenu, at most two deep. `heading` starts a section, with a line above it unless it is first (T11). `checked: true | false` reserves room for the check.
- The text item delivers its action on Enter with `values`. One per menu level.
- `when` gains `has-text`: the message has a text or a caption with something other than spaces.

---

## 4. What the cores and the host's phase 2 code must change

- `Outgoing` and `Draft` of translation: `Draft` gains `kind`; `Verdict::Stop` loses `restore`; `send_outgoing` maps to `outbox.resolve` (`Continue`) and `outbox.restore` (`Stop`). `composer_strip` drops "Edit" and "Cancel", which the card has.
- Tone guard: `held` returns one finding; `Outcome::Unchecked.notice` becomes `detail.reason`; `Readiness::Interrupted` has no caller left, since a restart parks (1.5). `literal` becomes `verbatim`. Compiled questions are records of the **account** (or of the app for the global scenario) under `compiled/<source digest>`, so clearing a chat keeps them and two chats with one text share them (G8); a save deletes those no scenario uses.
- `parlo-plugin-types`: a ticket in `Owner` and `UiKey` (before the chat), `Content::Interactive`, the label forms, the fields of 3.6.
- `plugins::data`: `plugin_records.ticket`, an empty `plugin_trees.tree`, the two tables of 1.2 in `lifecycle`. `engine`: `Kind::Hook` and `Kind::Needed`, answers that carry a value, a cancel by delivery besides the one by place.

### The manifests, in short

```toml
# parlo.translation
[[capabilities]]
kind = "llm:use"
[[hooks]]
stage = "transform"
kinds = ["text", "edit", "media"]
origins = ["user"]
when = { setting = "auto" }
on-error = "park"
timeout = 120
[[events]]
event = "message.stored"
when = { setting = "auto", from-me = true, has-text = true }
[[events]]
event = "settings.changed"
keys = ["auto", "contact-language", "chat-language", "my-language", "enabled"]
[[contributes.message-band]]
id = "translation"
on-demand = true
when = { setting = "auto", from-me = false, has-text = true }
# composer-band and poll-band (when auto), ticket-band (on-demand), settings-band, message-menu, chat-menu
# settings: enabled, provider, classifier-model, model, my-language, preview;
# of a chat: auto (enabled-when enabled), contact-language, chat-language
```

```toml
# parlo.tone-guard
# capability and hook: 3.3 and 2.1
# settings: enabled; guarded (overrides = "chat", default on, enabled-when enabled); provider; classifier-model;
#   scenario (hidden); threshold (integer); mode (enum); fail-open; allow-send-anyway;
#   rewrite-provider (placeholder), rewrite-model, rewrite-prompt (enabled-when mode is block-and-rewrite);
#   preparation-model (enabled-when mode is block); of a chat: chat-scenario (hidden)
# ticket-band (on-demand), composer-band (when guarded), settings-band, dialog, chat-menu
```

The hook of translation has no `has-text`: while one text waits, an emoji or files without a caption are refused too, as today. The plugin answers `continue` for them otherwise.

---

## 5. Every gap

Closed by: **N** a name or field, **R** a rule of the host, **D** accepted as a difference, **O** the owner's decision.

### Translation

| Gap | Closed | How |
|---|---|---|
| T1 acting while it translates | R | the plugin's `ticket-band` is drawn and answered during its own hook (1.6); "Send original" is `outbox.resolve` without a text; Edit and Cancel are the card's Edit and Delete |
| T2 releasing the translation | N | `outbox.resolve { text, mentions }` |
| T3 whether a ticket is still open | N | records owned by the ticket end with it: `store.list { account, prefix: "outgoing" }` finds the one of this chat, and `outbox.status.holder` says it still waits for the plugin |
| T4 no host Send on a parked transform | R | 1.6, also with the plugin gone: Edit and Delete |
| T5 the input of a hook | N | 2.2; an edit is `kind: "edit"` |
| T6 `llm.chat` options and tokens | N | 3.3 |
| T7 details of an `llm` failure | N | 3.3: fixed sentences, `detail` with `status`, `host`, `cause`, `model` |
| T8 `original` for edits and captions | R | 2.5 |
| T9 locked chats | R | "Include locked chats" counts for hooks as for everything `authorize` decides; adoption keeps it on (S5). Off, `on-error = "park"`: the card says "Translation did not answer." in the open locked folder |
| T10 Edit over typed text, or in a closed chat | D, O | the box must be empty and the chat open. Today the text goes before what is typed. Closing it would weaken sends 5 ("restoring needs the open chat and an empty composer"): question 1 |
| T11 heading, separator, "while a setting is off" | N, D | `heading`, which draws the line. No condition for "off": "Hide translation" is a `menu-only` button of the band, so it shows exactly where a band shows, also in a chat that translates, where it now stays hidden |
| T12 hide for the session | R | an empty `session` tree over the stored one |
| T13 `interactive` | N | a kind of `Content` with its text |
| T14 a label in a label | N | a part of `args` may be a label |
| T15 the placeholder of "My language" | N, D | `placeholder = "The interface language"`, translated. Today it is the language's own name |
| T16 adoption | R, N | 6.1 |
| T17 a released ticket is refused | R | it parks with a `refused` finding (1.4). At that point the transforms are done: the text shown is the translation, Send tries again, Edit gives back what was typed |

### Tone guard

| Gap | Closed | How |
|---|---|---|
| G1 "on, and this chat" | R | a setting disabled by `enabled-when` reads as off (2.1); already in the host's code |
| G2 an empty provider that is fine | N | `placeholder` on a `provider` |
| G3 when `settings.changed` comes | R | when the edit ends (3.5) |
| G4 a moment in a label | N | `{ "at", "style" }` in `args` |
| G5 `tip`, icon, fixed width | N, D | `tip`, `icon`. The compiled questions are shown in the normal font |
| G6 `enabled-when` for an `enum` | N | `{ setting, is }` |
| G7 `Input` | N | 3.6 |
| G8 a chat record that survives a clear | R | not a chat record: the compiled questions are kept per account by digest (section 4), and the scenario is a chat setting |
| G9 `llm.request` | N | 3.3 |
| G10 the payload of a guard | N | 2.3 |
| G11 the reason in "Not checked by" | N, R | `detail.reason` of the error, shown in the host's line. Today it is a toast per message; the line stays while it lasts |
| G12 parked in a chat not on screen | R | the host's toast (1.6) |
| G13 the ticket after the hook ended | N | `outbox.status`, a ticket as key and as owner |
| G14 `outbox.restore` | N | keeps quote and edit, takes `mentions`, answers `busy` or `not-open` |
| G15 findings accepted before | N | `accepted` in the payload |
| G16 why a converted text was blocked | R | 6.2 |
| G17 adoption of `compiled`, `threshold_model`, changed types | R, N | 6.1. `fail_open` needs no conversion: a `bool` may name `on-error` |
| G18 `unchecked` without `answer` | R | blocks, as a `stop` without one (2.3) |
| G19 the host's finding while Send anyway is off | N | `answer` on the hook |
| G20 a label in a label | N | as T14 |
| G21 text that is not translated | N | `{ "verbatim" }` |

### Behaviours the files mark for the host, not numbered

| Behaviour | Decision |
|---|---|
| Found by the search of Settings | rule, 3.5 |
| A send that no hook matches keeps its place behind a held one | rule, 1.1 |
| Texts of one chat are checked together and leave in order | rule, 1.3 |
| A check cut short by a restart starts again (tone guard) | difference: it parks, and Send checks it. Checking and sending by itself days later would break "nothing leaves by itself" |
| Which language is checked in a message's own Translate menu | difference: the `*` menu has no check; the band names the language |

---

## 6. Adoption (phase 3's machinery, this phase's rows)

Built. D3 of `docs/PLUGINS.md` has the items and rows as they are; what follows is the plan they came from.

### 6.1 Settings and items

The host writes these itself, where `src/plugins/legacy.rs` says; the plugin never sees them on the way.

| Old | New | Conversion |
|---|---|---|
| `translation.enabled`, `.provider`, `.classifier_model`, `.model`, `.my_language`, `.preview_before_send` | `enabled`, `provider`, `classifier-model`, `model`, `my-language`, `preview` | none |
| `translation.base_url`, only when `.provider` is empty | `provider` | the one provider of Settings > Providers with that address, `https://openrouter.ai/api/v1` for an empty one; none or several choose nothing, and the adoption's confirmation says so |
| `translation_chats.<chat> { on, contact, mine }` | `auto`, `contact-language`, `chat-language` of the chat | none |
| `tone_guard.enabled`, `.all_chats`, `.provider`, `.classifier_model`, `.scenario`, `.fail_open`, `.allow_send_anyway`, `.rewrite_*`, `.preparation_model` | the settings of section 4 | none |
| `tone_guard.threshold` 0.7 | `threshold` 70 | times 100, rounded, clamped to 50 to 99 |
| `tone_guard.mode` `block_and_rewrite` | `mode` `block-and-rewrite` | by name |
| `tone_guard_chats` | `guarded` on, of each chat | none |
| `parlo_tone_guard_scenarios.scenario` | `chat-scenario` of the chat | none |

`legacy.read { "item", "cursor"? }` answers `{ "rows": [...], "cursor"? }`, and gives the plugin what is no setting:

| Item | A row | Becomes |
|---|---|---|
| `translation.usage` | `{ "calls": 120, "tokens": 8841 }` | an app record |
| `translation.recent` | `{ "languages": ["English", "French"] }` | an app record |
| `translation.messages` | `{ "message": { "account", "chat", "id" }, "target": "Portuguese", "source": "9f2c...", "text": "...", "at": 1798455000000 }`, `text` null for "already in it" | a record of the message, and its stored band for the newest target |
| `tone-guard.compiled` | `{ "compiled": {...}, "threshold-model": "typesafe/jev-1.13" }` | app records; what no longer reads compiles again |
| `tone-guard.compiled-chats` | `{ "chat": {...}, "compiled": {...} }` | records of the account, by digest |

`source` in the table is the digest the core still computes (12 bytes of SHA-256 in hex), so nothing is translated twice.

### 6.2 The tone guard's held texts (D3, step 2)

In one transaction per account, at every open without the branch, for each row of `parlo_tone_guard`:

1. a ticket: `kind` `edit` when `editing` is set, else `text`; `typed` = `text`, both mention columns = `mentions`; `state` `parked`; `holder` NULL; `created_at` times 1000; finding `converted`, and `interrupted` too when `blocked` is 0. The new id is `tg-` plus the old one, and a row whose ticket exists is only deleted, so a downgrade and return cannot make two.
2. a record of `parlo.tone-guard` owned by that ticket, key `held`, value `json_object('reason', reason, 'scenario', scenario)`, whether or not the plugin is installed (G16). `scenario` was added by a later version of the branch: the statement names it only when `PRAGMA table_info` has it, else NULL.
3. the row is deleted, and with the last one the triggers `parlo_tone_guard_chat_gone` and `parlo_tone_guard_scenario_chat_gone` are dropped.

Nothing is parsed: `json_object` quotes `reason` as text, and a `mentions` that is not JSON reads as none when the card is drawn. Once installed, the plugin is asked for the card's `ticket-band` through `ui.needed`, reads `held` with `Report::parse`, which knows both old forms, and shows why and which scenario; `outbox.status` gives it the text to rewrite. "Send anyway" and Send then run the installed guards as on any old card.

---

## 7. One text through both plugins

Ada's chat translates to English with the preview on. It is guarded, with rewriting on and Send anyway off. The user types `Isso está errado DE NOVO. Alguém leu isso?` and presses Send. "Killed" is after what the row says was committed and before the next row.

| # | What happens | Committed | Killed here: the next start |
|---|---|---|---|
| 0 | The App empties the box and queues `Command::SendText` | nothing yet | like killing it while typing (1.5) |
| 1 | The gate finds the hook of translation (`when auto`) and writes ticket `A` | `A` `checking`, `holder` translation, `typed` = `text` | `A` parked: "Parlo closed before this was sent."; Edit, Delete; the band as in 2 |
| 2 | `hook` transform. The plugin finds no `outgoing` record in this chat, keeps one owned by `A` (pending), `ui.set ticket-band` "Translating to English…" with "Send original", `llm.chat` | record of `A` | `A` parked. `ui.needed ticket-band` for `A`; the plugin reads its record, calls it stopped, draws "Translation failed, nothing was sent" with "Try again" and "Send original" |
| 3 | The model answers. Record done, band with the translation, "Send translation", "Send original". Answer: `park` | record, then `A` `parked`, `holder` translation, `reason` | the same card; the band is drawn again from the record, with the translation. Killed between the two commits: the same, plus the `interrupted` line |
| 4 | The user presses "Send translation". `ui.action` on the key of `A`; `outbox.resolve { text, mentions, cause }`; then the plugin deletes its record | `A` `checking`, `text` = the translation, `passed` = translation, `holder` NULL | `A` parked, the translation shown, Send, Edit (gives back the Portuguese), Delete. Send runs the guard. A record left behind does no harm: `status` has no `holder`, and it goes with `A` |
| 5 | `hook` guard with the translation. The plugin masks mentions, `llm.request` to `/api/alpha/decisions`, two questions fail. It keeps `held` (report, scenario) owned by `A`, `ui.set ticket-band` with the lines and "Rewrite", answers one finding `rejected`, `stop`, no `answer` | record, then `A` `parked` with the finding and `checked_at` | the same red card without Send; the band from the record through `ui.needed`. Killed before the second commit: parked and interrupted; Send runs the guard again |
| 6 | The user presses "Rewrite". `outbox.status` gives text and mentions, `llm.chat`; meanwhile "Rewriting…", then the suggestion with "Use suggestion" and "Discard" | record `rewrite` of `A`, if the plugin keeps it | the red card; the suggestion if it was kept, else "Rewrite" again |
| 7 | "Use suggestion": `outbox.restore { text, mentions, cause }`. The box is empty and the chat open, so the window takes it | in one: `drafts` row = the suggestion, `A` and its records deleted | the suggestion is in the message box, `A` is gone. Killed before that commit: `A` is still there, nothing in the box |
| 8 | The user presses Send. A new ticket `B`. Translation asks the model again; the text is English already and comes back unchanged, so it parks: "Already in English, not sent yet", with "Send" | as 1 to 3, for `B` | as 1 to 3 |
| 9 | "Send": `outbox.resolve { ticket: B, cause }` without a text | `B` `checking`, `passed` = translation | parked, Send runs the guard |
| 10 | The guard passes: `{ "findings": [] }` | `B` `queued`, `checked_at` | parked, interrupted; Send sends it |
| 11 | Nothing older waits. The gate checks the block list and the chat again, then marks it | `B` `sending`, alone | "Parlo closed while this was being sent. Look in the chat before you send it again." Never sent by itself |
| 12 | `send_text` builds the message; `archive_message` inserts the row | in one: the message, `Pending`; `B`, its part and records deleted | upstream's own: the message with its clock, as today. No ticket |
| 13 | The network task sends; `Command::Sent` marks it sent | the message's status | upstream's own |
| 14 | `message.stored` with the row, without `original`: no hook changed `B` | nothing | the event is lost, and nothing depends on it here |

Had the user sent step 4's translation without an objection, 14 would carry `original`, and translation would keep it as the message's band "what I wrote". That event can be lost by a kill between 12 and 14: the message then shows no band of its own, as today.

The names used: kinds `hook`, `ui.action`, `ui.needed`; anchor `ticket-band`; `store.get`, `list`, `batch`, `setting`; `ui.set`; `llm.chat`, `llm.request`; `outbox.status`, `resolve`, `restore`; event `message.stored`; `host.info` for the user's language. All are above. No step sends without a click after step 0, and each text is in exactly one place: the box, one ticket, or one message.

**The same with the guard failing at 5** (HTTP 503): with "Send when the check fails" off, finding `unchecked:parlo.tone-guard` or the plugin's own `not-checked`, neither with an answer, so Edit and Delete only; with it on, `B` goes on to 10 and the line "Not checked by Tone guard since 10:12: ..." appears.

---

## 8. Questions for the owner

1. **Edit over typed text (T10).** Today translation puts the text back before what is already typed, or in the draft of a closed chat. Invariant 5 of the sends allows it only in an open chat with an empty box. Kept as written: Edit waits until the box is empty. Weaken it for the host's own Edit button, which loses nothing by putting one text before the other?
2. **An interrupted check (1.5).** Today the tone guard checks it again after a restart and sends it if it passes. Here it waits for a click, by invariant 4. Confirm that this is wanted.

Decided here, and cheap to change: a text already sent passes the app lock (1.4); the preview and a guard's objection are two clicks on one card (1.6); `unchecked` without an answer blocks (2.3).

A sentence of the contract needs an addition, not a change of meaning: S7's "`key` is the message or chat it was drawn for, never `*`" gains "or a ticket; `*` where the anchor has no chat".

---

## 9. Upstream functions

Checked at `origin/fork-base` `ad60bd15`. "Apart from" is the nearest insertion of a branch in the same file (`git diff -U0 origin/fork-base...origin/feat/*`). The trial assembly was not run.

| File, function | Insert | Place | Apart from |
|---|---|---|---|
| `src/backend/worker.rs`, `handle_command` (8752) | `let Some(command) = self.plugin_gate(command) else { return };` | before 8802 `match command {`: after the blocked and read-only checks. A released ticket comes back in through `Command::Plugin` and leaves this line as the plain upstream command, after the gate repeated `blocklist` and `destination_writable` (12102) | external-tools 8984 |
| `src/backend/worker.rs`, `archive_message` (7413) | three lines: open a batch when a part is due, close it in the error arm, end the part and close it | before 7458 `if let Err(error) = self`; before 7463 `return false;`; after 7464 `}` | remote-transcription 7534 |
| `src/backend/worker.rs`, `send_files` (14303), `send_pasted_image` (14462) | `let turn = self.plugins.with_part(turn);` | after 14370 and after 14498, both `let (previous, turn) = self.send_turn(&chat);` | remote-transcription 13651 |
| `src/backend/worker.rs`, `take_turn` (17341) | `part: None,` in the one literal of `SendTurn` | 17347 | none near |
| `src/backend.rs`, `SendTurn` (161) | the field `part`, whose drop tells the gate that the part failed or was cancelled | after `gate` | none near |
| `src/backend/worker.rs`, `edit_settled` (13831) | one line that ends or parks the part | after its last `match`, before the closing brace (13870) | remote-transcription 13651 |
| `src/backend/worker.rs`, `emit` (2655) | none new: phase 2's tap answers "swallow" for `SendRefused` and `EditRefused` of a ticket | | external-tools 2672, message-history 2697 |
| `src/app.rs`, `send_pending` (8925) | one line that says how many commands are one Send | before 9055 `for send in sends {` | translation 8820, message-history 9280 |
| `src/ui/conversation.rs`, `composer` (1587) | the card and the host's "Not checked" line | after 1604 `upload_strips(app, ui, &chat.id);`: later returns (selection, blocked, read-only) would hide a parked text | tone-guard 1685 |
| `src/ui/conversation.rs`, `composer` | `composer-band` | after 1740 `app.prepare_composer_undo(ui.ctx());` | translation, after 1739: that line |
| `src/ui/polls.rs`, `create` | `poll-band` | after 37 `ui.add_enabled_ui(!app.poll_creating, \|ui\| {`, as its first row | translation, after 36: line 37 |
| `src/ui/dialogs.rs`, `show` (15) | the width and the drawing of `Dialog::Plugin` | after 37 `Dialog::ConfirmUnlink => 380.0,` and after 105, the same arm of the second `match` | tone-guard, after 36 and 104: those two lines |
| `src/model.rs`, `Dialog` (3615) | `Plugin(..)`. `tab_title` and `find_action` match on `Page`, so a dialog does not touch them | after 3618 `ConfirmUnlink,` | tone-guard, after 3617: that line |
| `src/ui/settings.rs` | none new: `settings-band` is drawn by phase 2's section, in the way of `llm_providers::with_section` (311) | | |
| `src/archive.rs` | none new: tickets join `data::lifecycle` (`DATA-INSERTIONS.md`) | | |

Differences from P3: `send_text`, `store_and_send` and `outbound` need nothing. `outbound` receives its turn from a command, so the gate takes the part out of `Command::Outbound` before upstream sees it. `polls.rs` anchors by the line, not the number: check it again after a rebase.

Facts of upstream the design leans on, each to be pinned by a test:

- `App::send_text` (8759) writes the edited text into the bubble **before** the worker hears of it. When an edit gets a ticket the gate calls `emit_message`, which puts the archived text back.
- `send_text` of the worker (11743) sends even if its row could not be stored; `store_and_send` (14773) does not.
- `edit_text` (13722) checks for a client, not for a live connection, unlike the others.
- `insert_message` (`archive.rs` 2213) opens no transaction of its own, hence the batch in `archive_message`.
- The worker's runtime has two threads (`backend.rs` 2182): a task spawned inside a batch could send before the batch commits. The batch therefore closes inside `archive_message`, before `send_text` spawns.

---

## 10. Tests this phase owes

Named after what a user would notice. Each runs with fixtures; the kills run the worker over an encrypted archive and drop it without `Shutdown`.

**Tickets**
- `a_text_survives_a_kill_after_every_step`: rows 1 to 12 of section 7; one place each time, nothing sent at start or on reconnect.
- `no_kill_makes_a_message_leave_twice`: also with a row stored, the network call made and `Sent` never handled.
- `a_send_no_hook_matches_writes_nothing_and_goes_as_today`, for each of the three kinds.
- `texts_leave_in_the_order_they_were_sent`, with verdicts in the reverse order, a text without a hook in between, and a parked one that delays none.
- `a_check_that_never_ends_frees_the_chat_at_its_deadline`.
- `three_files_and_a_paste_are_one_ticket`; a cancelled one ends, a failed one parks alone with what did not go, order kept.
- `a_missing_file_keeps_the_whole_send_back`.
- `a_refusal_keeps_the_text_when_something_else_was_typed`: blocked, quote gone, read-only, offline between check and send, edit refused by WhatsApp.
- `an_edit_that_waits_shows_the_old_text_in_the_bubble`.
- `clearing_deleting_unlinking_takes_held_texts_and_their_records`, also by official ZapFast in between; a merged privacy id keeps them.
- `an_archive_that_cannot_store_the_row_still_ends_or_parks_the_ticket`.

**Hooks**
- `transforms_run_in_the_users_order_then_every_guard_sees_the_final_text`.
- `no_guard_is_skipped_silently`: error, bad answer, timeout, trap twice, suspended, locked chat, turned off while checking; for `pass` and `park`.
- `a_trap_of_another_delivery_calls_the_hook_again`, same `id`, higher `attempt`, one card.
- `only_the_users_action_on_that_ticket_releases_it`: no `cause`, a used one, one of another ticket, one from another plugin, an event, `ready`, after a restart.
- `an_accepted_finding_is_not_asked_twice_and_a_new_one_keeps_the_card_open`.
- `what_cannot_be_answered_cannot_be_sent`: `stop` and `unchecked` without `answer`, and the host's finding with `answer` off.
- `turning_a_plugin_off_or_removing_it_never_sends`, and the card says what is left to do.
- `cancelling_ends_the_providers_request_and_nothing_else`.
- `a_plugins_button_works_while_its_hook_waits`.

**The card and trees**
- `the_card_is_drawn_while_selecting_when_blocked_and_when_read_only`, in both directions of writing; it never takes the focus; the worst finding is first; it is announced.
- `a_locked_chats_card_and_toast_name_nobody_outside_the_folder`.
- `a_missing_band_is_asked_for_once`, again after `ui.refresh`, a session `none` or an edit, not after a stored `none`, also across a restart.
- `a_hidden_translation_comes_back_after_a_restart_and_not_before`.
- `a_new_tree_never_loses_what_was_typed`; Save follows `if-changed`; a dialog needs a gesture; Escape closes it.
- `restoring_says_why_it_cannot`: `busy`, `not-open`; it keeps the quote and the edit.
- `each_anchor_is_drawn`, one per new insertion.

**Calls**
- `a_providers_error_never_shows_its_body_or_the_key`; each row of the table in 3.3 with its code and `detail`; tokens with an empty answer.
- `llm_request_reaches_only_declared_paths_of_the_providers_origin`: `..`, `//`, a redirect, another host.
- `settings_changed_comes_once_when_the_edit_ends`; a plugin cannot choose its provider.
- `every_reader_accepts_what_an_older_or_newer_side_wrote`: a ticket key read by the chat's shape, old plain `args`.

**Adoption**
- `every_old_row_becomes_one_parked_ticket_at_any_kill` (P4), under SQLCipher, with and without the column `scenario`, with broken `mentions`, twice after a downgrade; nothing sent, no old trigger left.
- `an_adopted_held_text_says_why_before_and_after_the_plugin_is_installed`: both forms of `reason`.
- `the_old_address_picks_its_one_provider`: one, none, two.
- `nothing_already_translated_is_translated_again` after adoption.

**Both plugins**, with `parlo plugin test`: section 7 from start to end; the same with a caption and with an edit; with the preview off; with Send anyway on, over a second guard.
