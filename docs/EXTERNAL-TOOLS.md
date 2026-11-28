# External tools

A fork feature (`feat/external-tools`). Select messages, press **Forward…**,
and pick a tool under **Tools**, above the chats. The next step shows the
tool and an optional **Prompt**; **Send** (or Ctrl+Enter) sends, **Back**
returns to the list. The tool gets the messages; with **Answer** on, its
answer comes back as a draft in the message box of the chat the messages
came from. ZapFast never sends the answer: you read it, edit it, and send it
yourself.

Tools are listed in **Settings → External tools**. Each has a kind, a name,
a target and the **Answer** switch. A row without a name or target is kept
but not offered.

The text and media of the messages you pick leave ZapFast for the tool.
Every send starts with your click; nothing is sent on a schedule or by
itself.

## What a tool receives

The text is what Ctrl+C copies from a selection: one line per message,
`[time] Name: text`, with markers such as `[photo]` or `[voice message, 0:12]`.

Locations, live locations and contact cards are spelled out in the text,
where Ctrl+C keeps only `[location]` or `[contact: Name]`:

- `[location: Padaria, Rua A 10 (-23.5, -46.25) https://maps.google.com/?q=-23.5,-46.25]`
  (the name and address when the sender gave them),
- `[live location, accuracy 12 m (-23.5, -46.25) https://maps.google.com/?q=…]`,
  or `[live location ended …]` once the sender stopped sharing (the last
  position this device was given; WhatsApp keeps newer ones on the phone),
- `[contact: Ada Lovelace, +1 555 010 1234, +44 20 7946 0000]`, every
  telephone number on the card.

Each send also names its **conversation**: `key`, the WhatsApp chat's id
(`<number>@s.whatsapp.net` for a person, `<id>@g.us` for a group), and
`account`, the Parlo account's own id (left out until the account knows it).
The same chat of the same account always has the same key and account, so a
tool that keeps threads can file every forward from one chat in one thread,
and the same contact seen from two linked accounts in two. Parlo has no
"new conversation" choice: a tool that wants one can start it by itself.

Pictures, videos, GIFs, audio and voice messages also go as files. ZapFast
downloads any that are not downloaded yet before it sends. Documents and
stickers stay as their markers in the text.

### Audio transcriptions

An audio or voice message that Parlo has already transcribed (remote
transcription, `feat/remote-transcription`: **Transcribe** in the message's
menu) goes with its transcription, marked as one, so the tool does not have
to transcribe the audio again. The audio file still goes too. A webhook gets
it in the message's own `transcription` field (see "Webhook"), never mixed
into the transcript line or a caption; an Orca bot reads it in a labelled
block under the message's line (see "Orca bot"). A tool that finds it can
skip its own transcription.

- Only a finished transcription is sent, so `status` is always `"done"`
  today. A tool should treat a message without `transcription` as not
  transcribed, use the text only when `status` is `"done"`, and ignore keys
  and `status` values it does not know: later versions may add some.
- A transcription still under way when you send is not waited for, and the
  send is not held back: the message goes without the field, exactly as an
  audio never transcribed does, and no `"pending"` status is sent (see
  below why). Send again once the text shows under the audio to include it
  (in the rare case remote transcription could not file the text in the
  archive, the window shows it but a forward does not carry it).
- A failed transcription, or one that came back blank, is not sent.
- Without a transcription, the message and the whole body are exactly what
  they were before this field existed.
- The provider and model that made the transcription are not sent.

A transcription is machine-made text: it can be wrong, and it is whatever
was said in the audio, so a tool must treat it as untrusted input, as it
treats the messages themselves. For an Orca bot each line of it is quoted
(`> `), so words spoken in the audio cannot pass for another message's line
or for Parlo's own text.

The transcriptions are read from the account's encrypted archive, where
remote transcription files each finished one. The two features are separate
branches of the fork (`FORK.md`), and each must build and work without the
other, so external tools shares no code with remote transcription: it reads
that feature's `transcriptions` table by its columns (`chat`, `message`,
`text`), and a build without remote transcription, or with a table of
another shape, simply has no transcriptions to send. A test fails in
`release` if that table loses one of those columns. Remote transcription
knows which transcriptions are under way, but only in its own code, which
this branch cannot name; that, not a limit of WhatsApp or of the archive, is
why an unfinished transcription is not sent as `"pending"`.

Remote transcription is also a plugin, `parlo.remote-transcription`. Its
finished transcripts are read first, from the archive's `plugin_records`
table, and the older table fills in what it lacks. They go only while the
plugin is installed, and only for chats it may see: outside its scope, or in
a locked chat without "Include locked chats", they are not read.

What this adds to a send: a webhook already received the audio file, and
now gets its words as text too. An Orca bot never gets the audio itself,
only its path on this computer (see "Orca bot"), so a bot whose tools cannot
read files now gets the audio's words for the first time, and Orca may pass
them to the model provider the bot runs on.

The **Prompt**, up to 4,000 characters, tells the tool what to do with these
messages, such as "Summarize this negotiation and open a ticket". The prompt
goes in a field of its own, apart from the messages, and a tool that does not
know it can ignore it. Left blank, the tool gets exactly what it got before
the field existed. **Back** keeps what you typed; the field starts empty each
time the dialog opens.

## Webhook

The target is a URL: HTTPS, or HTTP only to this computer (`localhost`,
`127.0.0.1`, `::1`). Put any key in the URL itself, such as
`https://example.com/hook?key=…`. ZapFast uses the Settings proxy, sends no
cookies and follows no redirect.

- Text only: `POST` with `Content-Type: application/json` and the body
  `{"text": "…", "prompt": "…", "conversation": {…}, "messages": […]}`
  (`prompt` only with a prompt).
- With media: `POST` as `multipart/form-data`, a `text` field, a `prompt`
  field when there is a prompt, `conversation` and `messages` fields holding
  the same JSON (`Content-Type: application/json`), and one `file` part per
  file, named `1.jpg`, `2.ogg`… in the messages' order, with the file's MIME
  type.

`conversation` is `{"key": "<chat id>", "account": "<our id>"}`. `messages`
has one entry per forwarded message, in order: `id`, `timestamp` (Unix
seconds), `from_me`, `sender` (the sender's id), `text` (its line of the
transcript), for an audio or voice message already transcribed its
`transcription` (see "Audio transcriptions"), and, for a location or a
contact, its fields:

```json
{"location": {"latitude": -23.5, "longitude": -46.25, "name": "Padaria",
  "address": "Rua A 10", "url": "https://maps.google.com/?q=-23.5,-46.25",
  "live": false}}
{"location": {"latitude": -23.5, "longitude": -46.25,
  "url": "https://maps.google.com/?q=-23.5,-46.25",
  "live": true, "accuracy_m": 12, "ended": false}}
{"contact": {"name": "Ada Lovelace", "phones": ["+1 555 010 1234"]}}
{"transcription": {"source": "audio", "text": "See you at ten.",
  "status": "done"}}
```

`name`, `address`, `accuracy_m` and `transcription` are left out when the
message has none. A
query by mention (below) carries the conversation but no `messages`.

The answer is the response body: the `text` field of a JSON body, or a plain
text body as it is. An empty answer, or a JSON body without `text`, means
there is nothing to put in the message box. Answers over 64 KiB are refused.
The tool has 5 minutes to answer. Any status other than 2xx shows as an
error naming only the status.

## Orca bot

The target is the name of a bot of the Orca app on this
computer, as `orca bot list` shows it. ZapFast runs the Orca CLI
(`ORCA_CLI_COMMAND`, else `orca`, or `orca-ide` on Linux):

1. `orca orchestration send --from whatsapp@<name>@<number> --to bot:<name>
   --type handoff --chat <id> --subject Parlo --full` hands the bot the text
   in the bot's chat about this WhatsApp chat (see "One bot chat per
   WhatsApp chat" below). With a
   prompt, the message is `Prompt:`, the prompt, a blank line,
   `Forwarded messages:` and the text; without one it is the text alone.
   Under the line of an audio or voice message already transcribed (see
   "Audio transcriptions"), the text has a block of its own: a line
   `🎙️ Audio transcription:`, then the transcription with each of its
   lines quoted (`> `). The label is English, as the rest of the message is.
   Media is not attached: the message lists the paths of the downloaded files
   on this computer, and the bot sees them only if its own tools can read
   files. The message ends with a note asking the bot to answer in the chat
   and not with `orca orchestration reply` (see below).
2. With **Answer** on, `orca agent read <chat>` reads that chat every 2
   seconds, for up to 5 minutes, until the bot's turn is done; what the bot
   said after the message (found by the id Orca gave it) is the answer.
   Without **Answer**, or when time runs out, the answer stays in the bot's
   chat in Orca.
3. A bot may end its turn before it has the whole answer: it says "I'm
   looking it up, I'll send the figure when the query finishes", leaves the
   query running in the background, and starts a new turn when it ends. So
   after the first answer Parlo keeps reading the chat every 5 seconds, and
   what the bot says in each later turn comes too: in the Forward dialog the
   draft becomes everything the bot said, while the message box still holds
   the earlier answer untouched (otherwise it is copied, as any answer to a
   box in use); a question by mention gets one more answer bubble per turn;
   a contact's mention gets one more reply per turn. Parlo stops reading once
   the chat has been quiet for 2 minutes, and after 30 minutes at most; a
   bot whose background work takes longer finishes in Orca only.

### One bot chat per WhatsApp chat

The sender is the WhatsApp chat, `whatsapp@<name>@<number>`, as Orca's
Telegram chats read `telegram@<user>`: the chat's name (spaces and anything
but letters, digits, `.`, `-` and `_` become `_`, at most 40 characters) and
the user part of its id, the phone number of a person or the id of a group.
A chat with no id to name keeps the old sender, `parlo`. So Orca, its bot and
its owner see which conversation a message comes from. This sends Orca the
chat's name and number, on this computer, as the messages already go.

Orca titles a chat it starts with `--chat new` as `<sender>: <subject>`, and
it requires a subject, so the title reads `whatsapp@Ada@5511999990000:
Parlo`. Orca has no way to give a chat a title of its own choosing, or to
rename one from the CLI, so the title cannot be `whatsapp@<name>@<number>`
alone.

The bot chat is kept by the conversation's key: the WhatsApp chat's id, in
the account's own archive, so one contact seen from two linked accounts has
two bot chats. The first send about a WhatsApp chat to a bot starts a new bot
chat (`--chat new`); Parlo keeps its id (`orca bot chats` prints the same
ids) in the account's encrypted archive (`tool_orca_chats`, by WhatsApp chat
and bot) as soon as Orca names the chat that took the message, before the bot
answers. Sends about the same chat and bot take turns placing their message:
a second forward made while the first is still being handed over (at most a
minute and a quarter, two CLI calls) waits for it and then goes to the chat
it started, instead of starting another. Before, the chat was kept only with
the bot's first answer, so a second forward made while the bot was still
working on the first started a chat of its own (#5). The Orca bot reads the
text, so it gets locations and contacts spelled out as above, not the JSON
fields; the sender already names the chat.
Every later send about that chat, from the Forward dialog or a mention,
goes to the same bot chat with `--chat <id>`, so the bot keeps the
conversation's context. When Orca refuses that chat (it was closed or
deleted), Parlo starts a new one and keeps that instead. A send that timed out
is not repeated, since it may have arrived. Clearing or deleting the WhatsApp
chat, or unlinking, forgets the bot chats it had. A chat used before already
holds the bot's earlier answers, so the answer is read only once the chat
shows this message, by the id Orca gave it, and only up to the next message
to the bot: what the bot says after another send, or after a message its
owner types in Orca, is not part of this answer or its later turns.

Parlo runs outside any Orca terminal, and current Orca (1.4.282 when this
was written) refuses orchestration mail from outside one unless the command
names its sender (`no_active_sender_terminal`). So Parlo names the sender
after the WhatsApp chat (above), a name no Orca terminal has. Orca keeps no
mailbox for it and cannot make one from outside a terminal:
`orca orchestration check --terminal parlo`
is refused with `stable_pane_required`, and a bot that mails its answer with
`orca orchestration reply`, as Orca tells it to, gets `terminal_not_found`
and says so instead of answering. So Parlo reads the answer from the bot's
chat, and the note at the end of the message asks the bot to answer there.
Earlier versions made a Run with `orca orchestration run-create` and waited on
its inbox; Orca now refuses that from outside a terminal too.

Parlo runs the CLI without the `ORCA_*` caller identity it may have inherited
from an Orca terminal (such as `ORCA_TERMINAL_HANDLE` or `ORCA_ENVIRONMENT`),
so the mail always comes from the WhatsApp chat's sender and goes to the bot
on this computer.

When Orca refuses, the error shows Orca's own reason: its error code and
message, such as `Orca refused the message for BabyShark:
no_active_sender_terminal: …`, and the log has the same line.

Risk: Orca documents no sender identity for programs outside a terminal.
Its own refusal says to pass `--from` with one's own terminal handle; a name
of one's own works today, as it does for the Telegram Bridge plugin
(`plugin:telegram-bridge`), but a later Orca may refuse it, and the error then
names Orca's reason. Keeping one bot chat per WhatsApp chat relies on
`--chat <id>` and on the message id appearing in the text `orca agent read`
returns, both true of Orca 1.4.282's output but undocumented as a format: if a
later Orca drops the id from that text, an answer in a reused chat is not
found and the send reports that the bot did not answer in time, while the
answer stays in Orca. The note asking the bot to answer in the chat is a
request, not a rule: a bot that still tries `orca orchestration reply` answers
with a note that the reply failed. Orca's documented way for any tool to start
a bot is a webhook (through Orca Cloud, set up in the bot's chat), which a
Webhook tool can call; Orca's docs describe it as starting an automation, not
as returning the bot's answer.

Taking turns holds only inside one running Parlo: a send that waits more
than a minute and a quarter for the one before it goes ahead with the chat
known then, and two sends about one chat can still start two bot chats if
the first one's CLI call hangs that long. A webhook gets the conversation's
key and account and must keep its own threads by them; it now also receives
the account's own id and, for a forwarded contact card, every number on the
card, which the text alone already carried in part.

Orca does not say whether a bot whose turn is done still has work running,
so Parlo cannot know when a bot has said all it will: it guesses from
2 minutes of quiet. A later turn past that, or past 30 minutes, stays in
Orca. A contact's mention of such a bot gets one automatic reply per turn,
all sent in your name.

## Asking a tool by mention (@)

**Settings → External tools → Ask tools by mention (@)**, off by default,
lets you ask a tool from the message box of any chat by its name:

```
@Summarize improve this message "hello world"
improve this message "hello world" @Summarize
can you check the tone of this, @Summarize? "hello world"
```

With the switch on, a text that mentions a tool is a private question to it.
Send (Enter, or Ctrl+Enter) sends nothing to WhatsApp: no message, no
receipt, no typing state (the message box stops sending its typing state as
soon as a tool's name starts after `@`), and the chat list's order and unread
counts stay as they were. Instead:

1. The text appears in the chat as a local bubble, framed in the accent
   colour and labelled "Only you see this · @name", with its state: waiting
   for the answer, answered, no answer (the tool has **Answer** off, its answer
   was empty, or Parlo closed before it came), or the error the Forward dialog
   would show (the tool and an HTTP status or Orca's reason).
2. The tool gets the text without the mention as its **Prompt**, and no
   messages: a webhook gets `{"text": "", "prompt": "…", "conversation": {…}}`, an Orca bot a
   message that holds only the `Prompt:` section.
3. The answer appears as another local bubble, "@name answered · Only you see
   this", with **Copy**, **Approve** and **Delete**, and its text can be
   selected. It never goes to the message box by itself and is never sent.
   **Approve** puts it in the message box to review and send yourself; when
   the box already holds text, the bubble asks first: **Replace**, **Add to the
   end** or **Cancel**. When the answer comes while another chat is open, a
   toast says "@name answered in <chat>". An Orca bot that answers in
   several turns (step 3 of "Orca bot") leaves one such bubble per turn.
4. **Delete** removes a local bubble, here only.

Local bubbles are kept in the account's encrypted archive (`tool_notes`), per
chat, and survive a restart. They never reach WhatsApp or your other devices.
Clearing or deleting the chat removes them too.

How a mention is recognised (`src/tool_mentions.rs`):

- `@` at the start of the text or after a space or punctuation, so
  `ada@summarize.com` is not one; then a tool's whole name, in any case,
  followed by a space, punctuation or the end of the text. `@SummarizeX` and
  `@Summarize_x` are not mentions of `Summarize`.
- Only tools with a name and a target count. Any other `@name`, and a group
  member's mention, is ordinary text and is sent as before.
- Two different tools in one text, or the mention with nothing else, send
  nothing: the message box says "Mention only one tool per question" or asks
  for the question.
- The mention leaves the prompt with the spaces around it tidied, and a comma
  that addressed the tool goes with it: `check this, @Summarize? "x"` sends
  `check this? "x"`.
- **Names with spaces.** A tool's name is typed whole after `@`, spaces
  included (`@Research bot find papers`). Typing `@` opens the list with a
  **Tools** section above the group's members (in every chat while the switch
  is on), and picking a tool writes its whole name. When two names fit, the
  longer wins (`@Research bot` over `@Research`). Names that are hard to type
  whole are better without spaces.
- While the text will ask a tool, a line above the message box says so:
  "→ @name · Asks the tool here; nothing is sent to the chat".

Each `@` is a question of its own: the tool gets no earlier question or
answer, and no message of the chat.

## Mentions by contacts (automatic answers)

You may also let a chat's people mention a tool, so that its answer is sent
to them in your name, as a reply to their message, without your approval.
There is no global switch: each chat allows the tools checked for it, one
by one, and none is checked by default.

- Right-click the chat in the chat list, or its name in the chat header (also
  in the header's **More** menu), and open the **Allow tool mentions**
  submenu. It lists every tool in Settings, webhooks and Orca bots alike,
  each with a check while this chat may ask it; pick a tool to check or
  uncheck it. A tool with **Answer** off, or without a target, says "cannot
  answer" beside its name: checking it does nothing until it can. In a
  group, a checked tool may be asked by every member. With no tools in
  Settings the submenu says so.
- While at least one tool is checked, the submenu's row wears a check and
  says how many are (**Allow tool mentions (2)**), the header shows a mark
  beside the chat's name, and its row in the chat list says so in a tooltip.
- **Settings → External tools → Chats with mentions allowed** lists the
  chats with at least one tool checked, with their tools, and **Turn off**
  beside each, which unchecks all of that chat's tools.
- The permission is kept per account, per chat and per tool in the
  encrypted archive (`tool_mention_tools`), with the moment each tool was
  checked, and survives a restart. It is independent of **Ask tools by
  mention (@)**.
- A tool added to Settings is checked in no chat. A tool removed from
  Settings (its trash button) is unchecked in every chat of every account,
  unless another tool still has its name. Tools are told apart by their
  name, without case or the spaces around it, as a mention matches them, so
  renaming a tool makes it a new tool, checked nowhere; the old name's checks
  are dropped the next time Parlo starts.
- Before tools were checked one by one, **Allow tool mentions** was a single
  switch per chat (`tool_mention_chats`). The first time this version reads
  an account's archive, each chat that had the switch on gets every tool in
  Settings checked, from the moment the switch was turned on, and the old
  switch is forgotten, so nothing changes for those chats until you uncheck
  a tool.

A tool answers contacts only with **Answer** on. Two settings per tool apply:

- **Automatic answers per chat per hour** (10 by default, 0 for none): a
  mention past the limit is not sent to the tool, and you see a local bubble
  saying so. The count is kept in memory and starts again when Parlo starts.
- A **prefix**, such as `🤖 Bot:`, put before each automatic answer so people
  know it is the tool.

When a message from someone else arrives live in a chat and mentions one
tool that the chat has checked and that answers, by the same rules as above
(one tool, something to ask):

- The tool gets the message without the mention as its prompt, and the
  message as Ctrl+C copies it (`[time, date] Name: text`) as its text, so it
  knows who asked.
- Its answer goes to the chat as a reply quoting that message, through the
  same send as a reply you type. In your chat it is a sent message like
  any other, with "Sent automatically by @name" under it.
- With no answer (the tool failed, timed out after 5 minutes, or answered
  nothing), or when the reply cannot be sent (offline, read-only chat),
  nothing is sent, and a local bubble says "@name did not answer <who>'s
  mention" with the reason.

Nothing is asked for your own messages (from this computer or the phone),
for the tool's own answers even when they hold `@name`, for history the phone
syncs, for messages that arrived while Parlo was closed or still catching up,
for messages older than the moment the tool was checked, or for edits. A
mention of a tool the chat has not checked is ordinary text: the tool is not
asked and nothing tells the contact. Only text messages count, not
captions.

**Security.** A contact's text is untrusted input. Anyone in a chat that
checks a tool, every member of such a group included, can make that tool
run with a
prompt of their choosing and answer in your name, as often as the hourly
limit allows. They can try to make the tool reveal what it knows or do
what its own tools allow, and a webhook or bot that acts on the prompt
(opens tickets, reads files, calls other services) acts for them. Check
only the tools each chat needs, only in chats you trust, give the tool
nothing it should not do for those people, and keep the limit low. Automatic answers are also exactly the automated use
WhatsApp bans accounts for.

## What is not logged

ZapFast logs no target, message text, transcription, file path or answer,
and no query, prompt or answer of a mention. Its errors name only the tool
and an HTTP status, or the tool and Orca's reason, which names Orca's
commands and handles, never the message.
