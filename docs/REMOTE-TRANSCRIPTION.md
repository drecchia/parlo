# Remote transcription

The `remote-transcription` feature branch adds manual transcription of voice
messages through an OpenAI-compatible provider (OpenAI, OpenRouter, Grok,
Gemini or a local server). The provider is one of those registered once in
**Settings → Providers** (see `docs/LLM-PROVIDERS.md`, #109): **Settings →
Transcription** picks it by name and keeps only the **Model** (empty uses
`whisper-1`). The endpoint and the API key belong to the provider; the key
stays in the OS keyring and is never shown here. Right-click a voice message
and choose **Transcribe**: the audio is sent only to the chosen provider's
endpoint. The transcript shows inside the voice message's bubble, under the
player, in a band tinted with the theme's link colour; while it is under way
the band says so, and a failure shows there with **Try again**.

The provider's endpoint and key are read from Settings → Providers only when
a recording is sent, on a thread of the worker's, never the window's. A
problem shows in the bubble in the reader's language: no provider chosen,
the provider removed from Settings → Providers, no API key saved for it, a
key saved for another endpoint (the provider's endpoint changed), or a
keyring that could not be read. Settings → Transcription shows the same key
problems under the picker. With no provider registered yet, the section says
so and offers **Open Providers**, which shows Settings → Providers.

**Auto-transcribe incoming voice messages**, in the same section, is off by
default and greyed out until a provider is chosen.
While it is on, each audio message that arrives from someone else while
Parlo runs is transcribed without a click, two at a time per account, and
shows in its bubble as a manual transcription does. Every such audio is sent
to the provider, which may incur cost. History, older chats opened later, our
own voice messages and audio already transcribed are never sent. A failure
shows in the bubble with **Try again**; turning the setting off drops the
voice messages still waiting, and those already under way finish.

While that setting is off, a single chat (a contact or a group) can still be
chosen: its info panel has its own **Auto-transcribe incoming voice
messages** switch, also offered in the chat list's right-click menu. The same
rules apply, only to that chat. The choice is kept on this computer for that
account, survives clearing the chat and is forgotten when the chat is
deleted. While the setting in Settings is on, the chat's switch shows on and
cannot be turned, since every chat is covered; without a provider it is
greyed out, with a link to Settings. Letting a chat go drops its
voice messages still waiting.

## Moving from the feature's own provider (#125)

Before #125 the feature had its own provider, endpoint and API key. At the
first start of a build with this change:

- if the old settings named a provider and exactly one provider in
  Settings → Providers has the same endpoint (the one typed, else that
  provider's usual one), transcription uses it, and manual and automatic
  transcription go on as before;
- otherwise no provider is chosen: Settings → Transcription explains that
  transcription now uses Settings → Providers and asks for one, until one is
  chosen. Automatic transcription keeps its switch but waits for a provider;
- the old API key (keyring identity `transcription-api-key` under ZapFast's
  service) is deleted on a thread of its own, never read or moved. If the
  keyring refuses, Settings → Transcription says so with **Try again**, and
  each start tries again until it succeeds.

The model, the automatic transcription switch and each chat's own choice
are kept. Transcripts already filed stay.

## Settings, files and network

- Settings file (`settings.json`): `transcription_llm_provider` (the chosen
  provider's id, or `null`), `transcription_model`, `transcription_auto`, and
  `transcription_migration` (`legacy_key`, `choose_provider`). The old
  `transcription_provider` and `transcription_base_url` are read once and no
  longer written. No key.
- OS keyring: nothing of the feature's own; the provider's key is Settings →
  Providers'.
- Archive: finished transcripts in the encrypted archive's `transcriptions`
  table, with the provider's kind and the model.
- Network: `POST {endpoint}/audio/transcriptions` to the chosen provider, with
  `Authorization: Bearer {key}` when the provider has a key, only for a voice
  message transcribed by hand or automatically.

## Translations

The feature's strings live in `assets/remote-transcription/i18n/`, compiled by
`build.rs` apart from upstream's catalogs and read through
`transcribe::i18n::gettext`, which falls back to Settings → Providers' catalogs
and then the app's. Errors from a provider's own answer (an HTTP status, an
unreadable response) stay in English.

## Demo

`--demo-page` parts: `transcription-settings` (a provider chosen),
`transcription-settings-empty` (no providers yet) and
`transcription-settings-migrated` (the old configuration matched no
provider), each also with `-pt`.
