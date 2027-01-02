# Translation: parity with the branch

Read from `origin/feat/translation` at `a24992aa14e93393a714c82400ba3dd1b86991e0` (2026-12-28), and from the plan `PARLO_PLUGIN_ECOSYSTEM.md` (blob `cc0225830a9d`): S6 to S8, D3, D4, P1, P2. Built against `docs/specs/phase-4.md` and `wit/plugin.wit`.

To see what to port again later:
`git diff a24992aa14e93393a714c82400ba3dd1b86991e0 origin/feat/translation -- <path>`.

## Where each file of the branch goes

| File of the branch | Blob | Here |
|---|---|---|
| `src/translation.rs` | `a4c09a4fd131` | `core/src/lib.rs`, same names, but `demo_settings`, `legacy_match`, `Command`, `Event` |
| `src/translation/window.rs` | `80a107eb7347` | `core/src/window.rs`: bands waiting for an answer, text held. Stored bands and their limits are the host's |
| `src/translation/provider.rs` | `ad459b3392cc` | `core/src/provider.rs`: limits, the connection test, codes to errors. HTTP, keys, certificates and `parse_reply` are the host's `llm` |
| `src/translation/i18n.rs` | `6e65a82076f9` | `core/src/i18n.rs`: `error_text` as labels. Catalogs are the host's |
| `src/app/translation.rs` | `5f90581ed3cb` | `core/src/outgoing.rs`: what is decided; `core/src/plugin/sends.rs`: the hook and the buttons of the card. The composer is the host's |
| `src/backend/worker/translation.rs` | `99d688448d54` | `core/src/lib.rs`: `known` (from `translate`), `seed`; `core/src/plugin/requests.rs`: `request`, `finished`, `follow`; `core/src/plugin/bands.rs`: the rest |
| `src/archive/translations.rs` | `b7428ef65964` | `Stored`, as a record of the message; the trigger is the host's (S8) |
| `src/ui/conversation/translation.rs` | `579b48579371` | `core/src/ui.rs`: `band`, `composer_strip`, both menus, `poll_note` |
| `src/ui/settings/translation.rs` | `68d991e168cc` | the manifest, and `ui::usage` in `settings-band` |
| `assets/translation/i18n/pt-BR.po` | `e142e806a6ed` | `i18n/pt-BR.json`, every string |
| `assets/llm-providers/i18n/pt-BR.po` | `c6696660d931` | `i18n/pt-BR.json`, the four provider errors a translation can end with |
| `src/ui/polls.rs`, `src/ui/chats.rs`, `src/ui/conversation.rs`, `src/app.rs`, `src/archive.rs`, `src/model.rs`, `src/settings.rs`, `src/account.rs` | | insertion points; nothing to port |
| `docs/TRANSLATION.md` | `787477881aed` | the behaviours below |

## What the drafts lacked

The numbers are those of "Every gap" in `docs/specs/phase-4.md`, which closes all of them but these, where something changes for the user:

- **9** Locked chats: translated only with "Include locked chats" on, which the adoption leaves on. Else the text waits in its card.
- **10** Edit needs an open chat and an empty message box. Today the text goes before what is typed. The owner has the question.
- **11** "Hide translation" is offered wherever a band shows, also in a chat that translates.
- **15** An empty "My language" shows "The interface language", not its name.
- The buttons of a held text keep their places, so a second click never reaches another one: "Send original", "Send translation", "Try again". What has nothing to do yet is greyed out, and "Send" on an unchanged answer is "Send original".
- A chat that is on and cannot translate, without the contact's language or a provider, says so above the message box. In its info, the switch waits for the contact's language.
- **16** Done by the host and `legacy.read`: see "Adoption".
- New: the host draws only Parlo's own icons, and has none for languages, so `assets/languages.svg` does not show in the bands and menus.

## Behaviours

"Tested": **b** by the branch and ported, **c** first tested here, **-** by neither: it belongs to the host, or waits for a draft. **b-** is tested by the branch only.

### Settings

| Behaviour | Carried by | Tested |
|---|---|---|
| Off by default; off, no menu offers it and nothing is sent | this crate (`auto_translation`), a declared `bool`, `when.setting` | b, c |
| Provider picked from Settings > Providers; none, removed or without key says so, with a way there | setting type `provider` and its rules (S8) | - |
| Only the chosen provider is asked, never another in its place | host, `llm:use` | b- |
| Classification and translation model, empty uses the default, spaces trimmed | declared `string` settings; this crate (`Settings::config`) | b |
| My language, empty follows the interface | declared `string`; `host.info`; this crate (`mine`, `language_of`). **Changed**: the placeholder (15) | b, c |
| Show translations before sending, on by default | declared `bool` | b |
| Test connection asks both models and says which failed | `settings-band`, `llm.chat`, `ui.toast`; this crate (`provider::test`) | b, c |
| Requests and tokens so far, Reset | app record `usage`; `settings-band`; this crate | b, c |
| Counted even when the translation then fails | this crate (`run`) | b |
| Everything in the interface language, else English | host, `i18n/`; this crate checks that each string it uses is translated | c |

### A chat translated automatically

| Behaviour | Carried by | Tested |
|---|---|---|
| Chat menu: contact's language turns it on; My language; Turn off keeps both languages | `chat-menu`, a tree per chat; `store.set-setting`; this crate (`ui::chat_menu`) | c |
| Choices: ours, the last five chosen, common ones, each once; any other typed | this crate (`choices`, `remember`) | b |
| A chat without a contact language does not translate | this crate (`auto_translation`) | c |
| One language for a whole group | chat setting | - |
| Line above the composer: you write in B, they read A, with a way to turn it off | `composer-band`; this crate (`chat_line`) | c |
| Poll dialog says polls go as written | `poll-band`; this crate (`poll_note`) | c |
| Turning on, or changing our language, asks for the bands on screen again; those chosen in a menu stay | `ui.refresh`, `settings.changed`; this crate (`retarget`) | c |

### What arrives

| Behaviour | Carried by | Tested |
|---|---|---|
| Text, captions and messages with buttons get a band, the original stays | `message-band`; this crate (`translatable`, `ui::band`) | b, c |
| Only messages on screen are asked for | `on-demand`, `ui.needed` | c |
| Emoji, numbers, punctuation, mentions, links alone: no request, no band | this crate (`needs_model`) | b |
| Already in our language: no band | this crate (`run`, `ui::band`) | b, c |
| Only the exact answer SAME skips; anything else, or a failure, translates | this crate (`already_in_target`, `run`) | b |
| Laid out with markup, emoji, links, mentions by name | host, `Text { markup }` | - |
| Links in the band do not open | S7 opens them, after a check: accepted, better | - |
| Under an album: no band | S7 attaches it to the first item: accepted | - |
| "Translating to B…" while it waits | `Progress`; this crate | c |
| Failure under the message, with why and Try again, which asks the same way | this crate (`ui::band`, `error_label`) | c |
| An edited message loses its band and is translated again | host binds a tree to its content; this crate (`digest`, `known`) | b, c |
| Kept across restarts, one per language, the newest shown | records of the message, stored tree; this crate (`Stored`) | b-, c |
| Deleted with the message or the chat | host (S8) | b- |
| Our own messages never go to a model by themselves; one sent translated shows what we wrote | manifest (`from-me`); `original` of `message.stored`; this crate (`seed`, `sent`). The event is lost if Parlo closes just then: no band, as today | c |
| Notifications, list previews and quotes show the original | nothing to do | - |

### What we send

| Behaviour | Carried by | Tested |
|---|---|---|
| Text and edits held and translated to A, always by the translation model | hook `transform`; this crate (`translate_outgoing`, `Mode::Draft`) | b, c |
| A caption the same, its files waiting with it | hook on `media`: the ticket holds the files | b |
| A caption waits until its chat is open; its files may be gone by then | not needed: the ticket holds them. Accepted, better | b- |
| Nothing to translate goes as typed | this crate (`needs_model`) | b |
| Only the user's sends; MCP, HTTP API and copies pass | manifest, `origins` | - |
| Preview: Send translation, Send original, Edit | `park`, `ticket-band`, `outbox.resolve`; Edit is the card's | c |
| While it waits: Send original, Edit, Cancel | `ticket-band` during the hook, `outbox.resolve`; Edit and Delete are the card's | c |
| Preview off: goes out once translated, nothing else does | `continue`; this crate (`sends_without_approval`) | b, c |
| Unchanged answer: "Already in A, not sent yet", waits for Send or Edit | `park`; this crate | b, c |
| Failure sends nothing, says why, offers Try again, Send original, Edit. **Changed**: with the preview off, what Try again brings waits for a click too | `park`, `ticket-band`; this crate (`retry`) | b, c |
| A late answer to an earlier try changes nothing | this crate (`Outgoing::settle`) | b |
| One text per chat; a later send is refused and goes back to the composer, emoji too | `stop`, `outbox.status`; this crate (`held`), also for two at once and after a restart | b, c |
| Typed text meanwhile stays | host | b- |
| Keeps its quote, edit and mentions | host, the ticket; `mentions` of the verdict (`mentioned`) | b-, c |
| Chat turned off meanwhile: nothing sent, text back. **Changed**: with the message box in use the text stays in its card, and a notice says to empty the box | this crate (`release`); `outbox.restore` | b, c |
| Lock, block list and quoted message checked before it leaves | host, checked again at sending (17) | b- |
| Text of an account not on screen waits for the user even with the preview off | the hook lets it go: the user pressed Send. Accepted | - |
| Survives a crash; today it is lost. Better | the ticket, record `outgoing`; this crate (`stopped`): "Try again" after a restart | c, at every call |

### One message on demand

| Behaviour | Carried by | Tested |
|---|---|---|
| Translate to any language, in any chat, never sent to anyone | `message-menu`, `messages.read`; this crate | c |
| Always the translation model: no classifier, no known "already in that language" | this crate (`Mode::Asked`, `known`) | b, c |
| "Already in X" is shown when it was asked for | this crate (`ui::band`) | c |
| Asked twice is one request; another language replaces it, and the late answer is dropped | this crate (`State`) | b |
| Hide translation, for the session. **Changed**: also in a chat that translates (11) | a button only in the menu; an empty tree of the session over the stored one | c |

### Requests

| Behaviour | Carried by | Tested |
|---|---|---|
| Over 4,000 characters is refused without a request | this crate (`MAX_CHARS`) | b, c (the exact limit) |
| The text is data between tags that it cannot close | this crate (`wrap`) | b |
| Meaning, tone, emoji, links, numbers, names, line breaks, bold, italic and strike are to be kept | the prompt only (`translate_prompt`): nothing checks the answer | c (the prompt) |
| Preamble, fence, tags and quotes the model adds are removed; those of the original stay | this crate (`clean`) | b, c |
| An empty answer is a failure, never the original | this crate (`run`) | b |
| 32 tokens and 10 s for one word; four tokens a character, 256 to 8,192, and 45 s for a translation; temperature 0 | this crate (`Limit`); `llm.chat` | b, c |
| No reasoning for one word on OpenRouter | this crate asks; the host knows who accepts it | b- |
| Three at once per account; the same text, language and model once | this crate (`Jobs`) | b |
| 50 automatic ones wait, the oldest dropped and asked again when shown | this crate (`Jobs`); a session `none` | b, c |
| HTTP 429: 30 s without requests; automatic ones wait, others fail | this crate (`Jobs`); `host.sleep` | b, c |
| Nothing else is tried again by itself | this crate | b |
| 512 answers kept in memory per account, by text, language and model | this crate (`Cache`) | b |
| Our key, proxy, certificates; the key only to its origin; never logged | host, `llm` | b- |
| One line in the log per request, counts only | `host.log` | - |

### Migration and demo

| Behaviour | Carried by | Tested |
|---|---|---|
| Settings, chats' languages, translations and counters kept | the host and `legacy.read`: see "Adoption" | c |
| Old `base_url` picks the one provider at its address, else says so once | the host, in the adoption's confirmation | b- |
| Old keyring entry deleted | the host, only in a release that no longer has the branch | - |
| Demo pages | a fixture of the host | - |

One more, new: a plugin that fails (a trap) loses the translations chosen in a menu that were on their way. They are asked for again by hand; the automatic ones by themselves.

## Where this crate differs from the branch

- `clean` keeps the quotes of a translation that begins and ends with two different quoted parts (`"Hi", he said, "bye"`), when the original has as many. The branch cuts the first and last mark. Worth fixing there.
- `State::finish` and `State::dropped` never let an automatic translation, answered or dropped from the queue, take the band of one the user asked for on the same message. In the branch the dropped one removes that band, and the answer is then not shown.
- The model gets `@15550001111`, as a hook sees it, where the branch gives it `@Name`. The card shows names again.
- The queue has no clock: a pause ends with the answer to `host.sleep`. `retry-after-ms` is not read.
- `Mode::Own` is gone: the host never asks for a band of ours.
- The deliveries run as tasks (`core/src/tasks.rs`), each stopped at its host call until `Plugin::answer`. The branch's order of steps stays readable, and a test can stop at every call.

## Adoption

The host moves the settings (`src/plugins/legacy.rs`). `core/src/plugin/adopt.rs` files the rest at `ready`, until nothing is left: first the counters and the recent languages, before the menus are published, then the translations.

| Old | New |
|---|---|
| settings `translation.enabled`, `.provider`, `.classifier_model`, `.model`, `.my_language`, `.preview_before_send` | whether the plugin is on (since 0.0.3; before, `enabled`), `provider`, `classifier-model`, `model`, `my-language`, `preview` |
| `translation.base_url`, with no provider chosen | `provider`, by the rule of `legacy_match` on the branch: the one provider at that address (OpenRouter's when empty), else none |
| account settings `translation_chats.<chat> { on, contact, mine }` | settings of the chat `auto`, `contact-language`, `chat-language` |
| `translation.usage { calls, tokens }` | app record `usage`, the same fields |
| `translation.recent`, a list | app record `recent`, the same list |
| a row of `parlo_translations_v2` | record `translation/<target in lower case>` of the message: `{ target, source, answer }`, `answer` being `"same"` for a null text, else `{ "text": ... }` |
| the newest row of a message with a text | record `band` of the message: `{ target }`. Then the record `redraw` of the app, `true`, has every band drawn |
| triggers `parlo_delete_translations_v2`, `parlo_delete_translations`; keyring `translation-api-key` | left alone, and deleted only in a release that no longer has the branch |

The host also says which chats have languages (`translation.chats`): their record `languages` is what has their line and menu drawn.

Nothing is lost: `source` is the digest this crate computes, so nothing is translated twice, except a text with a mention, which this crate reads as a number and the branch read as a name.

## Stories

`tests/*.toml`, played by the host: an arriving message, one translated from the menu, the card with the preview on and off, a second text while one waits, a chat turned off meanwhile, a new language of ours, an edit and a message of ours translated by hand, and the counters. No story sends a file yet: the host has no step for it.

## For the trial

What no test shows. A person does these on a candidate build, on a copy of a profile that used the branch.

- [ ] A real provider: both models, a wrong key, no network.
- [ ] A conversation in two languages, in a direct chat and a group, with the preview on and off; an edit; a caption with several files; a mention.
- [ ] The band, the card, the line above the message box and the poll note, in a light and a dark theme, in Portuguese and in a language written from right to left.
- [ ] The menus: a language typed in the field, the check beside the current one, the keyboard, a screen reader.
- [ ] Two accounts with the same contact.
- [ ] A chat with hundreds of messages, scrolled fast.
- [ ] Closing Parlo with a text in its card, then opening it.
