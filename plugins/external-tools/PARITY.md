# External tools: parity with the branch

Read from `origin/feat/external-tools` at `6dde551e6cbbaa04b307576ee2c969b4e1ad77cf` (on `fork-base` `ad60bd1545c8f61723635fd4223a597a9bddac76`); the files below are the same at `ab5ac625` (2026-12-29). Built against `docs/specs/phase-5-6.md` and the drafts of phase 5 in `plugins/sdk/`. **No Parlo offers those names yet:** the plugin compiles and its logic is tested against a made-up host, and nothing here ran in Parlo.

To see what to port again:

```
git diff 6dde551e6cbbaa04b307576ee2c969b4e1ad77cf origin/feat/external-tools -- docs/EXTERNAL-TOOLS.md src/external_tools.rs src/external_tools src/tool_mentions.rs src/app/external_tools.rs src/app/tool_mentions.rs src/backend/worker/tool_mentions.rs src/archive/tool_notes.rs src/archive/tool_transcriptions.rs src/ui/external_tools.rs src/ui/tool_mentions.rs src/ui/settings.rs assets/external-tools
```

## Files

| Branch | Here | What is not here |
|---|---|---|
| `src/external_tools.rs` | `core/src/external_tools.rs`: what is sent and read; `core/src/plugin/jobs.rs`, `orca.rs`: in what order | HTTP, the form, the rule for addresses, running and finding the CLI, the variables taken out of its environment (the manifest): the host's |
| `src/external_tools/orca_watch.rs` | `core/src/external_tools/orca_watch.rs` | |
| `src/external_tools/i18n.rs`, `assets/external-tools/i18n/` | `core/src/texts.rs`, `i18n/` | |
| `src/tool_mentions.rs` | `core/src/tool_mentions.rs` | `may_ask` (the host sees the keystrokes); the allowed tools of a chat (`AccountTools`), now the host's setting `allowed` |
| `src/app/external_tools.rs` | `core/src/plugin/jobs.rs`: `confirmed`, `compose`, `place` | |
| `src/app/tool_mentions.rs` | `core/src/plugin/jobs.rs`: `intercept`, `mentioned`, `answered`, `finish`; `core/src/plugin/bubbles.rs`; `core/src/plugin/chats.rs` | the message box |
| `src/backend/worker/tool_mentions.rs` | `core/src/plugin/replies.rs`, `orca.rs` | sending |
| `src/archive/tool_notes.rs` | records, see "Records" | the tables |
| `src/archive/tool_transcriptions.rs` | `transcriptions` in `core/src/plugin/jobs.rs` | the table: the shared type `parlo.transcript` |
| `src/ui/external_tools.rs`, `src/ui/tool_mentions.rs` | `core/src/ui.rs`, the manifest | drawing |
| upstream's `Row::line` and `message_copy_row` | `core/src/transcript.rs` puts places and cards into the line | the line itself: `copy` of `messages.read` (step E). On a Parlo without it (`option:messages.read.copy@1`) nothing is sent, and the plugin says that Parlo has to be updated |

## Records

| Key | Owner | What |
|---|---|---|
| `job/<id>` | the chat; for a contact's mention, the message | a question to a tool and how far it came: `queued` (nothing left), `asking` (it may have), `reading` (a bot's chat), `said` |
| `reply/<job>-<turn>` | the message | an answer to a contact until its send ends. The key is also the send's `client-token` |
| `note/<id>` | the chat | a bubble. A question has the id of its send |
| `draw/<id>` | the chat | that bubble is not drawn yet |
| `orca/<bot>` | the chat | the bot's chat about this one |
| `count/<tool>` | the chat | when the tool was asked in the last hour |
| `asked` | the message | its mention was looked at |
| `badge`, `redraw` | the chat; the app | it wears the mark; everything is being drawn again |
| `turned-on` | the app | when the plugin was last turned on: what had not left by then does not leave by itself |
| `filed/<id>` | the account | that bubble of the branch was filed, also when the user deleted it since |

What a job writes after a pause is written with `if-present`, so an answer that comes after the user cleared the chat or deleted the question writes nothing.

## Behaviours

**Tested**: *b* by the branch, and ported; *c* in `core/tests/stories.rs` or a new unit test; *-* it is the host's.

### Settings

| What the user sees | Carried by | Tested |
|---|---|---|
| A list of tools, edited in place: kind, name, address or bot's name, Answer; add and remove | `list@1` with `enum@1`, `secret@1`, `shown-when` | - |
| Answer is on and the limit is 10 for a new tool; the limit goes from 0 to 100; a prefix | the manifest; `Tool::default` | c |
| A row without a name or a place is kept and not offered | `Tool::usable` | c |
| An entry of a kind this version does not know is skipped, the others work | `tolerant` | b |
| "Ask tools by mention (@)", off by default | `bool` setting | - |
| The chats with mentions allowed, with their tools and Turn off, or "None", the first allowed first. **Changed**: their heading is the setting's name, "Allow tool mentions" | `choices@1` on the plugin's page | - |
| Removing a tool unchecks it in every chat of every account | the host (`choices@1`); the mark goes too (`redraw_badges`) | c (the mark) |
| **Changed**: a renamed tool keeps its chats, and two tools of one name are checked one by one. On the branch the name was all there was | item ids (accepted, difference 2 of the spec) | - |
| **Changed**: the address is a secret: it is not shown again, and is kept in the keyring | `secret@1` | - |

### Forward dialog

| What the user sees | Carried by | Tested |
|---|---|---|
| **Tools** above **Chats**, filtered by the same search, in Settings' order; nothing when there are none | `forward.destination@1`; `ui::destinations` | c |
| A second step with the tool, its kind and an optional prompt (4,000 characters, several lines, Ctrl+Enter) | the row's `note` and `prompt` | c |
| **Changed**: the sentence under Prompt ("it gets them either way") and the example inside the field are gone, the label says "Prompt (optional)" | a row has a label and a limit only | - |
| Back keeps the prompt, another tool too; a new dialog starts empty | the host | - |
| The prompt goes trimmed; a blank one is as if there were none | `prompt_to_send` | b, c |
| "Downloading media for X…" when something has to come, then "Sending to X…"; the dialog closes | `ui.toast`; `files`, `compose` | c |
| Over 64 MiB, a webhook only: refused in the dialog. If the real files are larger than their senders said, the same words come after it closed | `accepts`; `http.fetch` | c |
| "The messages are not loaded": the dialog stays open | the error of `forward.confirmed` | c |
| "Could not download the media for X" | `media.ensure-local` | c |
| An app lock during the download cancels the send in silence | the confirmation is void (`cancelled`) | c |
| **Changed, better**: a forward goes on after Parlo was closed, for 24 hours, if nothing had left | record `queued` | c, at every call |
| Sending again is always a new click | the host | - |

### What a tool receives

The lines, markers, places, cards, transcriptions, `conversation`, `messages` and files are those of `docs/EXTERNAL-TOOLS.md`, with the same names in the JSON. Tested: b, and c for what now comes from `messages.read`.

- The same chat and account always have the same `conversation.key` and `account`; the account's id is left out until it is known.
- A transcription is the newest one that is not blank and whose writer read it for sure (`state: read`); one under way is no record, so the message goes without it. **Changed**: transcriptions of any plugin that shares them count.

### Webhook

| Behaviour | Carried by | Tested |
|---|---|---|
| HTTPS, or HTTP to this computer; otherwise "A webhook must use HTTPS, or HTTP on this computer or your local network". **Changed, wider**: plain HTTP may also go to the local network, such as `http://192.168.0.10:5678`, which the branch refuses. HTTPS to the local network works there and here | `lan = true` in the manifest, without which the host also refuses an HTTPS name that leads to the local network; the host refuses it when typed and at each request; these words for the second | c (the words) |
| A JSON body without files, a form with them | `Envelope::json`, `form` | b |
| No redirect, no cookies, the proxy of Settings, 5 minutes. **Changed**: `User-Agent: Parlo/<version>` | `http.fetch` | - |
| The `text` of a JSON answer, or a plain answer; empty is no answer; over 64 KiB is refused | `read_answer` | b |
| "X answered with HTTP 500", "X could not be reached": never the address nor the body | `texts.rs` | b, c |
| Never sent twice | `asking` is stored before the request, and never asked again | c, at every call |
| New: "Could not read the OS keyring" when the address is locked away | the code `keyring-unavailable` | c |

### Orca bot

| Behaviour | Carried by | Tested |
|---|---|---|
| `ORCA_CLI_COMMAND`, else `orca`, or `orca-ide` on Linux; none of the caller's `ORCA_*` identity | the manifest | - |
| "Orca was not found on this computer". New: words for a program the user did not approve | `OrcaFailure` | c |
| A bot's name has only letters, digits, `-`, `_` | `orca_bot` | b |
| The bot reads the prompt, the messages, quoted transcriptions, the files' paths and the note to answer in the chat | `orca_message`; `{ "file" }`; `process.file`. **Changed**: a path is good for 7 days | b, c |
| It sees who writes: `whatsapp@name@number` | `orca_sender` | b |
| One bot chat per WhatsApp chat and bot, kept once Orca names it, before the answer | record `orca/<bot>` | c |
| A second send waits for the first to be placed, at most 105 seconds, and goes to the same chat | `OrcaChats` | b, c |
| A closed bot chat is replaced by a new one; a send that timed out is not repeated | `goes_to_a_new_chat` | b, c |
| Clearing or deleting the WhatsApp chat, or unlinking, forgets its bot chats | the record's owner | c |
| The answer is what follows this message, read every 2 seconds for 5 minutes; "X did not answer in time. Its answer is in Orca." | `Watch`, `follow` | b, c |
| Later turns come too, until 2 minutes of quiet, 30 minutes at most | `Watch::keep_following` | b, c |
| **Changed, better**: reading goes on after Parlo was closed; it looks once more, whatever time passed | record `reading` | c, at every call |
| New: a bot's chat whose newest entry is an error is not used again: it is read once before each send, and the message goes to a new one. If it cannot be read, or the bot is still at work, the message goes there as before | `is_over`, `ended` | c |
| New: an error at the end of the chat ends the wait at once, after what the bot said before it, with "X stopped. Ask again to start a new conversation with the bot." and Orca's reason; the chat is forgotten. An error from before our message counts once that had 15 seconds to show | `Watch::stopped`, `follow` | c |
| **Changed**: a message that Orca took is never sent a second time, not even when the chat turns out to be dead: the bot may have done something, and a message that waits there may still run. The user asks again | `follow` | c |
| Orca's own reason in the error, on one line, cut to 300 bytes | `orca_reason` | b |

### The answer in the message box

| Behaviour | Carried by | Tested |
|---|---|---|
| A draft in the chat the messages came from, open or closed, with a toast; never sent | `composer.compare-and-set`; `place` | c |
| A later turn replaces the draft while it is untouched | `expect` | c |
| **Changed**: with the box in use the answer is a bubble in the chat, with Copy, Approve and Delete; it is no longer copied by itself. Later turns grow that bubble | difference 1 of the spec | c |
| "Sent to X" when there is no answer, and the error in a toast | `finish` | c |
| New: if Parlo closes while the tool has the messages, a bubble says that they may have arrived and are not sent again. On the branch this was lost | `ForwardInterrupted` | c, at every call |
| **Changed**: an answer that comes after the chat was cleared is dropped. On the branch it was still put in the message box | `if-present`; the confirmation dies with the chat | c |

### Asking by mention

| Behaviour | Carried by | Tested |
|---|---|---|
| `@name` anywhere in the text; any case, whole name, the longer one wins, never inside an address or a word | the host's match (`mention`) and `find`, the same rules | b |
| `@` opens **Tools** above the members, "Asks in private"; the line above the box | `composer.mention@1` | c (what is offered) |
| No typing state from the first letters of a name on | the host | - |
| Two tools, or the name alone, send nothing and say why; the text stays | `stop { restore: original, reason }` | b, c |
| With files attached, or while editing, a mention is ordinary text | `kinds = ["text"]` | - |
| Nothing goes to WhatsApp; the box empties | `stop { restore: none }` | c |
| A bubble with its state: waiting, answered, no answer, the error, or closed before it came | `timeline-band@1`; `ui::bubble` | c |
| A bubble for each turn, with Copy, Approve, Delete and text that can be selected | the same | c |
| Deleting the question while the tool works drops the answer | its job goes with it | c |
| Approve fills an empty box, else asks Replace, Add to the end, Cancel; nothing is sent | `compare-and-set`, a tree of the session | c |
| "@X answered in Chat" when that chat is not on screen, and nothing under the app lock | `ui.toast { chat }` | c (the words) |
| **Changed**: a new bubble does not scroll while older messages are read | difference 3 of the spec | - |
| Bubbles survive a restart, go with the chat, never leave this computer | records | c |
| "Only you see this" on every bubble | the host's frame, so the plugin does not repeat it | - |
| New: a question whose instance ended before anything left is asked after all within 10 minutes; later it says that Parlo closed. The spec marks it at once | record `queued` | c |

### Mentions by contacts

| Behaviour | Carried by | Tested |
|---|---|---|
| **Allow tool mentions (2)** in both menus: each tool with its check, "(cannot answer)", "No external tools. Add one in Settings."; none in channels | `choices@1` in `chat-menu` | - |
| A toast when a chat may, or may no longer, ask a tool | `say_switched` | c |
| A mark in the header, and its words on the chat's row | `chat-badge@1` | c |
| Checked per account, chat and tool; survives a restart and a cleared chat; goes with unlinking | the host | - |
| Only new, unread text from someone else, not edited, not older than the check, one tool, something to ask | `incoming` | b, c |
| Not our own messages, nor a tool's answers | `from-me` | c |
| At most N an hour per chat and tool, else a bubble says so. **Changed**: the count survives a restart | `Asked` | b, c |
| The tool gets the question and the message with who wrote it | `compose` | c |
| The answer goes as a reply to that message, after the prefix, once per turn | `outbox.send`, one token per turn | c, at every call |
| "Sent automatically by @X" under it, from the first frame | `band` | c |
| No answer, or a reply that cannot go: nothing is sent, and a bubble says why (offline, read-only, message gone) | `not_sent`, `ticket.changed` | c |
| New: "The reply may not have arrived. It is not sent again." | the part's state `unknown` | c |
| New: an answer that Parlo's closing held back for more than 10 minutes is not sent; the bubble says so | `resume_replies` | c |
| New: once the tool is unchecked in the chat, removed, or no longer answers, nothing it was asked before goes to the contact, and a reply that waits is taken back | `taken_away`, `take_back` | c |
| New: with the plugin turned off and on again, a question, a forward or a reply that had not left does not leave; the bubble says that Parlo closed. The same holds at a start of Parlo while old data is still being taken over | record `turned-on` | c, at every call |

Not logged: names, addresses, texts and answers. A line has a step and an error code. Tested.

## Differences to know

- Consent has to name the local network, and that is the host's sentence: in `phase5/exits` it says only "Send what it holds to the addresses you type in its settings". The plugin's description and its settings say it meanwhile.
- Automatic replies wait for the account's pace and can end parked after 10 minutes, or be refused over a plugin's limit; the bubble then says why. On the branch they went at once.
- Other plugins' hooks (translation, tone guard) see automatic replies. One that a guard parks waits in its card for the user.
- Chats the phone locked are hidden from plugins. Adoption must turn "Include locked chats" on, or they lose their tools.
- Everything is translated into Brazilian Portuguese; the branch had nine texts of its own and the rest in English. Other languages have what the branch and Parlo's catalog had. `import-translations.py` puts the branch's words "tiver Answer ligado" back in `i18n/pt-BR.json`: they must say "Resposta", as the switch does here.
- An answer too large to draw is cut in its bubble; Copy and Approve give all of it.
- A MIME type that could end a header line goes as `application/octet-stream`, as on the branch, now by the host.

Kept as they are on the branch, worth knowing:

- A message with several lines can imitate another message's line in the transcript. A webhook has `messages` to tell them apart; an Orca bot does not. Only transcriptions are quoted.
- A bot that says the very same words in two turns has the second one dropped (`Watch::unseen`).
- One moment cannot be told from its neighbour: after `asking` is stored and before the request leaves. An instance that ends there asked nobody, and the user is told that the tool may have been asked.

## What the transcription plugin must add

`plugins/transcription` (id `parlo.remote-transcription`) keeps its texts for itself today. For its transcripts to go with a forward:

1. In the manifest, `[[provides]] type = "parlo.transcript"`, and the feature `phase-5` of the SDK.
2. On the `put` of a finished transcript, `share: "parlo.transcript"` and `state: "read"`, on the message that owns it. The value has `text`, not blank, and `language` if it is known; the provider and the model stay out of it.
3. Nothing shared while one is under way or failed, and the record deleted or replaced when it is made again.
4. On `ready { updated }`, every transcript it already has written again in that form, or the old ones are never found.

Without that plugin, or with the pair cut by the user, messages go without the field.

## Adoption

The host moves the settings and hands over the rows (`src/plugins/legacy.rs`, `src/plugins/legacy/tools.rs`); `core/src/plugin/adopt.rs` files them after `ready`, tested at every call. Proof with the real package: `who_used_the_external_tools_goes_on_with_them`.

| Old | New, by the host |
|---|---|
| setting `external_tools`: `{ name, kind, target, answer, auto_limit, auto_prefix }` | items of `tools`: `name`, `kind`, `url` (into the keyring) or `bot`, `answer`, `limit`, `prefix` |
| setting `tool_mentions` | `mentions` |
| table `tool_mention_tools`: `chat, tool, since` | `allowed` of the chat, for each item whose name, trimmed and in small letters, is `tool`; `since` in milliseconds |
| table `tool_mention_chats`: `chat, since` | `allowed` of the chat for every item, from that moment; one the chat already has keeps its own |

| Item of `legacy.read` | Row |
|---|---|
| `external-tools.chats` | `{ chat }`: the chats with something in `allowed` after the move |
| `external-tools.orca-chats` | `{ chat, bot, orca-chat }`, from `tool_orca_chats` |
| `external-tools.notes` | `{ chat, note }`, `note` being the JSON in `tool_notes.body`, times in seconds |

An item gets its id once, beside the copied settings, and the list is saved after every address is in the keyring. A locked keyring puts all of it off to the next start. A tool the user added meanwhile stays, after the old ones; so does what was ticked in a chat. An address the host would refuse (plain HTTP outside the local network) does not come along: the tool comes without one. `auto_limit` above 100 becomes 100.

No old question is asked again, and no message from before is answered: only a message that comes in while the plugin is on is.

What is not understood or too large is said with `skipped`, and the host keeps where it was. A question left waiting becomes interrupted. A note of kind `auto_sent` becomes the mark under its message.

## Stories

`tests/*.toml`, written in the steps section 10 of the spec proposes; **no Parlo can play them yet**: a forward to a webhook, one that finds the message box in use, a private question, a contact's mention with the limit, one cut by a restart, an Orca bot in two turns, a cleared chat, and the check of a chat with its mark.

## For the trial

What no test shows. A person does these on a candidate build, on a copy of a profile that used the branch.

- [ ] A real webhook with a key in its address, with text alone and with a photo, a video and a voice message; one that answers after four minutes; no network; the proxy of Settings.
- [ ] A real Orca bot on Windows and on Linux: the program's approval, a reused chat, a chat closed in Orca, a bot that goes on after its first turn, a picture the bot opens.
- [ ] Parlo started from an Orca terminal.
- [ ] The Forward dialog: search, the second step, Back, Ctrl+Enter, a short window, a screen reader.
- [ ] The line above the message box and the `@` list, in a group and in a direct chat; that the other side never sees "typing".
- [ ] The bubbles: selection across them, a long answer, a dark theme, Portuguese, a language written from right to left.
- [ ] Two accounts with the same contact: each has its own bot chat and its own checks.
- [ ] A contact's mention from another phone: the reply, its mark, the limit, the same with translation and tone guard on.
- [ ] A voice message with the transcription plugin on, off, and without it.
- [ ] The chats, bubbles and bot chats of the old profile.
