# Tone guard: what the branch does, and what carries it in a plugin

Read at `origin/feat/tone-guard` = `7a395b8d2f8398ee5024a614d810c355b83c3449` (2026-12-28), against D3 step 2, D4, P1 and P2 of the plan. The names of D4 are those of `docs/specs/phase-4.md`, now in `wit/plugin.wit` and `parlo-plugin-types`.

## What was ported, and from where

`git diff 7a395b8d2f83 origin/feat/tone-guard -- <path>` in Parlo shows what to port again.

| File of the branch | Here | How |
|---|---|---|
| `src/tone_guard/decisions.rs` | `core/src/decisions.rs` | as it is |
| `src/tone_guard.rs` | `core/src/lib.rs` | settings, digest, masking, prompts, limits. `classify`, `rewrite` and `compile` are each cut in two around the request, since a host call is async. `Held`, `Command`, `Event`, `Action`, `new_id` are the host's or the shell's |
| `src/tone_guard/scenario.rs` | `core/src/scenario.rs` | as it is, without `Scope` and `ChatCompiling` |
| `src/app/tone_guard.rs`, `src/app/tone_guard/scenario.rs` | `core/src/scenario.rs` (`readiness`, `to_compile`, `save`, `save_global`), `core/src/findings.rs` (`unjudged`, from `tone_guard_unjudged`) | the rules. What acts on them is `core/src/plugin.rs` and `core/src/plugin/`; the held texts are the host's tickets |
| `src/tone_guard/report.rs` | `core/src/report.rs` | lines are labels, translated when drawn |
| `src/tone_guard/provider.rs` | `core/src/lib.rs` (`DECISIONS_PATH`, `Purpose`) | the client, the proxy, the certificates and the key are the host's |
| `src/tone_guard/i18n.rs` | `core/src/i18n.rs` | errors become labels |
| `assets/tone-guard/i18n/pt-BR.po`, and the errors of `assets/llm-providers/i18n/pt-BR.po` | `i18n/pt-BR.json` | without the three strings of the move below |
| `src/tone_guard/legacy.rs`, `src/app/tone_guard/legacy.rs` | not ported | the move from the endpoints of before #127; see "Not carried" |
| `src/tone_guard/window.rs`, `src/archive/tone_guard.rs`, `src/backend/worker/tone_guard.rs`, `src/ui/**/tone_guard*` | not ported | the host's ticket and card, the records below, and the trees of `core/src/view.rs` |

## Every behaviour a user sees

"Contract" is Part I of the plan, "D4" a draft name, "Host" a rule of the host, "Core" this crate. A number points to the list below.

### Settings

| Behaviour | Carried by |
|---|---|
| Section in Settings, off by default; off, nothing is checked or shown. **Changed** in 0.0.3: that switch is the plugin's own, and `enabled` is gone | Contract: declared settings, `when.setting`. `enabled-when`: 1 |
| Apply to every chat (on); off, chat by chat | Contract: chat setting with `overrides = "chat"` |
| Provider, with what is wrong with it and the way to Providers | Contract: type `provider` |
| Rewriting provider, where empty means "The classifier's provider" and is not a problem | D4: `placeholder`: 2 |
| Classification, preparation and rewriting models, empty for a default shown greyed | Contract: `string`, `default`. Core: the defaults |
| A new classification model compiles again when the field loses focus | D4: `settings.changed` (3). Core: `to_compile` |
| Scenario in several lines, with Save | D4: `settings-band`, `Input`, `store.set-setting` |
| "Compiling…", "Compiled {when}", "Compilation failed: …", and what happens meanwhile | D4: `settings-band`, a moment in a label: 4 |
| Show the compiled questions, read only, to select and copy | D4: `Collapsible`. Core: `Set::pretty`. In the normal font: 5 |
| Threshold 50% to 99%, 70% by default, in steps of 1 | D4: `integer`. Core: `threshold`, clamped. Drawn as a slider with "%" |
| "The classification model changed: review it", Keep this threshold; moving the slider is a review too | D4: `settings-band`, `settings.changed`. Core: `threshold_stale`, `threshold_for` |
| Block and mark, or also offer a rewrite; the fields that go with each | D4: `enum`. `enabled-when = { setting, is }`: 6 |
| Send when the check fails (off) | D4: `on-error` named by a setting. Core: `findings::unjudged` |
| Offer Send anyway (off) | Contract: `bool`. D4: `answer`. Core: `findings` |
| Found by the search of Settings | Host: labels, descriptions, choices and the band |
| What leaves this computer | Contract: consent, and the text of the setting |

### A chat

| Behaviour | Carried by |
|---|---|
| Menu Tone guard > turn on or off, Set or Edit scenario…, Remove scenario…; not in channels, not while off | Contract: `chat-menu`, a tree per chat, `Setting` item, `when`. D4: submenus |
| Editor: name, text, state, Save, Cancel, Remove, Turn on tone guard, Start from the global scenario | D4: `dialog`, `ui.open`, `ui.close`, `Input`, `chats.get`; Contract: `Setting` |
| The field has the focus, shows the global scenario greyed, takes Ctrl+Enter and at most 4,000 characters; Save only when something changed | D4: `Input`, `if-changed`: 7 |
| Remove asks first, and shows the text | D4: `dialog` |
| Its scenario replaces the global one, never adds to it, and the global questions never stand in | Core: `judge` |
| Saving a text some chat already has compiles nothing | Core: `cached`, `save`. Contract: `store.list` across owners |
| Clearing the chat keeps its scenario; deleting it takes it | Contract: a chat setting does both. Its compiled questions are a record of the chat and go at a clear; they are made again when next needed, which is one request: 8 |
| Line above the message box: Tone guard, and under the name the global scenario, this chat's, compiling, did not compile (red, with an icon); opens the editor | D4: `composer-band`. `icon`: 5 |
| The scenario, or the error, on hover | D4: `tip`: 5 |

### Sending

| Behaviour | Carried by |
|---|---|
| A text or an edit waits, "Checking tone…", and nothing leaves | Host: ticket, card after 300 ms. D4: `guard` on `text`, `edit` |
| Checked last, after a translation | Host: guards after transforms |
| Approved: goes as it would have, with quote, mentions, preview, edit | Host |
| Texts leave in the order they were sent; a blocked one holds nothing back | Host: only a ticket being checked holds the line |
| Waits for questions being compiled; a send never starts again a compilation that failed | Core: `readiness`. Hook `timeout`: at least 90 s (60 to compile, 20 to classify), so the default does |
| The classifier's request, 20 s, on the provider's origin and not under its base URL | D4: `llm.request`. 9. Core: the body |
| Approved only when each question's allowed answers reach the threshold; labels, `confidence` and prose are never read | Core: `checks` |
| Mentions leave as `@person1` | Core: `mask_mentions`. 10 |
| Rejected: red, not sent, and why | Host: parked ticket. D4: `findings`, `stop`. Core: `findings::outcome` |
| One line a failed question: expected or accepted, detected, confidence and minimum; the passed ones; the rule | D4: `ticket-band`; Contract: `Text` spans. Core: `report::lines` |
| What a question asks, on hover | D4: `tip`: 5. Core: `Set::instructions` |
| Checked against this chat's scenario, or the global one; opens the editor | D4: `ticket-band`; Contract: `Button` |
| Not judged: blocked with "Not checked: …", or sent with a notice that says why | Core: `findings::unjudged`. D4: finding `unchecked`, or an error with `detail.reason` for the host's line: 11 |
| Blocked in another chat: a notice | Host: a toast: 12 |
| Deleting, clearing or unlinking takes held texts; nothing goes out after | Host: tickets, S8 |
| A restart sends nothing and loses nothing; a check cut short starts again | Host: tickets. Different: it waits for Send, which checks it |
| A blocked contact stays blocked | Host: D4, sends, 6 |
| Captions, voice, stickers, GIFs, locations, polls, reactions are not checked | D4: the hook's `kinds` |
| MCP and HTTP API sends are not checked | D4: `origins`; until phase 6, P2 |

### A blocked text

| Behaviour | Carried by |
|---|---|
| Delete; the text can be selected and copied; "Edit of an earlier message" | Host: the card |
| Rewrite, "Rewriting…", the suggestion, Discard, "Could not rewrite: …" | D4: `ticket-band`, `llm.chat`; Contract: `Progress`, `Button`. Core: `rewrite_request`, `rewritten`. The ticket's text: `outbox.status`: 13 |
| The rewrite follows the scenario that judged the text, or the rewriting prompt, and is told what the failed questions ask | Core: `rewrite_rules`, `explain` |
| Use suggestion: into the message box with its quote or edit, never sent, checked again when sent | D4: `outbox.restore`. 14 |
| "Empty the message box first to use the suggestion" | D4: `ui.toast`, with 14 |
| Send anyway, only if offered, as written, never checked again | D4: `answer`, a click more (P2). Core: `Plugin::guard` answers no finding when `accepted` is not empty: 15 |

### Coming from the branch

| Behaviour | Carried by |
|---|---|
| Held texts are still there, unsent | D3 step 2: parked tickets |
| Why each was blocked | D3 step 2: the ticket's record `held`: 16. Core reads both of its forms (`Report::parse`) |
| Settings, providers, chats turned on, chat scenarios | D3 step 3. 17 |

## What the draft API lacked

All 21 are answered by the phase 4 contract; the numbers are those `docs/specs/phase-4.md` calls G1 to G21.

| | Was missing | Now |
|---|---|---|
| 1 | "on, and this chat" in one `when` | a setting disabled by `enabled-when` reads as off |
| 2 | a provider that may be empty | `placeholder` on a `provider` |
| 3 | `settings.changed` at the end of an edit | it comes once, when the edit ends |
| 4 | a moment in a label | `{ at, style }` in `args` |
| 5 | hover text, icon, fixed width | `tip`, `icon`; no fixed width |
| 6 | `enabled-when` for a value of an `enum` | `{ setting, is }` |
| 7 | the options of `Input` | `lines`, `max`, `placeholder`, `submit`, and `if-changed` on a button |
| 8 | compiled questions that survive a clear | not needed: a chat's text may sit only in what the chat owns (S8), so they compile again after a clear |
| 9 | `llm.request` from the origin, with its status | `paths`; `detail.status`, `host`, `cause`, `model` |
| 10 | the payload of a guard | `Hook` |
| 11 | the reason in "Not checked by" | `detail.reason` of the hook's error |
| 12 | a word when a text parks out of sight | the host's toast |
| 13 | the ticket after the hook ended | `outbox.status`; `TicketRef` as key and as owner |
| 14 | `outbox.restore` in full | keeps quote and edit, takes `mentions`; `busy`, `not-open` |
| 15 | findings already accepted | `accepted` in `Hook` |
| 16 | why a converted text was blocked | the ticket's record `held`, with `reason` and `scenario` |
| 17 | adoption of what is no setting, and of changed types | `legacy.read` items, and the host's conversions |
| 18 | `unchecked` without `answer` | only Edit and Delete |
| 19 | the same for the host's own finding | `answer` on the `[[hooks]]` entry |
| 20 | a label in a label | `Arg::Label` |
| 21 | text that is not translated | `Label::verbatim` |

## Not carried, or different

- The move of endpoints and keys from before #127. Whoever comes from there chooses a provider again. The two old keyring entries are only read when they are all there is, and become a provider.
- A failed compilation is forgotten at a restart today, so the next start tries once more. An instance also ends when idle, so the failure is a record; what retries it is Save, or a change of scenario or classifier. A provider that was only missing is not a failure: choosing one is enough.
- A text that could not be checked no longer says which scenario it was "Checked against".
- The line above the message box and the description say that only texts are checked, and that captions, files and voice messages are not. Checking a caption would be one more request each.
- The languages besides pt-BR lack those sentences and the one of HTTP 429, and read them in English.
- On, with no scenario at all, the guard is inactive and texts go out unchecked; as today (`Readiness::Inactive`). Settings says so and, new, the line above the message box: "Not compiled: the guard is inactive until you save a scenario."
- A text that holds "@person1" as typed no longer comes back from a rewrite with a mention's number in its place. The branch still has this.
- A chat's text is judged with the model its own questions were compiled for. The branch takes the model of the global ones.
- The switch of one chat reads "Tone guard on", with a check, in place of "Turn on" and "Turn off".
- Clearing a chat keeps its scenario, and drops its questions: the next text waits for one more request to compile them, and is not passed as checked before. Until then its line and menu are those of every chat.

## What it keeps

| Record | Owner | Holds |
|---|---|---|
| `in-use` | app | `compiled`: the global questions in use; `threshold-model` |
| `failed` | app | `source`, `error`: the last global compilation that failed |
| `compiled` | chat | `compiled`: the questions of its own scenario in use; `failed`: `source`, `error` |
| `held` | ticket | `reason`, `scenario`, `error`, `questions` |
| `rewrite` | ticket | the suggestion |

## Adoption

The host's part is in 6.1 and 6.2 of `docs/specs/phase-4.md`. Of what it hands over, `tone-guard.compiled` becomes `in-use`, with both fields as they are; each row of `tone-guard.compiled-chats` becomes that chat's record `compiled`, in its field `compiled`. The digest is the branch's, so nothing compiles again. `core/src/plugin/adopt.rs` does it at `ready`, the global one before anything is checked, and draws the menu and the line of each chat with a scenario of its own. A chat whose questions were never made is compiled then. A converted text needs nothing from here, since the host writes its `held`.

## Proof

- `core/tests/instance.rs` runs every flow against a made-up host, ends the instance at each call of a check and of a save, and sends two texts at once.
- `tests/*.toml` runs the package in the real host: held and released, Send anyway, unchecked both ways, where it is on, a locked chat, a failed compilation, a chat's scenario, a rewrite, an edit, a cleared chat, a trap and a restart. Not covered yet: a deleted chat, and a new classifier.

For a person:

- [ ] a real classifier: a polite text goes, a rude one stays, and the reasons read well
- [ ] a text, an edit and a reply are each held, released and rewritten with their quote or edit
- [ ] the editor: focus, Ctrl+Enter, Escape, the greyed global scenario
- [ ] the line, the menu and the card in Portuguese, in both themes, narrow and wide
- [ ] a screen reader says why a text was not sent
- [ ] two accounts, and a locked chat
- [ ] a profile that used the branch, with a held text and a chat's scenario
