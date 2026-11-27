# Language model providers

Parlo (fork), on `fork-base`. Settings > Providers keeps one list of language
model providers for every fork feature that needs one, so an endpoint and its
API key are entered once instead of in each feature.
([#109](https://github.com/drecchia/parlo/issues/109))

The features that talk to a language model today (`feat/remote-transcription`,
`feat/call-transcription`, `feat/translation`, `feat/tone-guard`) still have
their own endpoint and key settings. Moving each of them to this list is
separate work, one issue per feature.

## In Settings

Settings > Providers, before About, lists the providers. Each one shows:

- its name, which features will show in their pickers;
- its type: OpenAI, OpenRouter, Grok (xAI), Gemini, or Local or
  OpenAI-compatible (Ollama, LM Studio, vLLM, a gateway);
- its endpoint, the OpenAI-compatible base URL (`…/v1`);
- the state of its API key: saved in the OS keyring, none (optional for a
  local server), none where one is needed, saved for another endpoint, or a
  keyring that could not be read (with Check again).

**Add provider** opens a form under the list: Type, Name, Endpoint and API
key. Choosing a type fills in its usual endpoint and its name, unless either
was typed. **Edit** opens the same form in place of the row; the key field
stays empty, since a saved key is never shown back. Left empty, the saved key
stays. **Remove** asks for confirmation in the row, then deletes the provider
and its key.

Rules the form checks on Save, field by field:

- a name, unique among the providers (case and accents ignored);
- an endpoint in `https://`, or `http://` for a server on this computer
  (`localhost`, `127.0.0.1`, `[::1]`). A Local provider without an API key
  may also use `http://` to the local network (private and link-local
  addresses, `.local`, `.lan`, `.home.arpa`, names without a dot), since no
  key crosses it. No user name, password, query or fragment, so a key can
  never ride in the URL. `https://` is assumed when no scheme is typed, and
  a pasted `/chat/completions` or `/completions` is dropped;
- an API key, except for a Local provider.

## Keys and endpoints

The key is stored only in the OS keyring (Secret Service on Linux, the
Keychain on macOS, the Credential Manager on Windows), under ZapFast's keyring
service `rocks.zapfast.ZapFast` with the identity `llm-provider-<id>`, as
`origin\nkey`. The origin is the scheme, host and port of the endpoint the
key was saved for. Nothing else stores it: not the settings file, not the
log, not the window once the form is saved.

A key is handed out only for its origin. Changing a provider's endpoint to
another origin asks for the key again: the form warns before Save, and the
old key is never sent to the new address. Until a new key is saved, the row
says the key belongs to another endpoint, and features get
`KeyForOtherEndpoint`. A Local provider moved without a key has its old key
deleted.

The keyring is read and written on a thread of its own, never while drawing.
A provider is filed in the settings only after the keyring kept its key, so
a failed save changes nothing; the form stays open with the error. A key the
keyring would not delete when its provider was removed is reported in the
section, with Try again.

## Files and network

- Settings file (`settings.json`): `llm_providers`, a list of
  `{ "id", "name", "kind", "endpoint" }`. No key.
- OS keyring: one entry per provider, as above.
- Network: none. This change only stores providers; the features that use
  them make the requests.

## For features: the internal API

`src/llm_providers.rs`:

```rust
use zapfast::llm_providers::{self, ProviderId, Resolved, ResolveError};

// A picker: every provider, in the order Settings shows them.
for provider in llm_providers::list(&app.settings) {
    // provider.id, provider.name, provider.kind.label(), provider.endpoint
}

// Keep the chosen `ProviderId` in the feature's settings, then, off the
// window's thread (the keyring blocks):
match llm_providers::resolve(&settings, &id) {
    Ok(Resolved { endpoint, api_key, .. }) => {
        // POST {endpoint}/chat/completions
        // Authorization: Bearer {api_key}, when Some
    }
    Err(ResolveError::Unknown) => { /* removed: ask for another */ }
    Err(ResolveError::NoKey) => { /* no key saved */ }
    Err(ResolveError::KeyForOtherEndpoint) => { /* endpoint moved */ }
    Err(ResolveError::Keyring(_)) => { /* locked or unavailable */ }
}
```

- `list(&Settings) -> &[Provider]` and `find(&Settings, &ProviderId)` read
  the settings only.
- `resolve(&Settings, &ProviderId)` and `resolve_provider(&Provider)` (for a
  copy taken to a worker) read the keyring and block. They return the
  endpoint without a trailing slash and the key saved for its origin, or
  `None` for a Local provider without one.
- `ResolveError::message()` is English; `llm_providers::i18n::error_text`
  shows it in the reader's language.
- `Resolved` keeps the key in a `Zeroizing<String>` and leaves it out of
  `Debug`. Send it only in the `Authorization` header to `Resolved::endpoint`,
  and never log it.
- A `ProviderId` is random and stays the same across renames and endpoint
  changes. A provider removed and added again is another provider.

## Translations

The section's strings live in `assets/llm-providers/i18n/` (a template and one
catalog per language the app offers), compiled by `build.rs` apart from
upstream's `assets/i18n/`, and read through `llm_providers::i18n::gettext`,
which falls back to the app's catalog. `assets/fork-i18n/llm-providers.POTFILES`
lists the sources for `tests/translation_sources.rs`.

## Demo

`--demo-page` parts for the section, with synthetic providers and keys kept in
memory (never the OS keyring): `llm-providers-empty`, `llm-providers`,
`llm-providers-add`, `llm-providers-edit`, `llm-providers-moved`,
`llm-providers-invalid`, `llm-providers-remove`, each also with `-pt` for
Brazilian Portuguese. `every_surface_lays_out` covers them.

## Limitations

- Nothing checks that a key works: a wrong key shows only when a feature uses
  it. A Test button would need a request per provider type and is left out.
- Escape does not close the form or the confirmation: Settings handles Escape
  (clearing the search, going back) before the section is drawn, and changing
  that would touch upstream's key handling.
- The form and the confirmation start over when Settings is left.
- Parlo shares ZapFast's keyring service, so an upstream ZapFast on the same
  machine and user can see these entries (it never reads them).
