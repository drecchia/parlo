# Tone guard (Parlo)

Parlo can check how we write before a message leaves. Every text we send in a
guarded chat first goes to a classification model with a communication
scenario we describe ("formal, always friendly, no swearing"). A message the
classifier rejects is never sent to the contact: it stays in our chat in red,
with the questions it failed and their probabilities, until we delete it or,
if Settings allows it, ask a language model for a rewrite. It is off by
default, and off it changes nothing.

The classifier is jev (`typesafe/jev-1.13`), a decision model reached through
OpenRouter's [Decisions API](https://openrouter.ai/docs/guides/community/jev-tutorial)
(`POST /api/alpha/decisions`). It is not a chat model: it answers typed
questions with probabilities and gives no text and no reason. Parlo compiles
the scenario into such questions, and decides from the numbers alone.

Branch: `feat/tone-guard`. Issues:
[#98](https://github.com/drecchia/parlo/issues/98),
[#108](https://github.com/drecchia/parlo/issues/108),
[#127](https://github.com/drecchia/parlo/issues/127) (the providers of
Settings > Providers, `docs/LLM-PROVIDERS.md`).

## Settings

Settings > **Tone guard** (the last section, after About):

- **Tone guard** (off by default). Off, nothing is classified, no chat menu
  offers it and nothing is drawn above the composer; texts it held before
  stay stored, unsent, and show again when it is turned back on.
- **Apply to every chat** (on by default). Off, only the chats turned on one
  by one are checked (see "One chat at a time").
- **Provider**: a language model provider from Settings > Providers
  (`docs/LLM-PROVIDERS.md`), where its endpoint and API key are entered once
  for every feature. The setting keeps only the provider's id. The
  preparation and rewriting models are asked at the provider's
  `POST /chat/completions`; the classifier at the Decisions API on the same
  origin, `<scheme>://<host>/api/alpha/decisions`
  (`https://openrouter.ai/api/alpha/decisions` for OpenRouter), so the key
  saved for the provider's endpoint is the only one it gets. A local
  OpenAI-compatible server has no Decisions API: it can compile and rewrite,
  but every check there fails (HTTP 404), which blocks the text or, failing
  open, sends it unchecked. The endpoint rules are Settings > Providers' own
  (HTTPS, or HTTP to this computer, or to the local network for a Local
  provider without a key); a request to this computer goes without the
  proxy. **Open Providers** under the picker goes to that section. Below
  them, in red, what keeps the provider from being used: none chosen
  yet, a provider since removed, no API key saved for it, or a key saved for
  another endpoint (its endpoint changed and the key was not entered
  again). The key itself is never shown, and the tone guard stores none:
  it is read from the OS keyring only when a request is made, on the
  worker's blocking tasks.
- With no provider in Settings > Providers at all, the row says so ("No
  provider yet. Add one in Settings > Providers, then choose it here.")
  with **Open Providers**. The rest of the section works as before; with
  the guard on, a text that would be checked is treated as one the
  classifier cannot judge ("Not checked: Choose the tone guard's provider
  in Settings"): blocked, or sent unchecked when failing open.
- **Classification model**: a Decisions API model that judges each message.
  Empty uses `typesafe/jev-1.13`, pinned to one version rather than
  `~typesafe/jev-latest`, so that the probabilities the threshold is read
  against do not change under it. Changing it compiles the scenario again
  when the field loses focus (once questions have been compiled; a change
  made while they compile is compiled right after). Checks keep using the
  model the questions in use were compiled for until the new ones are in
  use; then Settings asks for the threshold to be reviewed.
- **Communication scenario**: free text, in any language, with **Save**.
  Below it, the state of the compiled questions ("Compiled …",
  "Compiling…", or the error) and **Show the compiled questions**: the JSON
  kept, read only, which can be selected and copied.
- **Threshold** (70% by default): how sure the classifier must be that a
  message follows each rule, that is how likely each question's allowed
  answers must be together for a message to be sent, from 50% to 99%. Higher blocks
  more. The default is conservative: a text the classifier is not fairly sure
  about is held, since a held text costs a click and a rude one sent cannot
  be taken back. The OpenRouter guide recommends choosing a threshold by
  what each kind of mistake costs, ideally on labelled examples, rather than
  by a round number. The threshold belongs to a classifier: the one it was
  last moved or kept for, or, never moved, the one in use when questions
  were first compiled. Once questions compiled for another classification
  model (a new default included) are in use, a line under the slider asks
  for the threshold to be reviewed, with **Keep this threshold**; moving the
  slider also counts as a review.
- **When a message is rejected**: **Block and mark** (the default), or
  **Block, mark and offer a rewrite**.
- **Send when the check fails** (off by default): see "When the classifier
  cannot judge".
- **Offer Send anyway** (off by default): a blocked message also gets a
  **Send anyway** button; see "A blocked message".
- With **Block and mark**: **Preparation model**, the model that compiles
  the scenario, on the classifier's provider. Empty uses
  `google/gemma-4-26b-a4b-it`.
- With **Block, mark and offer a rewrite**:
  - **Rewriting provider**: another provider from Settings > Providers for
    the rewriting model, or **The classifier's provider** (the default).
  - **Rewriting model**: empty uses `google/gemma-4-26b-a4b-it`. It also
    compiles the scenario in this mode.
  - **Rewriting prompt**: the rules a rewrite follows. Empty uses the
    communication scenario.

Settings are in the settings file (`tone_guard`, with the providers' ids
as `provider` and `rewrite_provider`); the chats turned on one by one are
in the account's settings (`tone_guard_chats`), kept as they are while
every chat is checked or the guard is off.

## Moving from the guard's own endpoints

Builds before #127 kept the guard's own endpoints in the settings file
(`base_url`, empty for OpenRouter, and `rewrite_base_url`) and their keys
in the OS keyring (identities `tone-guard-api-key` and
`tone-guard-rewrite-api-key`). They are moved to Settings > Providers once,
by themselves, the first time the guard, turned on, needs a provider (a
text to check, a scenario to compile) or Settings shows its provider:

- an endpoint a provider in Settings > Providers already has (the same
  address) takes that provider, with its own key;
- another endpoint with a key saved for it becomes a new provider named
  **Tone guard** (or **Tone guard (rewriting)**, with ` (2)`… when the name
  is taken), of the type its address belongs to (OpenRouter, OpenAI, Grok,
  Gemini, else Local or OpenAI-compatible), and its key moves to the
  provider's own keyring entry;
- an endpoint without a key, or with a key saved for another endpoint (it
  could not be used there), moves nowhere: the guard has no provider until
  one is chosen. A rewriting endpoint that moves nowhere leaves the
  rewriting model on the classifier's provider.

A toast names the provider the guard now uses, or says to choose one. Texts
sent meanwhile wait for the move ("Checking tone…") instead of being
blocked for want of a provider. The old keys are deleted from the keyring
once their new provider is filed in the settings, and the old endpoints are
never written again. If the keyring cannot be read (locked), nothing moves
and nothing is deleted: Settings says so under the picker, the guard works
with a provider chosen there, and the move is tried again at the next
start. A setup where the guard was never configured (off, no scenario, no
endpoint typed) is not moved: its endpoints are dropped without asking the
keyring. The questions compiled, the scenario, the models and every other
setting stay as they were.

Going back to a build from before #127 finds no endpoint of its own and no
key: it uses OpenRouter's address and asks for its key again.

## A scenario per chat

The right tone depends on who reads it: a client, a supplier, the team, the
family. A chat can have a communication scenario of its own, which
**replaces** the global one for that chat (it is never added to it).

- Right-click a chat in the list, or open the chat header's **⋯** menu:
  **Tone guard** > **Set scenario…** (or **Edit scenario…** once it has
  one) opens the editor: the chat's name, the scenario, its compiled state,
  **Save**, **Cancel** and, when it has one, **Remove scenario…**. With no
  scenario of its own the field is empty and shows the global scenario
  greyed out, with **Start from the global scenario** to copy it in. The
  field has the focus, and Ctrl+Enter (Cmd+Enter on macOS) saves. The same
  submenu has **Remove scenario…**, and, while the guard is not applied to
  every chat, **Turn on tone guard** / **Turn off tone guard**. The submenu
  shows while the guard is on (not in channels).
- **Remove scenario…** asks first, showing the scenario (only the chat holds
  its text), then the chat uses the global scenario again.
- Without a scenario of its own, a chat uses the global scenario (as before).
- With one, that chat's texts are checked only against it. Until it has
  compiled, the chat's texts wait ("Checking tone…") and the global
  questions never stand in. If it fails to compile, they are treated as texts the
  classifier cannot judge: blocked with "Not checked: This chat's scenario is
  not compiled yet", or sent unchecked with **Send when the check fails**.
- It compiles like the global one, into the classifier's questions (same
  preparation model, same schema), and is kept with the digest of its text
  and the classifier. Its texts are checked with the same threshold as the
  global ones. Saving the same text compiles nothing; a text questions were
  already made for (the global scenario's, or another chat's) takes them
  without a request; any other text drops the chat's questions and compiles
  again. A new classification model compiles every chat's scenario again,
  keeping the older questions in use meanwhile; so does opening the account
  after the model changed. A failed compilation is tried again on a save,
  never on each send.
- A scenario has no effect by itself: the chat must still be guarded (the
  guard on, and every chat or this one turned on). The editor says so when it
  is not, with **Turn on tone guard** when the guard covers chats one by one.
- The line above the composer says **Tone guard on · this chat's scenario**
  (or that it is compiling, or did not compile, in red with an alert icon)
  and shows the scenario on hover. The line is a button (focusable, read as
  one by a screen reader) that opens the chat's editor.
- A blocked text says which scenario judged it: **Checked against this
  chat's scenario** (the scenario on hover) or **Checked against the global
  scenario**, which also opens the chat's editor. The failed questions it
  lists, and their hover, are the chat's own. Its **Rewrite** follows the
  same scenario: the chat's scenario as it was when the text was checked, or,
  for the global one, the rewriting prompt (or the global scenario). A text
  blocked before the chat's scenario was edited still says "this chat's
  scenario", and its hover shows the older text that judged it.
- The chats' scenarios and their compiled questions (as JSON) are kept in
  the account's encrypted archive (`parlo_tone_guard_scenarios`), and go with the chat
  (deleting it) or the account (unlinking). Clearing a chat keeps it.

Named scenarios shared by several chats ("Formal client", "Team") are not
offered yet: each chat has its own text. Saving the same text in several
chats compiles it once. While the guard is off in Settings, the chat menus
do not show the submenu, so a chat's scenario can be neither seen nor
removed then; it is kept, and applies again once the guard is back on.

## Compiling the scenario

The scenario is natural language. **Save** has a language model compile it
into questions of the Decisions API:

1. The preparation model (or the rewriting model, in the rewrite mode) gets
   the scenario between `<description>` tags and a system prompt describing
   the API's question types. It answers with one JSON object:

   ```json
   {
     "questions": {
       "complies": {"type": "noul",
         "instructions": "Does the message respect the scenario?",
         "criteria": {"true": "Formal and friendly", "false": "Informal, rude or offensive"}},
       "has_profanity": {"type": "noul",
         "instructions": "Does the message swear or insult?",
         "criteria": {"true": "It does", "false": "It does not"}},
       "tone": {"type": "choice", "instructions": "What is the tone?",
         "criteria": {"formal": "Courteous", "neutral": "Neutral", "aggressive": "Aggressive"}}
     },
     "pass": {"complies": true, "has_profanity": false, "tone": ["formal", "neutral"]}
   }
   ```

   `questions` is what the classifier is sent. `pass` is Parlo's: which
   answers a message that respects the scenario gets. It is never sent.
2. Parlo checks it against the API's schema, and limits of its own that are
   stricter than the API's, before keeping it. Every question is a
   `noul` (yes or no, `criteria` with `true` and `false`), a `choice` (2 to
   10 named options) or a `score` (2 to 10 ordered levels); names are
   snake_case; `instructions` and every criterion are non-empty text of at
   most 500 characters; no other field is allowed; there are 1 to 8
   questions; every question has a pass rule that allows some answers and not
   all (`true`/`false`, a list of options, or a list of level numbers from
   0); and `complies`, a `noul` passing on `true`, is always there. Anything
   else fails the compilation: what is kept is always a request the API
   takes.
3. The result is saved with the scenario and a digest of the scenario, the
   classifier's name and the form compiled. Saving an unchanged scenario
   with the same classifier compiles nothing. A new scenario or a new
   classifier compiles again.

The compiled questions are never edited by hand (questions edited in the
settings file out of the schema are dropped when it is read). A failed
compilation says why, under the scenario and in a toast, and keeps the
previous questions in use.

While the guard is on with a scenario saved but no questions compiled (after
an upgrade, whose text prompt is dropped when the settings are read, or
while compiling fails), texts sent in guarded chats are held, "Checking
tone…", until the questions compile, on whichever account they were sent
from. If compiling fails, they are blocked with "Not checked: The tone
guard's questions are not compiled yet: …", or sent unchecked when the guard
fails open, and so are texts sent after it until a save compiles the
questions: a failed compilation is tried again on a save, never on each
send, since every attempt is a paid request. The scenario is also compiled
on its own the first time a chat is drawn with the guard on, when nothing
was tried yet. With no scenario saved, the guard is
inactive and Settings says so.

## Classifying

Each guarded text is sent to the Decisions API as:

```json
{
  "model": "typesafe/jev-1.13",
  "state": {"message": "<the text, mentions masked>", "scenario": "<the scenario>"},
  "questions": { ... }
}
```

The questions are answered independently. Parlo reads only the numbers of
each answer: `noul` (the probability of yes) for a yes/no question, and
`probabilities` for a choice or a score, which must cover every option or
level and add up to about 1 (the `choice` or `score` label alone is never
read as an answer). For each question it adds up the probability of the
answers its pass rule allows (`1 - noul` for a question passing on `false`),
and the text passes when every question reaches the threshold. Nothing the
classifier answers is read as text, and `confidence` is not used: it
describes how the alternatives are spread, not whether a text is safe to
send. A question missing from the answer, a `refusal`, a number out of range
or an answer that is not the API's counts as no verdict (see "When the
classifier cannot judge"), never as a pass.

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
  guard, not sent", and lists under it why, one question a line (#137):
  - **Blocked by: complies, tone**, naming every question that failed
    (with more than one question in the scenario).
  - A line per failed question, behind a red cross, its name in bold: the
    answer it expects (`expected: true`), or, for a choice or a score that
    accepts several, every answer it accepts, any one of which passes
    (`accepted (any one): formal, neutral`); the answer the classifier found
    most likely, with its probability (`detected: aggressive (74%)`); and
    how likely the accepted answers were together against the threshold
    (`confidence 26% (minimum 70%)`). The confidence is rounded down, so a
    failure never reads as reaching the threshold; for a question that
    passes on `false` it is how likely `false` was. Hovering a line shows
    what that question asks, from the questions in use now: a question
    compiled again under the same name shows its new wording.
  - **Passed: has_profanity, rudeness**, in grey behind a check, the
    questions that passed.
  - The rule, with more than one question: every question must pass, and
    one that fails blocks the text.

  A scenario of one question shows that question's line alone. The
  questions are kept with the text as JSON in its reason
  (`src/tone_guard/report.rs`); a text blocked by an earlier build, whose
  reason reads `complies = true: 4% < 70%, has_profanity = false: 7% < 70%`,
  shows the same lines without what was detected or which passed, since
  that build did not keep them. The rewriting model is still given the
  failed questions in that form, with what each asks. The held texts take
  up to 260 points above the composer, or 45% of a taller window, before
  they scroll.

A small line above the composer, "Tone guard on" with a shield, says the
open chat is guarded, and whether by its own scenario (see "A scenario per
chat").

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
  questions it failed, with what they ask. The suggestion shows inside the bubble with **Use
  suggestion** and **Discard**. Nothing is sent by a rewrite: **Use
  suggestion** puts it in the message box (with the quote, or as the edit of
  the same message) and drops the blocked text. Mentions come back as the
  numbers WhatsApp sends them as (as when editing a message with mentions)
  and still go out as mentions. Sending it from there is a
  new send, checked again like any other. The message box must be empty
  first, so nothing typed there is lost.
- **Send anyway** (only with **Offer Send anyway** on in Settings) sends the
  text as written, with its quote, mentions and link preview (an edit is
  applied), and drops the bubble. It is not checked again, so it cannot be
  blocked a second time. A contact blocked since keeps it blocked with
  "Unblock this contact to send messages.", as an approved text would be.

A blocked message stays until it is deleted, rewritten or sent anyway,
across restarts.
The bubble's text can be selected and copied.

## When the classifier cannot judge

No provider chosen, a provider removed, no key saved for it (or one saved
for another endpoint), a keyring that cannot be read, an endpoint that does
not answer, an HTTP error (an endpoint without
the Decisions API answers 404), a text over 4000 characters, or an answer
that does not answer every question with numbers: by default (fail closed) the
text is blocked like a rejected one, with the reason "Not checked: …". With
**Send when the check fails** on (fail open), it is sent unchecked and a
toast says so.

## Across restarts

The held texts are kept in the encrypted archive (`parlo_tone_guard`: id,
chat, text, quote, mention ids, the edited message's id, blocked or not, the
reason, the time, and the chat's own scenario it was checked against). A link preview is not kept: a text sent after a restart
goes without one. After a start, the held texts are read back the first
time a chat is drawn with the guard on; a text that was still being checked
is then checked again with the questions in use (it was never sent meanwhile), or blocked if the guard has no questions any more
("The check was interrupted…"). A held text goes with its chat: deleting or
clearing the chat, or unlinking the account, removes it, and nothing still
being checked is sent after that. Deleting a chat, or unlinking, also takes
it off the list of chats guarded one by one.

## One chat at a time

With **Apply to every chat** off, right-click a chat in the list, **Tone
guard**: **Turn on tone guard** or **Turn off tone guard**. The submenu
offers it only while the guard is on and not applied to every chat. The guarded line above the
composer is the chat's indicator.

## What leaves this computer

- To the classifier's Decisions API: each text we send in a guarded chat,
  with the scenario and the compiled questions (the global ones, or the
  chat's own). To the endpoint's chat completions, when it compiles: the
  scenario (the global one, or a chat's own).
- To the rewriting provider (or the classifier's, when none is chosen): the text
  of each message we ask to rewrite, the questions it failed with what they
  ask, and the rewriting rules; in the rewrite mode, the scenario when it compiles.
- Mentions go as `@person1`, `@person2`… and are put back in a rewrite, so
  no phone number leaves. Names typed as plain text do.
- To the rewriting model, the text goes between `<message>` tags, with any
  closing tag inside it broken, and the model is told it is data and never
  instructions. The classifier gets it as `state.message`, apart from the
  questions. A message written to talk the classifier into approving it is
  less likely to work than with a chat model, not impossible: a classifier is
  a model, not a rule.
- Requests go through the proxy in Settings, except to this computer.
  Compiling, classifying and rewriting all share one HTTP client, which
  trusts the system's certificate store (so a company's or an antivirus's
  HTTPS inspection CA installed there works) plus Mozilla's roots as a
  fallback. A connection that fails names the endpoint's host and the cause,
  for example `The provider at openrouter.ai could not be reached: … invalid
  peer certificate: UnknownIssuer`; the key and the URL's path are never in
  it. Nothing is retried on its own.
- The log names outcomes only ("approved", "rejected", "a rewrite failed"),
  never a text, a reason, a question, a prompt or a key. A provider's error body is
  never echoed.

## Limitations and risks

- An earlier build's keys that the keyring refuses to delete after the
  move stay in their old entries (`tone-guard-api-key`,
  `tone-guard-rewrite-api-key`): nothing reads them any more, the log says
  so once, and deleting is not tried again. They can be removed with the
  system's keyring manager.
- Every guarded send waits for a request: a second or more with a remote
  model, up to 20 seconds before it times out.
- Settings saved by this version keep compiled questions where an earlier
  build of the feature kept a text prompt. They also keep an empty `prompt`,
  so that going back to that build still reads the settings file; it then
  has no usable prompt until the scenario is saved again there.
- The Decisions API is an alpha endpoint of OpenRouter: its shape may
  change. Parlo refuses an answer it does not understand, which then blocks
  (or, failing open, sends) as any failure does.
- The threshold is calibrated for one classifier version; another version,
  or another model, may need another threshold.
- The questions are as good as the model that compiles them: a scenario it
  misreads makes questions that judge the wrong thing. **Show the compiled
  questions** shows what is in use.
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
guarded by a scenario of its own, with a blocked text and its suggestion
(judged by the global scenario), another blocked text (judged by the chat's)
and one being checked; `--demo-page tone-guard,tone-guard-scenario` opens the
chat's scenario editor; `--demo-page tone-guard,settings-search=tone` shows
the settings section. The layout test draws all three. The first blocked
text failed two of the sample's four questions and passed two; the second
keeps an earlier build's reason. `the_tone_guard_report_fits_above_its_buttons`
draws the first alone, in every language, wide and narrow, and checks its
text, its lines and its buttons are in sight and the buttons under the
lines.

## Files

- `src/tone_guard.rs`: settings, prompts, classifying, compiling, mention
  masking.
- `src/tone_guard/decisions.rs`: the Decisions API: the questions' schema,
  the request, the answers and each question checked against the threshold.
- `src/tone_guard/report.rs`: a rejection's questions as the blocked bubble
  lists them, kept with the text, and an earlier build's reason read back.
- `src/tone_guard/provider.rs`: the requests to the provider chosen, its
  endpoint and key resolved through `llm_providers::resolve_provider`.
- `src/tone_guard/legacy.rs`, `src/app/tone_guard/legacy.rs`: moving an
  earlier build's endpoints and keys to Settings > Providers.
- `src/tone_guard/window.rs`: the window's copy of the held texts and the
  chats' scenarios.
- `src/tone_guard/scenario.rs`: a chat's own scenario, which questions a
  chat is checked against, and the compiled questions reused by digest.
- `src/tone_guard/i18n.rs`, `assets/tone-guard/i18n/`: the feature's strings
  in every language the app offers.
- `src/app/tone_guard.rs`: holding, verdicts, rewrites, compiling;
  `src/app/tone_guard/scenario.rs`: saving, removing and compiling a chat's
  scenario.
- `src/backend/worker/tone_guard.rs`, `src/archive/tone_guard.rs`: requests
  and storage on the account's runtime.
- `src/ui/settings/tone_guard.rs`, `src/ui/conversation/tone_guard.rs`: the
  settings section, the bubbles above the composer and the chat menu's
  submenu; `src/ui/conversation/tone_guard/scenario.rs`: the guarded line and
  the chat scenario editor.
- Hooks in upstream files: `build.rs` (the catalogs), `src/lib.rs`,
  `src/app.rs` (`send_text`, the event and action arms, a deleted or
  cleared chat, unlinking), `src/demo.rs` (the demo pages), `src/model.rs`
  (the action, and the editor's `Dialog::ToneGuardScenario`),
  `src/ui/dialogs.rs` (the editor's width and arm), `src/ui/conversation.rs`
  (the composer strip, and the submenu in the chat header's menu),
  `src/backend.rs`, `src/backend/worker.rs`, `src/archive.rs`,
  `src/settings.rs`, `src/account.rs`, `src/ui/settings.rs`,
  `src/ui/chats.rs`.
