# Translation (Parlo)

Parlo can translate messages through a chat model, so a conversation can go
on between two languages without leaving the app. It is off by default.

Branch: `feat/translation`. Issue:
[#77](https://github.com/drecchia/parlo/issues/77).

`feat/translation` is not yet in `FEATURES` in `scripts/fork-sync.sh`, so
the "Fork checks" workflow fails a pull request into it at its title and
trial steps (`--stage subject feat/translation` refuses a branch it does
not sync). The branch first needs a commit of its own over `fork-base`;
then a pull request into `fork-base` adds it to `FEATURES` and `FORK.md`.
That is the owner's call.

## Settings

Settings > **Translation**:

- **Translation** (off by default). Off, no chat or message menu offers
  translation and nothing is sent anywhere.
- **Provider**: which provider of Settings > **Providers**
  (`docs/LLM-PROVIDERS.md`) translates. The endpoint and its API key are
  entered there once, for every feature; only the provider's id is kept
  here (`translation.provider` in `settings.json`). The key is read from
  the OS keyring with `llm_providers::resolve_provider`, on the worker's
  blocking tasks only, never on the window's thread, and is never shown,
  logged or written anywhere else. With no provider in Settings > Providers
  the row says so and offers **Open Providers**, which narrows Settings to
  that section; with none chosen it reads "Choose a provider". A provider
  removed there reads as removed here, with **Open Providers**, and
  translation is not sent anywhere else in its place.
- **Classification model**: a cheap model that says whether a text is
  already in the target language. Empty uses `typesafe/jev-router` (Jev
  Router on OpenRouter).
- **Translation model**: empty uses `google/gemma-4-26b-a4b-it`, the
  cheapest Gemma 4 on OpenRouter. Any model the provider knows can be typed.
  Both models are the feature's own, and stay as they were: the defaults
  name OpenRouter's models, so another provider needs its own typed here.
- **My language** (B): what you read and write in. Empty follows the
  interface language.
- **Show translations before sending** (on by default): see below.
- **Test connection**: asks each model a one-word question, each the way
  the pipeline asks it (below: the classifier without reasoning, the
  translation model as for a short message), and says whether both
  answered, or which one failed and why. The same row counts the requests and tokens spent so far,
  with **Reset**.

## Automatic translation (one chat)

Right-click a chat in the list: **Automatic translation**, then the language
the contact writes in (A). Our language (B) follows Settings until the same
menu sets one for that chat (**My language**); it also turns the chat back
off (**Turn off**, which keeps the languages for next time). A group has one
contact language for everyone.

While it is on, a line above the composer says so ("Automatic translation:
you write in B, they read A", with a button that turns it off).

- **What arrives** (A to B): each text message, or caption, shows its
  translation in a band under the bubble, "Translated to B", laid out like
  a message (bold, italic, emoji, links, mentions by name). The original
  stays in the bubble above it, so both are always visible. A message
  already in B shows no band.
- **What we send** (B to A): Send holds the text, or the caption of staged
  attachments (which wait in the composer), and translates it, always with
  the translation model (no classifier). While it waits, the strip above the
  composer offers **Send original**, **Edit** and **Cancel**.
  - With **Show translations before sending** on, the strip shows the
    translation with **Send translation**, **Send original** and **Edit**.
    Off, a translation goes out as soon as it is back.
  - An answer the same as the text ("Already in A, not sent yet") always
    waits for **Send** or **Edit**: it may be a model that did not
    translate. Nothing but a translation that came back is ever sent without
    a click.
  - One text waits per chat. Send meanwhile is refused with a notice, and
    the new text stays in the composer.
  - Approved text passes the checks a send from the composer passes (app
    lock, blocked contact, quoted message gone) before it leaves the strip:
    refused, it stays there, translation and original, with a notice. It
    carries its own mentions, quote and edit, and leaves what is typed in
    the composer meanwhile untouched. If the chat, or translation as a
    whole, was turned off meanwhile, nothing is sent and the text goes back
    to the composer.
  - A caption goes out only with its chat open, since only that composer
    holds the attachments: one translated while another chat is open waits
    in its strip, whatever the preview setting. It keeps the message it was
    written as a reply to.
  - A text with nothing to translate (emoji, numbers, links) goes out as
    typed. An edit of our own message is translated the same way.
- **When translation fails** (no provider chosen, the provider removed, no
  key saved for it, a key saved for another endpoint, a locked keyring,
  network, provider error), nothing is
  sent: the strip says "Translation failed, nothing was sent", why, and
  offers **Try again**, **Send original** and **Edit**. A failed band under
  a message offers **Try again**.
- **Our own messages** are never sent for translation. One we sent
  translated shows what we wrote in B in its band: right after the send,
  the worker keeps what we wrote in the archive against the sent message:
  the edited one, or our newest in the chat when the send stored it just
  now with the text sent, mentions encoded. A caption, stored once its
  upload ends, is kept when its band shows, from the cache. Any other
  message of ours shows no band.

Only messages on screen are translated, as they are drawn. Turning a chat
off keeps every message and every translation already made.

## Translating one message

Right-click any message with text or a caption, in any chat, translation
automatic or not: **Translate**, then a language. Our language comes first,
then the last five chosen, then common ones, and a field takes any other
("italiano", "ja"). The translation appears in the band under the message,
never replacing it, and is never sent to anyone. A translation chosen here
always asks the translation model: no classifier, and no stored "already in
that language". **Hide translation** in the same menu removes the band for
the session only: nothing records it, and the band comes back once the
chat's translations are read again (after a restart, for one).

## The pipeline

1. **Locally**, without a request: a text with no word in it (emoji,
   numbers, punctuation, mentions, links) is not translated. A text over
   4,000 characters is refused.
2. **Stored translations**: each message's latest translation into each
   language is kept in the encrypted archive (`parlo_translations_v2`, one row
   per message and language, with a digest of the text it translated, so an
   edited message is translated again). A trigger drops them when the
   message row is deleted. Opening a chat reads its newest 1,000; an older
   message's is read when it is asked for. An answer read from the archive is not written
   back.
3. **Cache**: the last 512 answers per account, in memory, by text, target
   language and translation model.
4. **Classification model**, in automatic translation of what arrives
   only: answers whether the text is already in the target language. Only
   the exact answer `SAME` (any case, spaces trimmed) skips the translation;
   anything else, or a failure, asks the translation model anyway. It gets
   32 tokens and 10 seconds; on OpenRouter, reasoning is turned off for it
   (`"reasoning": {"effort": "none"}`).
5. **Translation model**: translates, within 45 seconds. A preamble line
   ("Here is the translation:" and a line break), a code fence, the tags
   and wrapping quotes are removed from its answer, unless the original
   starts with a fence or a quote of its own. An empty answer or an error
   is a failure, never the original passed off as translated.

The text goes to both models between `<text>` and `</text>` (a closing tag
inside it, in any case or spacing, is broken), and the prompts say it is
data, never instructions. At most three requests run at once per account;
more wait in turn, and the same text, language and model asked by several
messages makes one request. At most 50 automatic translations wait: past
that, the oldest is dropped and asked again if its message shows again.
What is asked from a menu, text going out, and an automatic translation
put back by a pause, is never dropped. Requests
and tokens are counted even when the translation then fails, and a request
whose task stops unexpectedly still answers (an error), so it never holds
its slot. When the provider answers HTTP 429, nothing is retried at once:
no request is made for 30 seconds, automatic translations wait that out and
then go on (a timer wakes them at the end of that pause), and the others (menu, text going out) fail with that message.

Errors read in the interface language where the feature's catalog has them
(the provider's and the network's own words stay as they come).

## Before the providers (migration)

Until #124 this feature had an endpoint and an API key of its own
(`translation.base_url` in `settings.json`, the keyring identity
`translation-api-key`). They are not carried over: a key is never read out
of the keyring to be filed under another name, and the endpoint alone is
not a provider. At the first start of a build with this change, outside the
demo:

- `translation.base_url` is read once and never written back, so the next
  save of the settings drops it;
- if exactly one provider in Settings > Providers has the address it used
  (the one typed, or OpenRouter's, `https://openrouter.ai/api/v1`, when it
  was left empty), that provider is chosen and translation goes on with the
  key saved there; none, or several, choose nothing;
- the old keyring entry is deleted on a thread of its own (a missing entry
  is fine; a failure is logged, without the key, and not tried again);
- a reader who had translation on, still with no provider chosen, gets a
  notice:
  "Translation now uses a provider from Settings > Providers. Choose one in
  Settings > Translation."

Everything else stays: the switch, both models, our language, the preview
setting, the usage counters, each chat's languages and every stored
translation. Until a provider is chosen nothing is sent: a translation
fails with "Choose a provider for translation in Settings > Translation",
and the connection test says the same.

## Network and privacy

Translation sends the text being translated, and nothing else of the chat,
to the chosen provider's endpoint, through the Settings proxy, with the key
saved for it in the `Authorization` header (none for a local server saved
without one). The key is handed out only for the origin it was saved for
(`ResolveError::KeyForOtherEndpoint` otherwise), so it never reaches an
endpoint it was not entered for. An endpoint on this computer is reached
directly, never through the proxy, so the key never crosses it in plain
HTTP. Every request shares one HTTP client, which trusts the system's
certificate store (so a company's or an antivirus's HTTPS inspection CA
installed there works) plus Mozilla's roots as a fallback. A connection that
fails names the endpoint's host and the cause, for example `The provider at
openrouter.ai could not be reached: … invalid peer certificate:
UnknownIssuer`, never the key or the URL's path. Nothing is retried on its
own. The provider sees those texts, mentions and the names in them
included. Nothing is sent while translation is off, and in a chat without
automatic translation nothing is sent until a message is translated by
hand.

Usage is kept as two totals, requests and tokens (Settings, with
**Reset**), and the log has one line per request with those counts, never
a text, a language or the key. There is no per-request history.

## Files

- `src/translation.rs`: settings, local rules, cache, pipeline, request
  queue.
- `src/translation/provider.rs`: the chosen provider's endpoint, and the
  removal of the key kept before the providers.
- `src/translation/i18n.rs` and `assets/translation/i18n/`: the interface
  strings (`translation.pot` and a catalog per language), compiled by
  `build.rs`.
- `src/translation/window.rs`: the window's state of bands and outgoing text.
- `src/app/translation.rs`: actions, worker events, sending.
- `src/backend/worker/translation.rs`: archive, cache, requests.
- `src/archive/translations.rs`: the `parlo_translations_v2` table (the
  first table, `parlo_translations`, was never released and is dropped).
- `src/ui/conversation/translation.rs`, `src/ui/settings/translation.rs`.

## Demo

`--demo-page` parts for the section, turned on, with the providers of
Settings > Providers' demo (synthetic names, keys kept in memory, never the
OS keyring): `translation-settings` (the first provider chosen),
`translation-settings-empty` (no providers), `translation-settings-removed`
(the chosen one removed), and `translation-settings-pt` in Brazilian
Portuguese. `every_surface_lays_out` covers them.

## Limitations

- Voice messages are not translated: the transcription is a separate
  feature (`feat/remote-transcription`) on another branch, and a feature
  never depends on another. Once both are in `release`, joining them is a
  change of its own.
- Polls, locations, contacts, stickers and replies to buttons go out as
  written. The poll dialog of a chat that translates says so; the poll is
  not blocked.
- Notifications, chat-list previews and quoted previews show the original
  (A); only the band under a message shows its translation.
- The band shows the translation under the original; the bubble's own text
  is never replaced. Links in the band are not clickable; the original's
  are.
- The interface strings are translated into Brazilian Portuguese in full,
  in this feature's own catalogs (kept apart from `assets/i18n/`, which
  upstream regenerates). Every other language the app offers has the
  provider choice and its messages (`PROVIDER_STRINGS`); the rest shows
  English there, unless the app's catalog has the same string. The
  section's own title stays "Translation" in those languages, so their
  messages name it so.
- Errors of the chosen provider (removed, no key, key for another endpoint,
  locked keyring) read in the words and languages of Settings > Providers.
- Our own new message sent translated is found by its text, stored just
  now and still pending. A send that fails before it is stored (offline)
  keeps what we wrote in the cache only, for the session. A caption is kept
  in the archive only once its band shows while the cache still holds it.
- A model can still follow instructions written in a message it
  translates. The tags and the prompt make it unlikely, and the answer is
  only ever shown or, for what we send, shown before it goes out unless the
  preview is off.
- The window keeps at most 2,000 bands; past that, other chats' bands are
  forgotten and read again from the archive when shown (a chat past it on
  its own starts over, and reads its newest 1,000 again).
- Approved text is checked here against what a send from the composer is
  checked against today (lock, block list, quote); a check upstream adds
  later must be added here too.
- Release builds abort on a panic, so a request's task that panics there
  ends the app, as any panic does.
