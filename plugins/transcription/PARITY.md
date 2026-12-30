# Parity with `feat/remote-transcription`

Every behaviour a user can see in the branch (`5af0e840`), and what carries it here:

- **manifest**: an entry of `parlo-plugin.toml`
- **call**: a host call, made by the core
- **host**: a rule the host keeps for every plugin (S4 to S8 of the plan)
- **core**: `core/`, with a story in `core/tests/stories.rs` where it says *tested*
- **nothing yet**: neither the contract nor this package has it

"Changed" marks what a user would notice as different.

## Asking for a transcript

| Behaviour today | Carried by |
|---|---|
| "Transcribe", with the captions icon, in the menu of every audio message, own ones and sound files included | manifest `message-menu`; core publishes the `*` menu |
| The item is there only while a provider is chosen, also one removed since | manifest and the item's `when = { setting = "provider" }` |
| The recording is downloaded first when it is not on disk | call `media.ensure-local` |
| The audio goes only to the chosen provider, with the model, `whisper-1` when that is empty | call `llm.transcribe`; core trims the model and fills the default, tested |
| A message transcribed already is not sent again: its transcript shows | core, tested |
| A second click while one is under way does nothing | core, tested |
| A click on one that waits its turn starts it at once | core, tested |
| Changed: a request may download audio over the automatic size limit, as a click on Download does; today it refuses | call `media.ensure-local` with `manual: true` |

## The band

| Behaviour today | Carried by |
|---|---|
| Under the player, inside the bubble, tinted with the link colour, in smaller type, titled "Transcription" | manifest `message-band`; host draws; the title is an accent span |
| "Transcribing…" with a spinner while under way | core (`Progress`, session tree), tested |
| The transcript as selectable text with WhatsApp's markup and emoji | core (`Text.markup`); host draws |
| Copying across messages includes the transcript under its sender line | host (copy rows) |
| Transcripts are there at the first paint after opening Parlo | host (stored tree), tested |
| A failure in the danger colour with "Try again" | core (session tree), tested |
| A failure is forgotten when Parlo closes | host (session tree) |
| A failure never replaces a transcript already there | core reads the record again before showing a failure, tested |
| A transcript that cannot be filed is still shown until Parlo closes | core, tested |
| Changed: "Try again" is also in the message's menu, and the band names the plugin on hover | host |
| Changed: a band over the host's limit (32 KiB) shows the beginning and says so; the whole text stays in the record. Today there is no limit | core, tested. Showing the rest: **nothing yet** |

## Failures

| Text today | Carried by |
|---|---|
| "Choose a provider for transcription in Settings." | core, no value for `provider`, tested |
| "This provider was removed. Choose another in Settings." | core, `provider-unknown`, tested. Changed: said after the audio was downloaded, not before |
| "No API key is saved for this provider. ..." | core, `no-key`, tested |
| "The provider's endpoint changed after its API key was saved. ..." | core, `key-other-origin`, tested |
| "Could not read the OS keyring. Unlock it and try again." | core, `keyring-unavailable`, tested |
| "The saved API key can't be read. Edit the provider and enter it again." | **nothing yet** as a code: `keyring-unavailable` would give the wrong advice. Under any other code the core shows the host's message, and `i18n/` translates this one |
| Endpoint problems ("Use https://. ...") | the host's message, translated by `i18n/` |
| "Could not download the voice message", for any reason | core, any error of `media.ensure-local`, tested. Changed: now translated |
| "Transcription failed with HTTP 500", "Transcription request failed: ..." | the host's message, in English as today, tested. The host must not put the address or the answer's body in it |
| "The transcription response was not understood", "The transcription came back empty" | core. Changed: now translated |
| "Transcription failed with HTTP 429" | as today when the provider names no time, tested. Changed: with `retry-after-ms`, "The provider asks to wait 21 s before trying again." Nothing retries by itself |
| No text today | "The transcription was interrupted.", for audio that was under way in three instances that ended; tested |

## Automatic transcription

| Behaviour today | Carried by |
|---|---|
| Off by default; greyed out until a provider is chosen | manifest `auto`, `default = false`, `enabled-when = "provider"`; host draws |
| Only audio from someone else, in any chat Settings covers | manifest event `when`; host evaluates it |
| Only new and live messages: no history, no older chats opened later | host does not deliver history; core checks `is-new` and `live`, tested |
| Turning it on reaches no backlog | host delivers only what arrives afterwards |
| Two at a time per account, in arrival order; at most 64 wait and the oldest is let go | core, tested |
| One that waits shows nothing until it starts | core, tested |
| Turned off, for all or for a chat: what waits is dropped, what is under way ends | core asks `store.setting` when its turn comes, tested. Changed: off and on again before that turn no longer drops it |
| No provider, or one removed: nothing is sent and nothing is said in the chat | core, tested. Changed: with a removed provider the audio is downloaded and "Transcribing…" shows for a moment |
| Closing Parlo drops what was waiting or under way | core drops the records at the next start, tested |
| No counterpart today | after a trap or an update the work goes on by itself, at most twice; the audio may be sent, and paid for, again; tested |

## A chat's own switch

| Behaviour today | Carried by |
|---|---|
| The switch in the chat's info panel, for every chat but channels | manifest `auto`, `overrides = "chat"`, `chat-kinds`; host draws |
| On and locked while Settings covers every chat; greyed out without a provider; a link to Settings in both | host |
| An item in the chat list's menu, absent while the switch cannot be turned | manifest `chat-menu`; core publishes a `Setting` item; host hides it |
| Changed: the item is one wording with a check, not "Auto-transcribe voice messages" and "Stop auto-transcribing voice messages", and is in the header menu too | host |
| Changed (accepted in P2): one wording for people and groups | manifest |
| The line under the switch speaks of this chat and repeats that it may cost | **nothing yet**: a setting has one `description`, written for Settings, and it ends with "turn it on for single chats in their info" |
| Kept per account; survives clearing the chat; forgotten when it is deleted; follows a merged number | host |

## Settings

| Behaviour today | Carried by |
|---|---|
| A section "Transcription" with Provider, Model and the switch, found by Settings' search | manifest `name` and `[[settings]]`; host draws |
| Providers picked by name; "Removed provider"; key problems under the picker | host (`provider` control) |
| No providers yet: says so and offers Settings > Providers | host |
| The endpoint and the key are never shown | host |
| Changed: Model shows also while there is no provider at all | host has no condition for it |
| `whisper-1` as a hint in the empty Model field | **nothing yet**: no placeholder in `[[settings]]`. The description says it |

## Data

| Behaviour today | Carried by |
|---|---|
| Transcripts are in the encrypted archive with provider and model | call `store.batch`, record `transcript` of the message. The provider is its id, not its kind; no hash of the audio and no date, which nothing showed |
| Clearing or deleting a chat, or unlinking, removes them | host; core stops quietly on `gone`, tested |
| Changed: deleting one message removes its transcript, and a merged number keeps them | host |
| Changed: chats the phone locked are left out unless the user includes them | host; adoption keeps them in |

## Moving from the branch (D3)

| Behaviour today | Carried by |
|---|---|
| Existing transcripts, chat switches, provider, model and the main switch stay | the host moves the settings and switches before the plugin is on. `core/src/plugin/adopt.rs` files the transcripts as `transcript` records `{ text, provider, model }` at `ready`, until none is left, and then draws the bands again |
| The old API key is deleted, with "Try again" when the keyring refuses | the host leaves it in the keyring, and deletes it only in a release that no longer has the branch |
| The notice after #125 | dropped, accepted in P2 |
| `feat/external-tools` reads the transcripts | the branch reads the plugin's records (its fixup of phase 3); `parlo.transcript` in phase 5. After an update, `core/src/plugin/redraw.rs` shares the transcripts an earlier version filed, tested |

## Languages

| Behaviour today | Carried by |
|---|---|
| 19 languages besides English | `i18n/pt-BR.json`. The other 18: **nothing yet** |

## What the host has to offer for this

- The `captions` icon: `Icon` loses it with the branch, and a menu names icons of Parlo's own.
- `store.list` across owners with a cursor in the answer, and `after` absent on the last page.
- `ui.set` with no tree and `keep: session` takes away the session tree and leaves the stored one.
- `too-large` from `ui.set` for a tree over the limit.
- An account that goes away ends its open calls with `gone` or `out-of-scope`.
- `ready` before any other delivery, also after a trap. A first delivery that is not `ready` means that Parlo was closed or the instance was idle.

## Checklist for the parity trial

What no test of the real host shows yet. The host's tests of the pilot (`src/backend/worker/plugins/tests/pilot.rs`) already show, against a made-up provider: a request, with and without a key; the automatic one where a chat is switched on; a failed download and an HTTP error with "Try again"; the page's settings; the chat menu's switch; a merged, cleared and deleted chat; and a transcript that stays after a restart. Lines marked with a story are in `tests/`, for `parlo plugin test`.

Asking and the band:

- [ ] "Transcribe" on an own voice message and on a sound file, with its icon
- [ ] The item stays after the chosen provider is removed, and a click says why
- [ ] A real provider, and a recording that WhatsApp must send again
- [ ] A transcribed message asked for again sends nothing (story `asked`)
- [ ] A second click while under way sends nothing; one on a waiting message starts it
- [ ] The spinner; the tint inside the bubble, in light and dark
- [ ] Selecting the text; copying across messages; emoji and markup
- [ ] A failure is gone after a restart, and never covers a transcript
- [ ] A transcript of over 32 KiB shows its beginning

Failures, each with its text in Portuguese:

- [ ] No key, a key saved for another endpoint, a locked keyring, a key that cannot be read
- [ ] A plain `http://` endpoint, an empty answer, an answer that is not JSON, no network
- [ ] HTTP 429 with and without a time (story `failures`, with one)

Automatic:

- [ ] Off by default, and greyed out without a provider
- [ ] Own audio, other chats and older messages are not sent (story `automatic`)
- [ ] History sync and an older chat opened later send nothing
- [ ] A burst: two at a time, in order; over 64 waiting lets the oldest go
- [ ] Turned off with some waiting: those are dropped, the two under way end
- [ ] Nothing without a provider (story `no-provider`)
- [ ] Closing Parlo with some waiting: none is sent at the next start
- [ ] A trap and an update in the middle: it ends with one transcript

Chats, settings and data:

- [ ] No switch in a channel; on and locked while Settings covers every chat, with the link to Settings
- [ ] No chat menu item without a provider (story `no-provider`) or while every chat is on
- [ ] The switches of two accounts stay apart
- [ ] The section is found by Settings' search; "Removed provider"; key problems under the picker
- [ ] Deleting a message, clearing a chat and unlinking remove the transcripts; a merged number keeps them
- [ ] A locked chat sends and shows nothing, unless included

Missing, so the trial cannot pass them yet:

- [x] `feat/external-tools` reads the transcripts (narrow tests; no real forward tried)
- [ ] The other 18 languages
- [ ] The hint `whisper-1` in the empty Model field
