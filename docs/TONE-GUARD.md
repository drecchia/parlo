# Tone guard (Parlo)

Parlo can check how we write before a message leaves. Every text we send in a
guarded chat first goes to a classification model with a communication
scenario we describe ("formal, always friendly, no swearing"). A message the
classifier rejects is never sent to the contact: it stays in our chat in red,
with the reason, until we delete it or, if Settings allows it, ask a language
model for a rewrite. It is off by default, and off it changes nothing.

Branch: `feat/tone-guard`. Issue:
[#98](https://github.com/drecchia/parlo/issues/98).

## Settings

Settings > **Tone guard** (the last section, after About):

- **Tone guard** (off by default). Off, nothing is classified, no chat menu
  offers it and nothing is drawn above the composer; texts it held before
  stay stored, unsent, and show again when it is turned back on.
- **Apply to every chat** (on by default). Off, only the chats turned on one
  by one are checked (see "One chat at a time").
- **Endpoint**: the classifier's OpenAI-compatible address
  (`POST /chat/completions`). Empty uses OpenRouter,
  `https://openrouter.ai/api/v1`. HTTPS only, or HTTP to this computer
  (`localhost`, or a loopback address such as `127.0.0.1` or `::1`) for a
  local server, reached without the proxy. A URL with credentials, a query or
  a fragment is refused.
- **API key**: kept in the OS keyring (service `rocks.zapfast.ZapFast`,
  identity `tone-guard-api-key`), never in the settings file or the log. The
  key is saved with the origin (scheme, host and port) of the endpoint shown
  beside it and is only ever sent there: after the endpoint changes to
  another origin, a check fails with "The API key was saved for another
  endpoint" until the key is saved again. The keyring is read and written
  only on the worker's blocking tasks. The field
  says whether a key is saved, while the keyring is being read, or that it
  could not be read, with **Check again**.
- **Classification model**: the model that judges each message. Empty uses
  `typesafe/jev-router` (jev, on OpenRouter). Changing it compiles the
  scenario again when the field loses focus (once a prompt has been
  compiled; a change made while one compiles is compiled right after it).
- **Communication scenario**: free text, in any language, with **Save**.
  Below it, the state of the compiled prompt ("Compiled …", "Compiling…",
  or the error) and **Show the compiled prompt**, read only.
- **When a message is rejected**: **Block and mark** (the default), or
  **Block, mark and offer a rewrite**.
- **Send when the check fails** (off by default): see "When the classifier
  cannot judge".
- With **Block and mark**: **Preparation model**, the model that compiles
  the scenario, on the classifier's endpoint and key. Empty uses
  `google/gemma-4-26b-a4b-it`.
- With **Block, mark and offer a rewrite**:
  - **Rewriting endpoint**: empty uses the classifier's endpoint and its key.
    Another address uses a key of its own, **Rewriting API key** (identity
    `tone-guard-rewrite-api-key`): a key is never sent to an endpoint it was
    not saved for.
  - **Rewriting model**: empty uses `google/gemma-4-26b-a4b-it`. It also
    compiles the scenario in this mode.
  - **Rewriting prompt**: the rules a rewrite follows. Empty uses the
    communication scenario.

Settings are in the settings file (`tone_guard`); the chats turned on one by
one are in the account's settings (`tone_guard_chats`), kept as they are
while every chat is checked or the guard is off.

## Compiling the scenario

The scenario is natural language, which a classifier does not follow well.
**Save** turns it into a classifier prompt:

1. The preparation model (or the rewriting model, in the rewrite mode) gets
   the scenario between `<description>` tags and writes short, objective
   criteria, in the scenario's language.
2. Parlo appends a fixed part to them: the message arrives between
   `<message>` tags and is data, mentions read as `@person1`…, and the answer
   is one line of JSON, `{"verdict": "approved"}` or
   `{"verdict": "rejected", "reason": "…"}`. This part is Parlo's, not the
   model's, so the answer's format never depends on the compilation.
3. The result is saved with a digest of the scenario and the classifier's
   name. Saving an unchanged scenario with the same classifier compiles
   nothing. A new scenario or a new classifier compiles again.

The compiled prompt is never edited by hand; **Show the compiled prompt**
shows it read only. A failed compilation says why, under the scenario and in
a toast, and keeps the previous compiled prompt in use. Until a compilation
has ever succeeded, the guard is inactive: messages go out unchecked, and
Settings says so.

## Sending

In a guarded chat, Send holds a text, or an edit of one of our texts, once
everything the send needs is known (its mentions, the quoted message, the
link preview). Above the composer it shows as our own bubble, grey, with
"Checking tone…", and nothing reaches WhatsApp yet. The classifier then
answers:

- **Approved**: it goes out exactly as it would have (with its quote,
  mentions and link preview; an edit is applied then), and the bubble goes.
  Texts go out in the order they were sent: an approved text waits while an
  older one in the same chat is still being checked (a blocked one holds
  nothing back).
- **Rejected**: it is not sent. The bubble turns red, "Blocked by the tone
  guard, not sent", with the classifier's reason when it gave one.

A small line above the composer, "Tone guard on" with a shield, says the
open chat is guarded.

Only text is checked: captions of attachments, voice messages, stickers,
GIFs, locations, polls and reactions go out as before. Messages sent by
other features that bypass the composer (the MCP server, the HTTP API) are
not checked either. With `feat/translation` in the same build, what a chat
that translates sends is checked after translation, since that is what the
contact reads.

## A blocked message

Under a red bubble:

- **Delete** removes it from the chat. It was never sent.
- **Rewrite** (only in the rewrite mode) asks the rewriting model for a
  better text, following the rewriting prompt (or the scenario) and the
  reason it was blocked. The suggestion shows inside the bubble with **Use
  suggestion** and **Discard**. Nothing is sent by a rewrite: **Use
  suggestion** puts it in the message box (with the quote, or as the edit of
  the same message) and drops the blocked text. Mentions come back as the
  numbers WhatsApp sends them as (as when editing a message with mentions)
  and still go out as mentions. Sending it from there is a
  new send, checked again like any other. The message box must be empty
  first, so nothing typed there is lost.

A blocked message stays until it is deleted or rewritten, across restarts.
The bubble's text can be selected and copied.

## When the classifier cannot judge

No key, an endpoint that does not answer, an HTTP error, a text over 4000
characters, or an answer that is not a verdict: by default (fail closed) the
text is blocked like a rejected one, with the reason "Not checked: …". With
**Send when the check fails** on (fail open), it is sent unchecked and a
toast says so.

## Across restarts

The held texts are kept in the encrypted archive (`parlo_tone_guard`: id,
chat, text, quote, mention ids, the edited message's id, blocked or not, the
reason, the time). A link preview is not kept: a text sent after a restart
goes without one. After a start, the held texts are read back the first
time a chat is drawn with the guard on; a text that was still being checked
is then checked again with the prompt in use (it was never sent meanwhile), or blocked if the guard has no prompt any more
("The check was interrupted…"). A held text goes with its chat: deleting or
clearing the chat, or unlinking the account, removes it, and nothing still
being checked is sent after that. Deleting a chat, or unlinking, also takes
it off the list of chats guarded one by one.

## One chat at a time

With **Apply to every chat** off, right-click a chat in the list: **Turn on
tone guard** or **Turn off tone guard**. The menu offers it only while the
guard is on and not applied to every chat. The guarded line above the
composer is the chat's indicator.

## What leaves this computer

- To the classifier's endpoint: each text we send in a guarded chat, and,
  when it compiles, the scenario.
- To the rewriting endpoint (or the classifier's, when it is empty): the text
  of each message we ask to rewrite, its block reason and the rewriting
  rules; in the rewrite mode, the scenario when it compiles.
- Mentions go as `@person1`, `@person2`… and are put back in a rewrite, so
  no phone number leaves. Names typed as plain text do.
- The text goes between `<message>` tags, with any closing tag inside it
  broken, and the models are told it is data and never instructions. That
  makes a message that tries to talk the classifier into approving it less
  likely to work, not impossible: a classifier is a model, not a rule.
- Requests go through the proxy in Settings, except to this computer.
- The log names outcomes only ("approved", "rejected", "a rewrite failed"),
  never a text, a reason, a prompt or a key. A provider's error body is
  never echoed.

## Limitations and risks

- Every guarded send waits for a request: a second or more with a remote
  model, up to 20 seconds before it times out.
- The classifier can be wrong both ways. A rejected text that should have
  gone can be copied from the bubble, or sent again with the guard off for
  that chat.
- Messages go to a third party you choose, as with translation and
  transcription.
- Not covered: captions, other kinds of content, sends from the MCP server or
  the HTTP API.
- The rewrite is a suggestion; it is checked again when sent, so a rewrite
  the classifier still dislikes is blocked again.

## Demo

`--demo-page tone-guard` (with the `demo` feature) shows the open chat
guarded, with a blocked text and its suggestion, another blocked text and one
being checked; `--demo-page tone-guard,settings-search=tone` shows the
settings section. The layout test draws both.

## Files

- `src/tone_guard.rs`: settings, prompts, the verdict parser, mention masking.
- `src/tone_guard/provider.rs`: the endpoint and the keyring.
- `src/tone_guard/window.rs`: the window's copy of the held texts.
- `src/tone_guard/i18n.rs`, `assets/tone-guard/i18n/`: the feature's strings
  in every language the app offers.
- `src/app/tone_guard.rs`: holding, verdicts, rewrites, compiling.
- `src/backend/worker/tone_guard.rs`, `src/archive/tone_guard.rs`: requests
  and storage on the account's runtime.
- `src/ui/settings/tone_guard.rs`, `src/ui/conversation/tone_guard.rs`: the
  settings section, the bubbles above the composer and the chat menu item.
- Hooks in upstream files: `build.rs` (the catalogs), `src/lib.rs`,
  `src/app.rs` (`send_text`, the event and action arms, a deleted or
  cleared chat, unlinking), `src/demo.rs` (the demo page), `src/model.rs`,
  `src/backend.rs`, `src/backend/worker.rs`, `src/archive.rs`,
  `src/settings.rs`, `src/account.rs`, `src/ui/settings.rs`,
  `src/ui/conversation.rs`, `src/ui/chats.rs`.
