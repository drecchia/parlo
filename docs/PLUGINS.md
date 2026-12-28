# Parlo plugins

- [Status and goals](#status-and-goals)
- [Decisions](#decisions)
- [Runtime spike](#runtime-spike)
- [Spec](#spec)
- [Part I: Contract](#part-i-contract)
- [Part II: Drafts](#part-ii-drafts)
- [Part III: Plan](#part-iii-plan)

## Status and goals

Status: design, phase 1 of [#166](https://github.com/drecchia/parlo/issues/166). Nothing here is part of Parlo yet.

- Every feature of the fork lives entirely in a plugin, with no feature-specific code left in the core.
- The plugin system is powerful and flexible enough for today's features and future ones.
- A plugin is developed and built separately from Parlo, and plugged in at run time.

## Decisions

| Topic | Decision |
|---|---|
| Runtime | WebAssembly components (Wasmtime + WIT) only. No native or compiled-in plugin tier. Plugins are never compiled with the core |
| Language | Rust first, through the SDK; any language that targets the component model later |
| Where plugins live | Their own repository, `drecchia/parlo-plugins` (SDK, templates, first-party plugins, official catalog). The Parlo binary ships with none |
| LLM providers | Stay a host service (fork-base `llm_providers`), exposed to plugins as the `llm` interface. Keys never reach a plugin |
| Sends made by plugins | Pass through the send hooks by default. The gate sits in the worker, every send carries its origin, each hook declares the origins it covers, and the user can exempt a plugin |
| Automation | Allowed under the fork's rule (`origin/fork-base:AGENTS.md`), in the fork only: MCP, the HTTP API, external tools' exports and automatic answers, the follow-up of #53, and the recorder account (#59) as a draft. Off by default, with the ban risk stated at consent |
| Sending to many | Allowed, in the fork only: one ok for a reviewed batch, for example everyone with a label. Every message of it goes through the pacing the HTTP API uses today, which moves from that feature into the host. The user sets the sending hours (Monday to Friday, Saturday and Sunday apart) and the limits in Settings, warned above the recommended values and stopped at a ceiling |
| Work and personal modes | A plugin, in phase 5b, over a rule the host applies everywhere. A chat with no label of any mode shows in all of them; a list of exceptions always gets through; the current mode says nothing about the others |
| Voice autoplay (#55) | A plugin, in phase 5 |
| Web pages inside Parlo | None. Parlo draws a plugin's page; a link opens the full site in the browser |
| Scope of this execution | Phase 1 complete: spike, `docs/PLUGINS.md`, issue rewrite, phase issues |

## Runtime spike

Can Wasmtime carry this design? Yes. The [spike](https://github.com/drecchia/parlo/blob/915349b90d4d5f8d6bbeee161de4fec3de51068c/spike/plugin-runtime/README.md) measured it on GitHub's runners with Wasmtime 52.0.1, and every measurement the design depends on passes on Linux, Windows and macOS.

| Id | Measurement | Pass | Linux x86_64 | Windows x86_64 | macOS aarch64 |
|---|---|---|---|---|---|
| M1 | what the runtime adds to the binary | <= 25 MB | 12.5 MB | 11.3 MB | 8.5 MB |
| M2 | first compile of a 3 MB plugin | <= 2 s | 0.9 s | 1.1 s | 0.8 s |
| M3 | cached plugin loaded and started | <= 50 ms | 3.4 ms | 3.7 ms | 2.9 ms |
| M4 | memory of one idle plugin | <= 10 MB | 1.0 MB | 1.3 MB | 1.3 MB |
| M5 | one hook call, 99th percentile | <= 1 ms | 0.05 ms | 0.05 ms | 0.05 ms |
| M6 | three calls waiting 200 ms at once (design) | < 350 ms | 202 ms | 210 ms | 208 ms |
| M7 | waiting 5 s under a 2 s turn limit (design) | no trap | yes | yes | yes |
| M8 | a busy loop is stopped, the host goes on (design) | yes | yes | yes | yes |
| M9 | a trap ends its siblings and frees what they held (design) | yes | yes | yes | yes |
| M10 | the host names the delivery that trapped | yes | yes | yes | yes |
| M11 | 64 MiB holds for all of a plugin's memory | yes | yes | yes | yes |
| M12 | a hook beside two busy plugins, 99th percentile | <= 100 ms | 66 ms | 85 ms | 133 ms, missed |
| M13 | call audio beside 1 s turns, frames dropped | 0 | 0 | 0 | 0 |
| M14 | a newer plugin on an older host, and the reverse (design) | yes | yes | yes | yes |
| M15 | a task left behind is woken by a later delivery (design) | yes | yes | yes | yes |
| M16 | HTTP and standard input through a stream (design) | yes | yes | yes | yes |
| M17 | runs under macOS's hardened runtime | yes | | | no answer |
| M18 | stereo Opus encoded in the plugin, of one core | <= 5% | 3.2% | 3.0% | 4.0% |

- **M12** is an exception on macOS: a 50 ms sleep takes 84 ms there, and a busy plugin gives its thread away only at a tick. The fork ships Windows and Linux.
- **M17** has no answer: GitHub's Macs run with System Integrity Protection off. Other projects report that Wasmtime needs the entitlement `com.apple.security.cs.allow-unsigned-executable-memory`. To be checked on a real Mac before a signed macOS build carries plugins.
- **M2** passes with Wasmtime's `parallel-compilation`; on one core it took 3.1 to 3.5 s.

## Spec

Three parts with different weight:

- **Part I, Contract ([S1] to [S10]):** what phases 2 and 3 build. Only names the pilot uses, plus what cannot be added later without breaking a plugin.
- **Part II, Drafts ([D3] to [D8]), one per phase:** what each phase is for, the names it is expected to add, the invariants that must hold, and the open questions. The phase that builds a draft may change its names, shapes and numbers freely. Removing or weakening an invariant needs the owner's approval, like a change to the contract.
- **Part III, Plan ([P1] to [P4]):** the feature mapping, the accepted differences, the insertion points and the phases.

A name enters the contract when a shipped plugin uses it: the pilot for `0.1.0`, then the plugins whose parity closes each phase. A name that no row of [P1] uses is not listed, not even as a draft.

## Part I: Contract

### S1. Model and architecture

A plugin **declares** a manifest, **observes** events, **calls** host functions, **keeps** records and **draws** trees at anchors; from phase 4 it also **decides** on hooks, and from phase 6 it **serves** requests (HTTP, the command line).

Code: module `plugins` (`src/plugins/`), on the branch `feat/plugin-host` ([P4]), in four parts that do not depend on each other's internals:

- `plugins::Host`: process-wide, owned by `App`. Owns the Wasmtime `Engine`, the instances and `authorize`. Depends on neither `App` nor egui, so `parlo plugin test` and, later, the headless mode reuse it.
- `plugins::Gate`: one per account `Worker`. Taps `Worker::emit` after the `privacy_ready` gate (events) and serves writes from the host (`Command::Plugin(Call { op, reply: oneshot })`, never echoed to the window). From phase 4 it also sees every `Command` in `Worker::handle_command`.
- `plugins::data`: the host tables and every lifecycle rule of [S8].
- `plugins::ui`: draws trees at the anchors and turns interactions into `Action::Plugin`. Trees are parsed and validated on the plugin threads, never inside a frame.

Plugin code never runs on the interface thread nor on a worker's loop. Instances run on a dedicated tokio runtime (threads named `parlo-plugins`), one instance per plugin per process.

With no plugin installed the host starts no instance, opens no socket and makes no request, except for the catalog when the user opens Settings > Plugins.

### S2. Fixed now because later phases depend on it

Each row has a test in phase 2 or 3, except the hook half of row 3, which waits for phase 4. Everything else in Part I can still move until the freeze ([S6]); the drafts move by the rule at the top.

1. The world exports only `dispatch(kind, call)`, JSON both ways; a new kind never adds an export. A repeated delivery keeps its `id` and raises `attempt`.
2. Functions are WIT; anything that grows is data ([S6]): every function takes its options and returns its result as data, so one that exists grows by fields; bytes that flow are a `stream` in the signature from the start, or a new function. New functions come in draft packages. The host defines the kernel under the plugin's exact version, then links the remaining imports as traps. Each draft interface is a package of its own.
3. Each kind has its own lane, limit and failure count. Hooks will never queue behind events nor be suspended by another kind's failures.
4. A worker never waits for a plugin: the answer comes back as another command.
5. The worker's connection is the only writer of an account's archive. A `store` write is acknowledged, and an event leaves, only after the worker's outermost batch commits; events also wait for `privacy_ready`.
6. `authorize(plugin, capability, account, chat?)` stands before every call, delivery, record and stored tree. The grant, the enable scope, locked chats, the account policy ("none" until phase 7) and the app lock are inputs from the first version. A refusal is a typed error, never a missing import.
7. Every record, stored tree and blob names its plugin, its account and, where it has one, its chat or message. One module does every wipe and re-key, and later tables join it. A chat is gone when its removal was recorded (`Worker::removed_outright`), never only because its row is missing: a chat with neither is new.
8. The host keeps the trees and never waits for a plugin to draw. It looks up the exact key, then `*`. `action` is an opaque string returned as is; there are no node ids.
9. An unknown component is a placeholder; an unknown field is ignored; text is translated when drawn; layout is start and end.
10. Unknown manifest entries are refused; only a contribution, event or hook may be `optional`. Consent is computed from the whole manifest and stored with a fingerprint.
11. Credentials never enter a guest: a setting can answer "set, not set, unreadable". A blob is an id, never a path.
12. An instance may end at any moment: guest memory is never durable. All input and output goes through host functions.

### S3. Package and manifest

Package: a folder, or the same folder zipped as `<id>-<version>.parlo-plugin`:

```
parlo-plugin.toml     manifest
plugin.wasm           component implementing world parlo:plugin/plugin
i18n/<locale>.json    flat { "source string": "translation" }; fallback: locale, en, the source string
assets/               24 px Lucide-style SVG icons, images
README.md, LICENSE
```

| Key | Meaning |
|---|---|
| `manifest = 1` | manifest format |
| `id` | `<publisher>.<name>`, segments `[a-z0-9-]+`; `parlo.*` is accepted only from the official catalog or the development folder |
| `name`, `version` (semver), `description`, `license`, `authors`, `homepage`, `repository`, `icon` | identity |
| `api` | API version ([S6]) |
| `[[capabilities]] kind` | [S5]; only what no other block implies |
| `[[events]] event, when` | [S6] |
| `[[settings]]` | [S8] |
| `[[contributes.<anchor>]] id, when` | [S7]; entries of several plugins follow the plugin id |

`optional = true` on a contribution or event: a host that does not know it skips it instead of refusing the manifest, and `host.has` says so.

One `when` grammar serves everything, evaluated by the host, so a plugin is not started for what it does not want: `{ setting, kinds, from-me, chat-kinds }`, all present conditions must hold; no other operator. `chat-kinds` are `direct`, `group`, `broadcast`, `channel`. `setting` holds when a boolean setting is true, or when one of another type has a value; the narrowest scope with a value wins, unless `overrides` applies ([S8]).

### S4. Runtime, lifecycle, isolation

**States.** Discovered, validated, awaiting consent, enabled, disabled, uninstalled. The user picks the enable scope per plugin: every account, chosen accounts, or chosen chats. Nothing outside it is delivered, and calls outside it are refused.

**Instances start on demand.** Any delivery starts the instance. It stops when idle: no live task for a while ([S10]).

**Kinds.** `dispatch` carries `id`, `account?`, `attempt` and `payload`; the SDK turns kinds into typed `async fn` handlers.

| Kind | Order | When the instance dies |
|---|---|---|
| `ready { reason: enabled \| updated \| restarted }` | before anything else, after enabling and after an update; `restarted`: after a trap, once the restart delay passes, so a plugin resumes the work it kept in records. The moment to publish trees and adopt data; long work goes on in a task | sent again once, then at the next launch and on Resume until a handler succeeds |
| `event` | serial per (account, chat), several chats at once. The queue is the host's and bounded; the oldest is dropped, with a line in the plugin's log | the queue stays; the deliveries in flight are sent again once, one at a time; only one that traps while alone is dropped, with a line in the log, and counts as a failure |
| `ui.action` | serial per (anchor, key), its own lane, never dropped | not replayed; the host shows a toast |

So a trap loses only the event that keeps causing it. A plugin checks its records first, since the same delivery, or work resumed by `restarted`, may come twice. What Parlo itself had queued when it is killed is lost, as in the pilot's branch today.

**Turn limit.** A turn is the time between entering and leaving guest code, tracked with Wasmtime's call hook. Every epoch tick yields the thread; a turn over the limit traps. Waiting never counts. The ticker stops while no guest runs.

**Failures.** A trap, a turn over the limit or a memory-limit hit ends the instance and everything in flight in it; it restarts after a growing delay. Failures are counted per kind, one per delivery however often it was tried; too many in a short time suspend that kind, not the plugin, with a toast and a log line. Events that arrive meanwhile are not queued; the log says how many. A suspension ends when the user presses Resume on the plugin's page, the plugin is updated, or Parlo restarts.

**Limits.** One limiter per instance sums linear memories, tables and the bytes the host holds in RAM for it. An excess on the host's side answers `too-large` and does not end the instance. Blobs are backed by files and do not count.

**WASI.** 0.2, linked only so that std works: clocks, random, standard error to the plugin's log, closed stdin; the rest that std imports is linked empty. Every host function that can wait is `async func`.

**When Parlo itself crashes.** A plugin whose code was running at that moment stays off until the user turns it on again. Two early ends in a row with no plugin to blame give one start without plugins, and the Plugins page says so. `PARLO_SAFE_MODE` asks for the same.

**Wasmtime.** Each Parlo release takes the current Wasmtime, until an LTS lists component async as Tier 1. A sandbox-escape advisory triggers a release.

**Update.** An update that asks for a new or wider permission goes back to consent; the old version keeps running until the user accepts. **Uninstall** asks whether to delete the plugin's data. **Logs** are per plugin, `logs/plugins/<id>.log`; the host redacts JIDs and digit runs of seven or more; plugins must not log message contents or phone numbers.

### S5. Threat model, capabilities and consent

| Adversary | Defence | From phase | What remains |
|---|---|---|---|
| Malicious plugin | sandbox, `authorize`, consent computed from the manifest, credentials added by the host | 2 | a plugin that may read chats and has any exit can leak what it reads; consent says exactly that |
| Compromised update | pinned hashes, updates by a user's click, consent when anything widens, the `revoked` list | 3 (signed catalog: 8) | a malicious version with the same permissions, until it is revoked |
| Buggy plugin | turn, memory and storage limits, failures per kind, data owned by the host | 2 | wrong results |
| Hostile message content (crafted media, prompt injection) | host decoders, bounded retries | 2 (send caps: 5; gestures for exits to the desktop: 5, 6) | a model can be talked into a wrong answer |
| Two plugins working together: one reads, the other has the exit | sharing a type counts as an exit and reading one as reading; both consents name the pair; the user can cut it | 5 | a reader can trust a false record; a writer can copy one chat into another chat's record |
| Local web page or process | token, `Host` and `Origin` checks, app lock rule | 6 | whoever controls the user's OS account controls Parlo |

- **Capabilities in the contract:** `messages:read` (messages, chats, contacts, media, the call log, own name and number) and `llm:use` (the providers the user picked for this plugin). Later phases add theirs (Part II).
- Every WIT function, event, anchor and manifest block names the capability it needs in its doc comment; the reference table is generated from it, and `parlo plugin validate` fails on one that names none. Each also says whether it reads, is an exit, or both; anchors tied to a message or chat, and later hooks and the composer, count as reading.
- **Consent leads with the outcome.** A plugin that can read and has an exit (`llm:use` is one) is shown as "Can read your chats **and** send them to ...". Consent appears only on the host's Plugins page.
- **Attribution.** The host shows the plugin's name on everything it draws for it; on message bands on hover, in the accessible description and as the menu group's heading.
- **Locked chats.** Chats the phone locked are absent from every call, event, shared record and anchor. A host-owned switch per plugin, "Include locked chats", is off by default; adoption keeps it on where the branch covered locked chats, and says so. A plugin with a listener or a CLI entry has no such switch ([D6]).
- **App lock.** While locked, UI deliveries wait.

### S6. Host API and versions

**Versions.**

- Open-ended data (events, content, options, UI trees, error codes) is JSON with a published schema: readers ignore unknown fields and treat an unknown kind as `unsupported`. The SDK types all of it.
- **Until the pilot reaches parity** the kernel is a candidate, `parlo:plugin@0.0.N`: N rises at each incompatible change, and the host refuses another N with "update the plugin". Only the development folder and official plugins exist, so it may change freely.
- **At parity** `parlo:plugin@0.1.0` is published, the pilot is rebuilt on it, and only then does the release that drops the branch ship. From then on WIT functions are frozen: a patch adds functions or interfaces only, `api` is a minimum, and 0.2 would be a breaking version, served beside the previous one for two Parlo releases.
- **Drafts carry their revision.** A draft interface is `parlo:draft-<name>@0.0.N`; a draft function of a contract interface lives in `parlo:draft-<interface>` and moves by a patch at parity. While an event, hook, anchor, component, option or setting type is a draft, its literal ends in its revision (`settings-band@2`), and a breaking change raises it. A host that does not know it refuses the manifest, or skips the entry under `optional`. A draft kind belongs to the literal that causes it. At parity the suffix goes, and the last one is served for two more Parlo releases. This document leaves the suffixes out.
- `host.has(name)` answers for `"<interface>.<function>"`, `"event:<name>"`, `"anchor:<literal>"`, `"component:<Name>"`.

**Names in the contract**, each with the behaviour of the pilot that uses it. A name that loses its line leaves the contract before the freeze.

| Kind of name | Names | What the pilot does with it |
|---|---|---|
| Event | `message.stored` (ref, `content`, sender, from-me, is-new, live); messages from history sync are not delivered | a new voice message from someone else |
| `host` | `has`, `log(level, text)` | version guards; its own log |
| `media` | `ensure-local(message, manual)` returns `{ blob }`, a blob id (downloads, asks the phone to upload again when expired; `manual`: the user asked for it) | gets the audio |
| `store` | `get`, `list`, `batch`, `setting` ([S8]) | was it transcribed already; redraws its bands after an update; files the text; reads provider and model |
| `llm` | `transcribe(provider, model, blob, opts)` returns `{ text }`; the key is added by the host and sent only to the origin it was saved for | the request |
| `ui` | `set(anchor, key, tree \| none, { keep: session \| stored })` ([S7]) | the band and the menu |

`content` mirrors `model::Content`; the schema lists the kinds. A chat is `{ account, chat }`, a message `{ account, chat, id }`, both canonical: the host resolves an old id to its new one. A blob id is valid until the instance that received it stops.

One error everywhere, handlers included: `{ code, message, retryable, retry-after-ms?, detail? }`. Codes: `invalid-params`, `capability-denied`, `out-of-scope`, `unavailable`, `offline`, `rate-limited`, `failed`, `gone`, `too-large`, `media-expired`, `provider-unknown`, `no-key`, `key-other-origin`, `keyring-unavailable`. The list is open; each phase adds its own.

Text the host shows is a source string or `{ key, args }`, translated from the plugin's `i18n/` when drawn.

### S7. UI

A plugin publishes plain-data trees; the host draws them with its own controls and theme, at named anchors of four shapes: `band` (a tree), `menu`, `badge`, `surface`. The literal carries the shape. The contract has three:

| Anchor | Place |
|---|---|
| `message-band` | under a message's bubble |
| `message-menu` | the message's context menu |
| `chat-menu` | the chat's row menu and header menu |

**The host keeps the trees; the plugin fills them.**

- The key is a message or a chat, or `*` for the plugin's default. A `*` tree is always stored.
- A `stored` tree lives beside the plugin's records, loads with its message page or chat row, and follows the lifecycles of [S8], so the first paint needs no running plugin. A `session` tree lasts until it is replaced, the plugin traps, or Parlo closes.
- A key holds at most one of each. The session tree is drawn over the stored one; setting a stored tree, or `none`, removes it. So a trap during "Try again" gives back the transcript.
- A message's tree is bound to the message's content at that moment, and is not drawn once that changes. Content means what the sender sent: the kind, the text or caption, and the identity of the media. Download state, the file's presence, delivery status and reactions do not change it.
- Menus never ask the plugin. The host looks up the exact key, then `*`, filtered by each item's `when`. An open menu is a snapshot. An item is `{ label, icon?, action, when? }` or a `Setting`: the host draws its check for that chat, and hides it while it is disabled or overridden.
- A bad tree keeps the last good one. Disabling a plugin removes its trees from the screen; an idle stop does not. After an update a plugin replaces its stored trees when it receives `ready`.

**Interactions.** A control carries `action`, an opaque string returned in `ui.action { anchor, key, action }`; `key` is the message or chat it was drawn for, never `*`.

**Components:** `Stack`, `Text` (spans with tone and weight; or WhatsApp markup with emoji and mentions), `Progress`, `Button`, `Setting { key }` (a declared setting in the host's own control). Props are semantic (`tone = neutral | accent | success | warning | danger`); no styling language.

**Rules the host keeps for every tree.** Selectable text is registered as headerless copy rows, in draw order, so copying across messages keeps its sender lines. Buttons and links in a message band are repeated in that message's menu. A tree is one Tab stop; Tab and arrows move inside it. Icons need a label. All text goes through the bidi helpers. A link in marked-up text shows its real address and opens on a click through Parlo's own path (`Action::OpenUrl`), with the same checks. On an album, bands attach to the first item.

### S8. Data

**One store.** A record is `(account?, owner: none | chat | message, key, value)`, the value JSON. `store.list { account?, owner?, prefix, after, limit }` is ordered by key, across owners when `owner` is absent, and across the app and every account in scope when `account` is absent; each record names both. `store.batch(ops)` puts and deletes atomically. `store.setting(key, chat?)` returns the effective value.

- Account records are host tables in the account's `archive.db`, written on the worker's connection; reads use one read-only connection per account, behind `authorize` and closed until `privacy_ready`. App records are one encrypted host database with one keyring entry. While the archive is locked, `store` answers `unavailable`.
- A write whose chat or message was removed is refused with `gone`, after resolving re-keyed chats, so a slow handler never restores content the user cleared.

**Lifecycles are the host's** and never depend on the plugin running:

| Event | The host |
|---|---|
| Message or chat deleted | removes its records and stored trees, and what legacy tables still hold of it |
| Chat cleared | the same for its messages and records, but the chat's settings stay, also those still in legacy tables: a cleared chat must not lose its switch, or later its guard, in silence |
| Privacy id merged into a number | re-keys them |
| Account unlinked or removed | cancels the plugin's calls for it, clears the account's host tables and every legacy table that still exists, closes its read-only connection, deletes `state/accounts/<account>/plugins/`; on removal, after `backend.shutdown()` and before `remove_dir_all` |
| Profile used by official ZapFast or an older Parlo in between | a marker in upstream's `meta` table, checked before any host table is used, is missing after an unlink there: the host wipes the account's host tables, never a legacy table (the marker is also missing on the first start with the host, where there is nothing to wipe); at open, after resolving re-keyed chats, it drops message records whose message is missing and chat records whose chat was removed (from phase 4 also tickets not newer than the chat's `removal_point`) |

**Settings** are declared, drawn and validated by the host, and stored as host records (app settings in the app database, chat settings in the account's archive), outside upstream's `Settings`: `key`, `label`, `description`, `type = bool | string | provider`, `default`, `scope = app | chat`, `when` (a chat setting's `chat-kinds`), `enabled-when = "<setting>"`, and `overrides = "chat"` on an app setting: each chat also has its own value; while the app's is on, the chat's shows on and is locked.

- They are the plugin's section on the Settings page; chat settings are drawn in the chat's info panel.
- A control disabled by `enabled-when` or locked by `overrides` names the setting that decides and links to it. A `provider` control with no provider, or with a key problem, says so and offers Settings > Providers. Picking a provider there is what lets the plugin use it.

### S9. Distribution and developer workflow

**Sources.** The development folder, and the official catalog of `drecchia/parlo-plugins`, its URL compiled in. From the freeze on, also a local folder or `.parlo-plugin` file, with a warning: pinned to its SHA-256, never a `parlo.*` id, no legacy adoption, no updates by itself, refused if its hash is in the `revoked` list.

**Catalog.** `parlo-catalog.json` lists per release: version, full commit, SHA-256, minimum API, the consent summary, and a `revoked` list the host honours. It is fetched when Settings > Plugins opens, and daily while a plugin from it is installed. Updates are shown and installed by the user's click; downgrades are refused.

**Compiled code.** The host compiles `plugin.wasm` itself and caches the result per content hash and exact Wasmtime version under the cache folder; it never loads a precompiled artifact from a package.

**For authors.** `drecchia/parlo-plugins` holds the SDK crate (`parlo-plugin`: bindings from the WIT, typed `async fn` handlers over `dispatch`, typed JSON with an `Unknown` case, component builders), a copy of the WIT and schemas checked against Parlo's by hash, and one template. The WIT, its doc comments and the schemas are the source of truth; the reference tables are generated from them. Build: `cargo build --release --target wasm32-wasip2`.

- `parlo plugin validate <dir>`: manifest, capabilities against the component's imports, schemas, translations.
- `parlo plugin test <dir>`, in every build: runs the built component in the **real host**, without a window, against a fixture account: events in; expected calls and trees out. It may enable the legacy table for an official id, never against a real profile.
- `parlo plugin dev <dir>`: load, reload on change, tail logs. Opens a synthetic profile in a developer build (feature `demo`) published beside each release; a release build requires `--profile real`. Reload keeps records and asks for consent only when something widens. A plugin in the development folder cannot adopt legacy data.
- `parlo plugin logs <id>`.

### S10. Starting values

Tuned by the phase that first uses them; none is part of the contract.

| What | Value | Phase |
|---|---|---|
| Idle stop | 5 minutes | 2 |
| Epoch tick, turn limit | 50 ms, 2 s | 2 |
| `ready` limit | 60 s | 2 |
| `event` and `ui.action` limit, waiting included; past it the instance ends and the others in flight are sent again (a click gets a toast). Long work goes on in a task, which has none | 10 minutes | 2 |
| Events: chats at once, queue | 8, 1,024 | 2 |
| Restart delays; failures that suspend a kind | 1 s, 5 s, 30 s; three deliveries in 10 minutes | 2 |
| Memory per instance; per call; handles; pending host calls | 64 MiB, globals and functions counted at 32 bytes each; 64 KiB, `store.batch` 1.25 MiB; 4,096; 64 | 2 |
| Core instances, memories, tables; nested components | 64 of each; 1,000 | 2 |
| Processor time | 30 s in hand, refilled at 25% of a core; past it the plugin is slowed, not ended | 2 |
| Log | 200 lines at once, then 20 a second, 4 KiB each; one line says how many were dropped | 2 |
| Records per account and plugin; per batch | 64 MiB; 500 records and 1 MiB | 2 |
| Message and chat trees; session trees per plugin | 64 nodes, 64 links and 32 KiB, counted after labels are filled in; 2,000, least recently used go first | 2 |
| Hook `timeout`: default, maximum; card shown after | 2 minutes, 10 minutes; 300 ms | 4 |
| Cold chats plugins may write to without a click, per account and day; open proposals per plugin and chat | 20; 3 | 5 |
| Pacing | the defaults of `send-pacing`: 3 sends a minute, 30 an hour, 200 a day; 15 s between two; nothing from 22:00 to 08:00 | 5 |
| Pacing limits: recommended, asks to confirm above, ceiling | a minute 3, 6, 10; an hour 30, 60, 120; a day 200, 400, 600; seconds between two sends 15, 8, 5 (lower is riskier) | 5 |
| Batch limits: recommended, asks to confirm above, ceiling | people who never had a message, a day 5, 10, 20; share of the quota two thirds, two thirds, nine tenths | 5b |
| Longest an answer may wait for its pace before it is parked | 10 minutes | 5 |
| Batch: deadline when none is given | the end of that day's sending hours | 5b |
| Queue items per plugin; notices per day, all plugins together | 500; 20 | 5b |
| Surfaces | 5,000 nodes, depth 64, 512 KiB | 4 |
| Change log | 7 days, 10,000 entries, 64 MiB of rows | 5 |
| Forward: silence before it gives up; the confirmation's credit | 10 s; 24 hours | 5 |
| Blobs records keep, per plugin | 512 MiB | 5 |
| `client-token` stays unique after the ticket ends | 7 days | 6 |

## Part II: Drafts

### D3. Legacy adoption (phase 3; outside the contract, only official plugins see it)

Draft, phase 3

**For:** every migration keeps the user's settings and data.

**Shape.** One closed table in the host, `src/plugins/legacy.rs`: official plugin id to exact settings keys, tables, triggers, meta keys, keyring entries and folders (the last column of [P1]), and for each old setting the declared setting that receives it. An entry joins the table in the phase that ships its plugin. A manifest cannot name any of them. When adoption ends the reading code goes; the names of old triggers and tables stay, and so does the tone guard conversion, for whoever updates late.

1. **Snapshot.** In `main::run`, outside demos, between `adopt_single_account` and `Settings::load_checked`: for each feature no longer compiled in, its keys are copied once from the raw `settings.json` and each account's file into a private file, written atomically, never overwritten. A feature counts as compiled in while its keys appear in the serialized `Settings::default()`; then its entry does nothing. Once the encrypted store opens, the host moves the snapshot into it, reads it back and deletes the file.
2. **Without the branch.** At every open, after the `meta` marker check, the host runs one transaction per feature. For tone guard (phase 4) it creates the ticket table if missing, copies each `parlo_tone_guard` row into a parked ticket under a new id (`interrupted` if it was still being checked), deletes those rows and drops the feature's old triggers. For the others it only drops the triggers. The copy is plain SQL, names only the columns every version of the table has, and parses nothing: a quote or mention that cannot be read is dropped when the card is drawn, never the text. Each carries a host finding, `stop`, "Held by the tone guard", answered by "Send anyway"; Send then runs the guards that are installed, as on any old card ([D4]). If any step fails, that feature rolls back whole, the archive opens as before, the plugin's page says so, its adoption is refused, and the next open tries again. Nothing is sent. It runs at every open because a downgrade recreates rows and triggers. Until adoption the host also applies the stored `message_history_days`, offers to install the plugin and says what is paused; Settings > Plugins lists unadopted data with Delete.
3. **Adoption.** Until `finish()`, `ready` is dispatched again at each start; the plugin returns from it and adopts in a task. `legacy.read(item, cursor)` hands over rows and files. The host writes every adopted setting and keyring entry where the table says, including rows that hold a setting (`auto_transcribe_chats` becomes a chat setting); none passes through the plugin. Adopted providers, origins, folders, switches and caps are listed in one confirmation.
4. **Finish.** `legacy.finish()` drops the feature's tables and meta keys and writes the `adopted` marker in one transaction per account, then deletes the old keyring entries, repeating at each start until they are gone. A table that a trigger or a compiled feature still uses stays, and the host drops it at the first open when nothing does. A candidate build ([P4]) deletes nothing: there `finish()` only writes the marker, and the old tables, meta keys and keyring entries go with the first `release` that ships without the branch. The feature's keyring entries have fixed names, so a copied profile shares them with the real one.

**Invariants:** a trigger never outlives the table it writes to; rows and their replacement change in one transaction; a failure leaves the archive as it was and never stops it from opening; no plugin names a core table or keyring entry.

**Open:** how long adoption stays before its reading code goes (phase 8 at the earliest).

### D4. Send pipeline, and what tone guard and translation need (phase 4)

Draft, phase 4

**For:** translation, tone guard; in phase 5, external tools; from phase 5b, any other plugin's check before a send.

A **ticket** is the host's record of one send; one composer Send is one ticket. The gate sits in `Worker::handle_command`, just before `match command`.

**Names.** `[[hooks]] stage, kinds, origins, when, on-error, timeout`, kind `hook`; stages `transform`, `guard`; verdicts `continue { text?, mentions? }`, `stop { reason?, restore: none | original | text }`, `park { reason }` for a `transform`; `findings [{ id, level: stop | warn | unchecked, text, source?: message, answer? }]` for a `guard`; `outbox.resolve(ticket, continue | stop)`, `outbox.withdraw(ticket)`, `outbox.restore(ticket, text)`; `ticket?` and `original?` (the text before a hook changed it) on `message.stored`; `messages.read`, `chats.get`; `llm.chat`, `llm.request` (`POST` only, on the `paths` in `llm:use`); `host.sleep`, `host.locale`; `store.set-setting`; `settings.changed`; `ui.toast`, `ui.open`, `ui.close`, `ui.refresh`, `ui.needed` for contributions with `on-demand`, `digest`; `ui.changed` and named input values; anchors `settings-band`, `composer-band { message, poll }`, `ticket-band`, `dialog`; components `Card`, `Collapsible`, `Input`, `Toggle`, `Choice`; menu items with submenus, checks and one text item; setting types `enum`, `integer`, `number`; `when` with `has-text`.

**Invariants, sends:**

1. **Nothing lost, nothing twice.** The ticket is written before the first hook. Killing the process at any step loses no text and sends none twice; the host never resends what may have left.
2. **No stuck chat.** Only a ticket being checked holds the chat's line, and it has a deadline. A parked one delays nothing. Every part ends: row inserted, upload failed or cancelled, edit settled.
3. **No guard skipped silently.** Order: `intercept` (only the user's sends), each `transform` in the user's order, then every `guard` side by side on the same final text; only a `transform` changes text. Whenever a hook cannot answer, a locked chat included, `on-error` (`pass` or `park`, or a setting that holds one) decides; in a locked chat the plugin is told nothing and the card appears only inside the open locked folder. A hook ended by something else's trap is called again.
4. **Nothing leaves by itself.** Only the user releases a ticket that guards parked or a plugin proposed. A `transform` may release the one it parked, but only in answer to the user's action on it. Alone, a plugin may only stop or withdraw its own. A reconnect, or a disabled or uninstalled plugin, never releases one; a batch part already released only waits for its pace ([D5b]).
5. **Nothing typed is dropped.** Restoring needs the open chat and an empty composer; otherwise the ticket parks. The host always draws a parked ticket, with Edit and Delete.
6. The blocked and read-only checks run before the hooks and again at sending, also for commands inside `Command::Plugin`. Upstream's send commands gain no field; an unwrapped one is the user's. A user's send that matches no hook, with nothing ahead of it in line, goes out exactly as today.
7. A hook never sees its own plugin's sends. `origins` is required, and the user can exempt a plugin's sends from a hook.

**Invariants, one check before sending:**

1. **One card per ticket, the host's**, with every finding, its plugin's name and a link to its source, the worst on top. Any finding parks the ticket, once. `ticket-band` is a plugin's section inside this card.
2. A guard returns findings, none meaning pass. `answer` is the label of the click that accepts one ("Send anyway", "I opened it and checked"); a `stop` without it can only be edited or deleted. Each `stop`, and each `unchecked` with an `answer`, needs its own click; Send accepts the warnings. A plugin answers nothing for the user: it may take back its own findings, or, in answer to the user's action, give a text back to the message box.
3. The card never takes the focus from the message box and has no default button. It is announced to a screen reader when it opens ("Not sent", and why), and has a key of its own. Until every guard answered or its `timeout` passed it offers only Edit and Delete; then the order is fixed.
4. **Not checked is said.** A guard says `unchecked` when it could not read something; the host says it for a guard that failed. A guard's own is always a finding. For a guard that failed, `on-error = park` makes it one; with `pass` the message goes, and a line above the message box says "Not checked by X since 10:12" while it lasts. Disabling a plugin with a guard says, in the same dialog, which checks stop.
5. **What goes is what was checked.** Edit makes a new ticket; a file that changed since is checked again; Send on a card older than the longest `timeout` runs them again: something new keeps the card open, an answered finding is not asked twice (the same guard and `id` is the same finding).
6. The ticket keeps which findings the user passed over, and when; `message.stored` tells each guard about its own. It cannot prove who: Parlo knows the account, not the person; from phase 5b it carries the declared operator.

**Invariants, UI:** a missing tree is asked for once per key and content, and once more on screen; `none` is remembered; a stale tree stays drawn until replaced; menus are never asked for. The host owns the text being typed; a new tree never loses a draft; an action delivers every named value; masked input exists only in a `secret` setting.

**Cancelling.** On a timeout or a user's cancel, the host answers that dispatch's pending calls with `cancelled` and refuses new ones; an instance with a task that will not end is recycled once nothing else is pending.

**Open:** kinds beyond `text`, `edit`, `media`; deadlines; whether a parked preview delays later texts; whether a preview and the findings on it can share one card, so the user stops once; what counts as near the screen; debounce, `reset` and focus of inputs.

### D5. Chat extensions, plugin sends, shared records (phase 5)

Draft, phase 5

**For:** external tools, cross-account forward, message history, voice autoplay (#55).

**Names.** `outbox.propose(chat, content, reply-to?)`, `outbox.send`, `outbox.status`, `message.status`, stage `intercept`, origin `plugin:<id>`; `http.fetch`; setting types `url`, `secret`, `list`; `chats.accounts`; `account.changed`, `ready { scope }`; the change log (`message.edited`, `message.revoked`); records with `blobs`, `if-absent`, `if-version`; `[[provides]] type`, `[[consumes]] type, optional`, `share`, `state` and `source` on a record, `store.list { type }`, `record.changed`; `quoted` on `message.stored`; `composer.get`, `composer.compare-and-set`; `schedule.set`, `schedule.cancel`, kind `schedule.due`; `media.play(message)` with capability `media:play`; `process.run`, `process.file`; `ui.copy`; anchors `timeline-band`, `chat-badge`, `composer.mention`, `forward.destination`; components `Badge`, `List`, `MessagePreview` (drawn, played and opened as in a bubble); `Text` spans with background and strikethrough; `when` with `mention`. Capabilities `messages:read { previous }`, `messages:propose`, `messages:send`, `composer:edit`, `net:http { origins, user-origins, lan }`, `process:exec { commands, env-override }`.

**Invariants, sends:** a plugin's send returns a ticket, not a message id; a plugin sees only the tickets it created or parked. Status tells a send that surely did not leave from one that may have left; only the first can be retried. Media says whether it goes as an image, video, audio or document. Sends are capped per plugin and account and per plugin and chat, counted from persisted tickets, editable, and can all be paused; consent states WhatsApp's ban risk. A confirmation in the host's Forward dialog credits exactly the messages and chats confirmed, once.

**Invariants, proposals.** A proposal is a ticket born parked. Only the user's click in the host's card releases it; the plugin can only withdraw it. The card shows the chat, the whole content and the plugin's name, and marks invisible characters. What is shown is what goes: a changed proposal is a new one. Edit moves the text to the message box; a proposal never fills the box by itself nor replaces what is typed. The card opens over the chat where the user asked for it; one nobody asked for waits in its own chat, whose row in the list says so. Hooks run after the click. There is no "send all": several at once is a batch, with its own review ([D5b]). Most plugins need only `messages:propose`; the automatic answer of external tools, cross-account forward (whose confirmation is the host's Forward dialog), the HTTP API, MCP and #53 need `messages:send`.

**Invariant, one ceiling per number.** Besides the caps per plugin, which stay for every chat, one ceiling per account limits how many different cold chats plugins write to in a day without a click. A chat is cold when nobody there wrote in the last 24 hours, by the archive and live messages only; in a group, only a reply to such a message is warm. Counted from persisted tickets, and editable by the user, with the ban risk stated.

**Invariants, one pace per number.** Pacing is the host's, never a plugin's: the `send-pacing` library, with one line and one ledger of sends per account, and settings only the user changes.

- The whole model (preparation, intervals, quotas, rest) holds every part of a batch and every HTTP API send. An automatic answer in a chat that is not cold, and a send a person is waiting for (MCP), neither prepare nor rest, but they enter the ledger, wait for its intervals and quotas, and go ahead of a batch, as HTTP API sends do. A batch never uses a whole quota: a share of each stays free for them ([S10]). An answer that would still wait too long is parked, never sent late.
- The user's own sends never wait and spend no quota; a proposal the user released and a forward confirmed in the host's dialog are the user's own. They only push the next paced send by the minimum interval.
- A send at an hour the user picked (#53) neither prepares nor rests, and one that cannot leave near that hour asks. Any other plugin send gets the whole model.
- The send is reserved in the ledger in the transaction that marks its ticket as sending, and a reservation is never given back.
- `outbox.status` says what a waiting send waits for and when it should go.
- Pacing lowers the rate. It does not prevent a ban, and the settings and the consent say so.

**Invariants, pacing settings.** One page of the host in Settings, per account. No plugin, HTTP or MCP call can read it as a permission or change it.

- **What it shows:** sending hours, sends a minute, an hour and a day, the time between two, breaks (meals and short ones) on or off, and from phase 5b the batch's share and people who never had a message. The finer values of the library (typing speed and the like) keep their defaults and stay out of the page; ones adopted from the HTTP API are kept, and those riskier than the defaults are listed there and go with "Back to recommended".
- **Sending hours by day.** Monday to Friday, Saturday and Sunday are each set to hours of their own, "closed" (nothing paced leaves that day) or "all day" (no limit by hour); until the user changes them, all three are the same. The library works out its window date by date already (`quiet_window` in `rest.rs`) but knows one pair of times: it gains the other two as optional fields, with a value of its own for a closed day, since equal times already mean "all day"; a settings file without them behaves as today, and both copies of the crate change together ([P4]).
- On a closed day, HTTP API sends wait for the next open one. A batch is not carried over: its default deadline is the end of that day's sending hours, and on a closed day the review says that nothing leaves unless the user picks a later deadline. The user's own sends and automatic answers follow no sending hours.
- **The hours shown are the hours used.** The library also keeps a night's sleep of its own, about 23:00 to 07:00 by default: the host places it inside the hours without sending, and the page shows the hours that result.
- **Three zones** ([S10]). Up to the recommended value, nothing is said. Above it, a line beside the field says how much above and that the risk of losing the number grows. Above the second value, the change needs a confirmation that names the number at risk. The ceiling cannot be passed. Setting a day to "all day", or leaving less than six hours of a night without sending, counts as above the second value; closing a day never warns; turning breaks off, as above the recommended one. One Save asks once, listing every value that needs it.
- **It says what a value does,** worked out by the library: "50 people take about 2 h 30". It never says "safe": the recommended values are Parlo's guess, and WhatsApp publishes none.
- Values that contradict each other (an hour below a minute, hours that leave no time awake) are not saved, and the page says which.
- A lower limit holds at once, also for a running batch. A higher one holds from the next send, never lets out a burst, and the review and the queue show the new time. "Back to recommended" is one click.
- **WhatsApp's own answer wins.** When it refuses a send for its rate, paced sends of that account stop, each limit riskier than its recommended value goes back to it, a safer one stays, and the page and the queue say why; only the user starts them again.
- Values adopted from the HTTP API ([D3]) above the ceiling are kept as they were, marked as above it, and can only go down. A managed profile ([D8]) can lower the ceiling.

**Invariants, change log:**

- One ordered log per account, written in the transaction of the change by `TEMP` triggers, so nothing stays behind for official ZapFast to fire; at least once, one at a time, `seq` as the idempotency key.
- It runs only while an enabled plugin with `previous` subscribes and its `when` holds: with the plugin's switch off, nothing is captured. It goes on while that kind is suspended, and stops when the user disables the plugin.
- `message.edited` is logged only when the text or caption changes; a content update that only moves a media path is not an edit.
- `Worker::revoke_here` hands the cached file to the entry before `drop_cached_media`.
- An entry that keeps failing is set aside, never blocks the rest, and does not suspend the kind. The log is bounded. Clearing or deleting a chat wipes its entries at once.

**Invariants, schedules:** the host keeps them across restarts. One missed while Parlo was closed, or its account offline, is delivered once when it can be, starts the instance, and says how late it is.

**Invariants, "Keep on this computer".** A host-owned switch on a chat or an account, offered when an account is linked. It wins over every grant, and plugins installed later obey it from their first start.

- A plugin with any exit (a provider that is not on this computer, `net:http`, `messages:send`, a command, a listener, a file outside its own folder) does not see that chat, exactly as with a locked one. A guard it blinds counts as one that cannot answer.
- Nor does it see a record, its own included, owned by that chat or whose source is in it. A record that names no chat, from a writer that can see a kept chat, reaches only readers with no exit.
- Exits are worked out at every call and delivery. Before a plugin that could see a kept chat gains one, or a reader of its records does, the host says what that means and asks; a no leaves things as they were, a yes restarts the instance and deletes its records that name no chat. Turning the switch on restarts the plugins with an exit and deletes their records, trees and queue items of that chat, but not its settings.
- What already left cannot be called back, and the switch says so. A writer that lies about where a record came from is the risk [S5] states.

**Invariants, exits:** an origin is granted only by what the user typed or confirmed in the host's control, and is checked on every redirect hop. A secret is a setting the plugin can never read, goes only to the origin it is bound to, and may be a whole URL; it has a keyring entry of its own per plugin, account and list item, removed with its owner. A path from `process.file` outlives the command. `process:exec` is shown as "can run programs with full access to your computer", with the resolved path; a changed path asks again; shells, interpreters and paths a plugin can write to are refused. Writing to the clipboard needs a gesture. Everything the host shows for a plugin (dialogs, notifications, timeline rows) carries its name.

**Invariants, playing by itself.** `media.play` adds a voice message to one queue, the host's, for every plugin and account, in order of arrival. Nothing overlaps: what the user plays, records or hears in a call comes first, and the queue waits. It works with the chat closed and the window hidden. It never marks the message as played nor the chat as read, since the contact would be told of something the user did not do. The host accepts only a message that just arrived from someone else, never one from history or a view-once one, and downloads it if needed. It shows what is playing, with the chat's name and a stop, has one pause for all of it, and is silent under the app lock and, from phase 5b, the curtain.

**Invariants, shared records.** Plugins work together through what they already know, never by calling each other. A shared record is a record of its writer that others may read.

- **Types** are `<publisher>.<name>` with a schema in the writer's package. `parlo.*` types are common ones (`parlo.transcript`, `parlo.receipt`, `parlo.mark`, `parlo.person`), reviewed in `drecchia/parlo-plugins`, so plugins of different makers meet there. A type gains only optional fields; a new meaning is a new name. The host refuses a record that does not match its schema.
- Only the writer changes or deletes its record. Two writers give two records, and the reader sees both. The host adds the writer, whether it is active, and the time; the writer says `state: read | doubt | unread` and the `source`, a message and, for sound, a stretch. `read` never means true.
- Every read is checked with the **reader's** permissions, scope and locked-chat switch, plus any capability the type names because its content came from it. A record whose source the reader may not see is not delivered.
- One with no chat or message (a price list, a list of people) reaches only a reader enabled for the whole account; one with no account, only a reader enabled for every account its writer is. If its writer may see locked chats, the reader needs that switch too.
- Consent names the pair: "May read the receipts that X found"; the writer's names the installed plugins that will use its records. The user can cut a pair.
- **A record is a claim.** It may add a finding, hold something or draw a stamp with its writer's name; the host never settles a ticket because of one.
- It lives and dies as any record ([S8]), and names no blob. `record.changed` leaves after the commit and may be lost, so a reader lists again on `ready`; equal values make no event, changes merge to the newest, a writer never hears its own, and deliveries per type are limited, so two plugins cannot feed each other without end. A plugin that starts sharing rewrites its records on `ready { updated }`. `parlo plugin test` accepts fixture records of any shared type, with their writer active or not.

**Invariants, UI:** a blob named in a session tree lives as long as the host keeps that tree, also after the instance stops; one that comes from a file is read in place; a stored tree names only assets and blobs a record keeps. No keystroke reaches a plugin: the host matches mentions in the whole draft and controls the typing indicator. Forward has one chat list, the host's; the host itself sends nothing; the dialog closes only once the plugin accepted, and a failed confirmation cannot send later. Timeline rows are placed by time, and their height counts in rows the list skips.

**Open:** the item fields of `forward.destination`, and of `composer.mention` (other triggers, inserted text, an item disabled with its reason); which files `ui.copy` may take; retention of kept blobs; the first common types; whether autoplay sounds in a muted or archived chat, and how long a message may wait in its queue.

### D5b. Working together (phase 5b)

Draft, phase 5b

**For:** the archive extension, and several plugins working in the same chats: ten plugins must not make ten lists, ten warnings and ten customer records.

**Names.** Anchors `queue-item`, `chat-panel`, `page` with its rail item; `source: { message, from?, to? }` on `Text`, `Button` and queue items; `{ name: chat }` in `Text`; `public` on a node; components `Image` (an asset or a blob, never an address; it needs a label) and `Table`, whose cells may carry `source` and `action`; `subject?` on a queue item; `operator` and `origin` on a record; `fresh` on `ui.set`, `ui.fresh(name, until)`; events `app.started`, `composer.active`, `chat.opened`, `chat.changed`; `outbox.batch(items, { title, until? })` with capability `messages:batch`; `chats.labels`, `chats.list { label }`, with capability `chats:labels`, whose consent says that your private labels are read; `focus.define(modes)`, `focus.enter(mode)`, event `focus.changed`, setting types `labels` and `chats`, of which a plugin learns only whether they are set, with capability `chats:focus`; `http.stream` (`http.fetch` with a streamed answer); `media.open` with the `blob` resource, also on a ticket's parts; `chats.get { members }`, `chats.list`, `chats.contact`; `llm.chat` with image and document parts, segments with times on `llm.transcribe`; `manage.set-archived`; `host.timezone`; `host.has("option:<name>")`. Capabilities `contacts:lookup`, `chats:manage`.

**Invariants, the queue.** One list, the host's, in the chat list's column. A plugin only says that an item exists: `ui.set("queue-item", { chat?, message?, id }, { title, reason, subject?, source?, due?, waiting-since?, notify?, actions })`, always stored; it goes with the chat or message it names, or with its plugin. The host draws one line per subject, with "+3" for the rest: the subject is the chat, unless the plugin names another (one request asked in three chats is one line, six deliveries in a route's group are six, a round of 15 quotes is one). A named subject belongs to its plugin. Pin, snooze and dismissal act on items, and a line stays while one item is left. Due first, then the longest waiting, with the reason. Lines never move while the user reads: new ones wait behind "3 new". Pin, snooze, filters and dismissal are the user's; a dismissed item stays away until its value changes, and stays under a "Done" filter with the time and the operator. `notify` gives one desktop notice, when the item appears or at `due`, without starting the plugin; past the limit notices are grouped, never dropped, and one for a `due` always comes, at once or, for an item of another mode, in the summary when that mode is entered. A plugin that is disabled, suspended or failing is named above the list. Items of locked chats appear only inside the open locked folder, give no notice and never count in an open line.

**Invariants, a batch.** A batch is a list of tickets born parked, each with its chat and its own text, that one ok releases.

- **The host draws the review.** It shows every recipient with the whole text and files, the findings of each, how many go, and when the last one should leave. Any line can be opened, edited or taken out. The ok releases exactly the lines shown; a changed text or list needs a new one. A plugin, a schedule or an event may prepare a batch, never release it.
- **One message per person, and a new one.** Nobody sees the others. It is not a WhatsApp forward, which stops at 5 chats, or at 1 for a message forwarded many times; content of that second kind is refused. A group counts as one recipient and starts out unticked.
- **Nothing changes a text after the ok.** A `transform` runs before the review, which shows its result, and never again.
- **Guards run twice:** before the ok, where a line with a `stop` stays out until it is answered, and right before each part leaves, where anything new takes that part out and parks it. A part being checked, the first time or again, does not hold its chat's line. The transaction that reserves a part checks once more that it was not stopped, is inside its deadline, and that its recipient has not written since the review was drawn.
- **It gives way.** Parts go through the pacing ([D5]), after the user's own sends and automatic answers. Whoever writes in the meantime leaves the batch. Stop is always on screen and holds everything not yet reserved.
- **It has a deadline.** Parts left at that time are parked, never sent the next day. The review says before the ok when the pace cannot meet it. After a restart or a reconnection the batch goes on, inside its deadline only.
- The ok counts as the click for the ceiling on cold chats ([D5]); the daily quota and the smaller limit for chats that never had a message still hold. Batches of one account wait in line, each one line in the queue ("9 of 22, until 10:40").

**Invariants, modes.** A mode is a part of the user's chats ("Work", "Personal"). A plugin declares the modes as data and may ask to enter one; the host decides what belongs and applies it, without calling a plugin.

- **One rule, asked everywhere.** One host function says whether a chat is in the current mode, beside the check for locked chats: the chat list and its narrow form, archived chats, label and filter chips, search of names and messages, starred messages, status updates, communities, the Calls page, every unread count (taskbar, tray and account switcher included), notices, toasts that name a chat, ringing, groups in common, the pickers of Forward and New chat, actions on many chats at once ("Mark all as read"), and what plugins show or sound (queue, notices, badges, autoplay). A test lists these places and fails when one shows or changes a chat of another mode.
- **What belongs.** A chat wearing a label of the mode, chosen by the user in the host's control. With labels of two modes it is in both. With no label of any mode, a new number included, it is in all of them and the host offers to classify it. Labels are kept per account; a mode covers every account, and a whole account can be given to one. What a plugin shows without naming a chat is in every mode, unless the plugin gives it one or the user gives one to the whole plugin.
- **Only the user moves a chat.** The host keeps each chat's modes as a chat setting ([S8]), changed when the user changes its labels or the mode's: clearing a chat, here or on the phone, drops its labels upstream and must not move it to every mode. At launch, a chat whose labels exist but no longer match its modes (official ZapFast changed them) is offered for classifying; one with no labels keeps its modes. Deleting a label a mode uses says first how many chats will then show in all of them. One plugin at a time declares modes; enabling a second asks the user which.
- **Exceptions** are the user's list, in the host's control: those chats show, notify and ring in every mode, under their own mute.
- **The current mode says nothing about the others:** no count, dot or hint that something came. On entering a mode the host shows one summary of what came meanwhile ("12 chats wrote, 2 missed calls"), never a burst of late notices. Locked chats and private accounts ([D7]) never count in it, nor in the offer to classify; under the curtain or the app lock it waits.
- **Nothing is lost or told.** Messages of another mode are stored and stay unread, nobody gets a receipt because of a mode, and an incoming call rings on the phone as before and is filed as missed here, never declined. Plugins go on working on every chat they may see: a mode changes what is seen and heard, not what is done.
- **A mode never hides the way out.** The host draws its name and the switch in the rail, and says in its own words that other chats are hidden, without a count. It works them with the plugin stopped, failing or suspended, and keeps the mode across a restart, also when an update no longer declares it, until the user picks another. Disabling or uninstalling the plugin shows every chat again.
- **A plugin enters a mode by itself only if the user allowed it** in the host's control; otherwise it asks. Each change the user did not make is shown, with the plugin's name and Undo. A mode chosen by hand stays until the user, or the next hour the user set, changes it. Search offers to look in every mode, on a click.
- **Changing it loses nothing.** A chat that leaves the screen keeps its draft, and what was playing from it stops; a call goes on. Notices already shown for chats of the old mode are taken back. A change the user did not make waits while they type, record, are in a call or have a dialog open. Opening a chat of another mode, by a link or an old notice, asks to switch.
- Tickets, proposals and batches of another mode wait in their chats and in the summary; a running batch keeps its Stop on screen in any mode, without title or names in another one.
- It is not a lock: whoever uses the computer can switch. It lives on this computer: the phone still notifies everything, and official ZapFast on the same profile shows every chat.

**Invariants, beside the chat.** `chat-panel` is one section per plugin in the existing info panel, folded and ordered by the user. A `source` opens the message, or plays that stretch, by the host alone; Esc returns to the same place with the draft kept. A `Table` has column headers, read with each cell, and a wide one scrolls inside its own frame; an empty cell says why ("missing", "not read", "does not apply"). Every anchor follows the app's text size and contrast; the queue is one Tab stop walked with the arrows.

**Invariants, the curtain.** It is the host's: one key, or a time without use, covers the window, its title, dialogs, notices, sound, speech and the accessibility tree. Names become initials, `{ name: chat }` included. Of a plugin only nodes marked `public` stay, so an author who forgets leaks nothing. A plugin can neither raise nor lift it. A second key shows the open chat alone. Lifting it, or showing that chat, asks for the app-lock password if the user chose so. It ships before any `page`.

**Invariants, shared state.** The host promises no agreement between computers: a team plugin's server decides who has a customer, and a guard asks it again before a send. `app.started` comes once per launch to a plugin that subscribes. `composer.active` says that a chat's draft started or stopped being empty, never what was typed. Past `until`, or if a `fresh` name was never renewed since Parlo started, the host fades its trees and writes "no news since 10:12", also with the plugin dead; it never says "free". A streamed answer has a limit on silence.

**Invariants, between computers.** Records stay on the computer that made them. One plugin, a **carrier**, takes the types the user picked to the company's other computers through a server the user typed, so the others need no server of their own; to the host it is an ordinary reader, writer and exit. What it writes there carries `origin`, the computer and operator it came from, and is a claim like any record. A record with an `origin` is never carried on, and one deleted where it was made is deleted elsewhere at the next contact. Its `source` opens only where that message exists, and elsewhere the record comes without it; between different numbers people are matched by phone number (`parlo.person`), never by chat id. When it has no contact, what it brought fades (`fresh`), and a reader says "not checked", never "none found".

**Invariant, the operator.** A name set on this computer, asked at launch or when the curtain lifts if the user wants. The host puts it on findings passed over, on dismissals and on records. It is a declaration, not a proof, and the document says so.

**Invariant, reading.** The host writes who read a document from the provider's address, not from the plugin's word: "sent to <host>", or "read by the server on this computer".

**Open:** a code per operator, for what only one person may confirm, such as releasing goods or money; letting one answer out of a kept chat on the user's click; an item that must be answered before it can be dismissed; a second order for the queue, by an amount the item carries; how a carrier declares types the user picks; the curtain's exact list; whether `page` may cover the whole window; keying a team server by chat while a privacy id is not merged yet on every computer; PDFs read inside a plugin (not tried); a list of people who asked not to receive batches; whether a batch may start at an hour the user picks; whether a mode may also leave out chats with no label, which would give quiet hours; whether a community follows its groups into a mode. A sequence that goes on by itself after one ok ("ask the next supplier if this one says no") has no draft.

### D6. Listeners, command line, calls, files (phase 6)

Draft, phase 6

**For:** HTTP API, MCP, call transcription, the recorder account (#59).

**Names.** `[[contributes.listeners]]`, `[[contributes.cli]]`, kinds `http`, `cli`, `serve.input`, `serve.respond`; `calls.audio`, `call.changed`, `calls.answer(call)`, `calls.leave(call)`; `files.pick`, `root`, `list`, `open`, `create` (with `append` and `flush`), `write-atomic`, `remove`, `open-external`, `reveal`, setting type `folder`; `media.create`; `messages.query`; `chats.lookup-phone`; `client-token`, `if-parked`, `outbox.retry`; `manage.mark-read`; `stopping`; `env`, `host.env`; anchor `call-band`; component `AudioPlayer`. Capabilities `calls:audio`, `calls:answer`, `files:folders`.

**Invariants, doors:**

- The host opens the listener from settings the user controls, at launch too, and starts the instance on a request; a plugin cannot turn one on. The host checks the token, `Host` and `Origin`, and strips the token. It listens on loopback unless the user typed another address and confirmed it. Public routes and extra origins are declared and shown at consent; `*` is refused; public routes skip the `Origin` check and hold no user data. Only the user waives the token, on loopback. An open request keeps the instance alive; when a client leaves, its streams close and its dispatch is cancelled ([D4]). `outbox.retry` keeps the message id.
- While an app lock is set, listeners and CLI runs are refused unless the user opted in on the host's page. Plugins with a listener or CLI entry never see locked chats.
- A CLI run takes the single-instance guard without raising a window, boots the accounts' backends, writes only the plugin's bytes to standard output, and starts the plugins that own hooks; a send that would park fails instead, since nobody can answer.

**Invariants, sound and files:** the audio tap is bounded and lossy, sits at call setup, never on the device callback, and is installed only while its setting is on; the host shows a recording notice when it is first enabled and a mark on the call strip while anyone listens. A crash loses at most a second of a recording. File paths never leave the folder the user granted, once links are resolved, nor reach Parlo's own folders or credential folders (`.ssh`, `.gnupg`, `.aws`, `.kube`, `.docker`). Only media and text types the host verified are opened, on a gesture; anything else is revealed.

**Invariants, answering by itself.** Off until the user, in the host's control, names one account and the numbers that may call it in. The host checks that list, not the plugin, an empty list answers nobody, and neither does an invitation that does not say who sent it. Only an invitation to a call among several people is answered this way, never a person calling one to one. The host joins with the microphone closed and the speaker silent, and a plugin can open neither. The recording mark is on. The transcript goes out as any plugin's send ([D5]), under its caps. Consent states the ban risk and that other people are recorded.

**Open:** for #59, tried before any code: whether adding a person to a one-to-one call on the phone reaches that person's linked device as an invitation it can answer, and whether it names who added them; and the clash with Parlo's one call at a time, which today declines a call to another account while one is up. SQL, only if the HTTP API plugin proves that `store.batch` is not enough; which types `open-external` verifies; relaying a CLI run into the running app.

### D7. Account policy (phase 7)

Draft, phase 7

**For:** guardian (#165). **Names:** `policy.request(account, { private, read-only })`, `policy.state`; capability `accounts:policy`; setting scope `account`.

**Invariants:** only the host's dialog activates a policy. Enabling the plugin asks about locked chats, so none is skipped in silence. `private` hides the account from the interface, notifications, search and every other plugin, and wipes other plugins' data for it. It ends only by removing the account and pairing it again; on an account already linked the dialog says so, says the local history is lost on the way out, and asks for the account's name typed and the app-lock password if one is set. It survives the plugin being disabled or removed. `read-only` makes the worker refuse sends, receipts and presence.

**Open:** what other plugins' app records may still say about a private account; speech in videos (whether `llm.transcribe` takes a video).

### D8. Open ecosystem (phase 8)

Draft, phase 8

**For:** other publishers, and whoever looks after many computers. **Names:** Git references, other catalogs, automatic updates, the managed profile.

**Invariants:** the catalog file is signed with an offline key, a backup key is compiled in, and an older catalog is refused. Another catalog's key is pinned when added. Automatic updates only from a signed catalog and only when nothing widens; never for `process:exec`, listeners or `accounts:policy`.

**Invariants, managed profile.** A file that names the plugins, versions, settings and widest permissions this computer accepts. It only narrows; it is honoured only from a folder that needs administrator rights; if it cannot be read, no plugin starts. No server, no telemetry. It limits Parlo, not the person: whoever holds a linked device has the whole history, so hiding a chat is a courtesy, not access control, and cutting a computer off means unlinking it from the phone.

**Open:** how the user learns that another catalog changed its key; whether Git installs show that a newer version exists.

## Part III: Plan

### P1. Feature mapping

The coverage checklist, not contract. A phase starts by walking its rows, behaviour by behaviour, against the branch's docs file and its draft; a behaviour no draft carries goes into the draft before code is written. Core remainder in every row: none, except the temporary adoption table ([D3]). Declared settings are used by every row and not repeated.

| Feature (phase) | Host API used | Legacy adopted |
|---|---|---|
| `feat/remote-transcription` (3) | `message.stored`; `media.ensure-local`; `llm.transcribe`; `store`; `message-band`, `message-menu`, `chat-menu`; an app setting with `overrides = "chat"`; shares `parlo.transcript` (from phase 5) | tables `transcriptions` (dropped only once external tools left), `auto_transcribe_chats`; settings `transcription_llm_provider`, `transcription_model`, `transcription_auto`, `transcription_migration`, `transcription_provider`, `transcription_base_url`; delete keyring `transcription-api-key` |
| `feat/translation` (4) | hook `transform` (text, edit, media), `park` for the preview, `original?`; `message-band` with `on-demand`, `ui.refresh` when the language changes; `messages.read`, `llm.chat`; `ticket-band`, `composer-band`; `message-menu`, `chat-menu` with `store.set-setting` | table `parlo_translations_v2`; triggers `parlo_delete_translations_v2`, `parlo_delete_translations`; settings `translation`; account settings `translation_chats`; delete keyring `translation-api-key` |
| `feat/tone-guard` (4) | hook `guard` (text, edit), `on-error` named by its setting; `findings`, `outbox.withdraw`, `outbox.restore` (the rewrite); `llm.request`, `llm.chat`; `ticket-band`, `composer-band`, `settings-band`, `chat-menu`, `dialog`; `ui.toast` | tables `parlo_tone_guard` (rows become parked tickets), `parlo_tone_guard_scenarios`; triggers `parlo_tone_guard_chat_gone`, `parlo_tone_guard_scenario_chat_gone`; settings `tone_guard`; account settings `tone_guard_chats`; delete keyring `tone-guard-api-key`, `tone-guard-rewrite-api-key` |
| `feat/external-tools` (5) | `forward.destination` (rows with a prompt); `messages.read`; `media.ensure-local`; `list` setting with secret URLs, `http.fetch` multipart; `process.run`, `process.file` (`orca`, `orca-ide`, override `ORCA_CLI_COMMAND`), `host.sleep`; `composer.mention`; hook `intercept` with `mention`; `message.stored`; `timeline-band`, `message-band`, `chat-menu`, `chat-badge`; `outbox.send` (auto reply); `composer.compare-and-set`; `ui.copy`; reads `parlo.transcript` (optional) | tables `tool_notes`, `tool_mention_tools`, `tool_orca_chats`, `tool_mention_chats`; settings `external_tools`, `tool_mentions` |
| `feat/cross-account-forward` (5) | `forward.destination` (one chip per other account); `chats.accounts`; `messages.read` (view-once included); `media.ensure-local`; `outbox.send`, `outbox.status`; `account.changed`; `ui.toast` | none |
| `feat/message-history` (5) | the change log (`previous`); records that keep blobs; stored `message-menu` per message, `message-band` (`Text` diff, `MessagePreview`), `dialog`; `schedule`, `store.list` for retention | tables `message_revisions`, `message_history_files` and the files they name; triggers `message_history_edit`, `message_history_revoke`, `message_history_follow`; meta keys `message_history`, `message_history_days`, `message_history_purged`; settings `message_history`, `message_history_days` |
| voice autoplay (5; #55; no code yet) | `message.stored`; a chat setting with `chat-menu`, `chat-badge`; `media.play` | none |
| work and personal modes (5b; no code yet) | `focus.define`, `focus.enter`, `focus.changed`; settings of type `labels` and `chats`; `schedule`, `host.timezone` (work hours). Classifying a chat is the host's | none |
| label batch (5b; no code yet) | `chats.labels`, `chats.list { label }`; `forward.destination` (a row per label); `outbox.batch`, `outbox.status`; `page`, `queue-item`. The labels are Parlo's own, kept on this computer | none |
| archive extension (5b; #28, #36, #3, #53; no code yet) | `schedule`; `host.timezone`; `manage.set-archived`; `chats.list` (the sweep at start); `chat.changed`, `message.stored`, `chat.opened`; `chat-menu` (inside the archive submenu), `chat-badge`, `dialog` (`Input` with date and time, `ui.changed`), `timeline-band`; `queue-item` with `due` and `notify` (the reminder); `outbox.send` for #53 | none |
| `feat/http-api` (6) | listener with public routes and a generated secret; `store.batch` (queue, reservations, unique keys); `media.create`; `outbox.send` with `client-token`, `status`, `retry`; `messages.query`; `schedule`; `account.changed`, `message.status`; the host's pacing ([D5]), which takes over its settings, profile, rest days and past sends; adoption raises its caps, and the account's ceiling, to at least the user's own limits, shown in the confirmation, and keeps it running under an app lock if it was on | tables `http_api_jobs`, `http_api_plans`, `http_api_sends`, `http_api_context_seen`; meta keys `http_api_pacing_profile`, `http_api_pacing_rest_seed`, `http_api_pacing_high_water`; settings `http_api`, `http_api_address`, `http_api_port`, `http_api_queue_limit`, `http_api_pacing`; keyring `http-api-token`; folder `http-api/` |
| `feat/mcp` (6) | listener with streamed responses; CLI entry `mcp`, alias `--mcp`; `env` `ZAPFAST_MCP_*`; `chats.accounts`, `list`, `contact`, `lookup-phone`; `messages.query`; `outbox.send`; `manage.mark-read` (receipts or not); `files.open` under folders the user or `ZAPFAST_MCP_FILE_ROOTS` named | settings `mcp_server`, `mcp_allow_write`, `mcp_address`, `mcp_port`, `mcp_require_token`; keyring `mcp-token` |
| `feat/call-transcription` (6) | `call.changed`; `calls.audio`; Opus in the plugin ([M18]); `folder` setting, `files.create`, `write-atomic`, `open-external`; `llm.transcribe`; `call-band`, `message-band` (call entries and their Calls page rows), `chat-menu`, `dialog` (`AudioPlayer`); `stopping` | table `call_transcriptions`; settings `call_transcription`; delete keyring `call-transcription-api-key`; the recordings folder stays where it is and is granted at adoption |
| recorder account (6; #59; no code yet) | `call.changed`, `calls.answer`, `calls.leave`; `calls.audio`, `files.create`, `llm.transcribe` as in call transcription; `outbox.send` (the transcript, to whoever added it) | none |
| guardian account (7; #165; no code yet) | `policy.request`; `settings-band` at account scope, `page`; `schedule`; `messages.query`; `media.ensure-local`, `llm.transcribe`, `llm.chat`, `llm.request` on its own account; `files` for the report, revealed in its folder | none |

LLM providers (Settings > Providers) stay in the host and are reached through `llm` and settings of type `provider`.

### P2. Accepted differences and open risks

- Remote transcription: the chat switch has one wording for people and groups, and the one-time notice after the #125 migration goes (phase 3).
- A text sent later can overtake one parked for preview; translation refuses that today (phase 4, open in [D4]).
- Until phase 6 the HTTP API branch still bypasses the gate, and hooks treat the MCP branch's `Command::SendText` as the user's; a parked one makes the tool call time out.
- An external tool's answer is no longer copied by itself when the message box is in use: `ui.copy` needs a gesture (phase 5).
- MCP file sending needs a folder, from Settings or `ZAPFAST_MCP_FILE_ROOTS`; without one it reaches none. The host's switch replaces `ZAPFAST_MCP_ALLOW_APP_LOCKED` (phase 6).
- `rmcp` on a wasm guest is unverified: the MCP plugin falls back to hand-written JSON-RPC 2.0 over `serve` (phase 6).
- Speech in videos (#165) is decided with guardian (phase 7).
- Tone guard: "Send anyway" takes two clicks, the answer and Send (phase 4).
- A message sent from the phone passes no check.
- Not covered, by choice: a second window with only the board (Parlo draws in one viewport; lock, focus, curtain and speech would each need a second path); tabs that filter a chat by case; quiet hours, which belong to Parlo itself, as do large text beyond today's zoom (it stops at 2.0, so body text at 28 points and small text at 23; 32 points are needed, with nothing smaller in grey and one thing at a time on screen), speech that reads a chat aloud well, the way back to the last draft, a rehearsed update, a tested backup, a list of what was exported and a board of the company's computers. Each is an issue of its own, large text and speech first.
- A team plugin needs a server of its maker or of the company; without contact it says so, and two people may still answer in the same second (phase 5b).
- Modes are asked in about thirty functions of upstream, one condition each, the places that ask about locked chats today. It is the widest insertion of the plan: each is a line of its own (`.filter(..)` or `&& ..`), never an edited one, and a test compares the functions that ask about locked chats with the list, so a new one fails after a rebase until someone decides (phase 5b).
- Modes do not reach the phone: silencing the other chats there would mean changing the mute of each one at every switch (phase 5b).
- After WhatsApp refuses a send for its rate, the HTTP API's queue waits for the user; today it retries by itself, up to five times (phase 6).
- Sending to many under one ok can cost the user their number: nobody outside WhatsApp knows its limits, and pacing only lowers the rate (phase 5b).
- At the default pace a batch is slow: 20 an hour, so 70 people take more than three hours (phase 5b).
- Until the HTTP API leaves its branch in phase 6, that branch keeps a ledger of its own. So a batch never adds to it, the host releases none, and holds the parts of a running one, while that branch's API is switched on, and says why.
- Out of scope: the phone as a remote earpiece for Parlo's calls (#61). It needs a mobile app, calls placed and answered from another device, and sound both ways over the network in real time; a plugin only listens to call audio.
- A plugin that holds a stream open is never idle; the Plugins page shows what each one uses (phase 5b).

### P3. Insertion points in upstream files

Everything else is in `src/plugins/`. Rows of phases 4 to 7 are drafts. Rows go through egui memory, not new fields of upstream's `View`. No two features may insert at the same place (FORK.md): the phase that writes an insertion records the unchanged upstream line that separates it from the branches' own, and `scripts/fork-sync.sh --stage trial` proves it. Each anchor ships, in its own phase, with a test that fails when it stops drawing. A `match` this adds on an upstream enum ends in an arm for later variants.

| File | Function | What | Phase |
|---|---|---|---|
| `src/lib.rs` | modules | `pub mod plugins;` | 2 |
| `src/main.rs` | `run` | `parlo plugin` commands | 2 |
| | `run` | legacy snapshot between `adopt_single_account` and `Settings::load_checked` | 3 |
| | `run` | the alias lookup and the branch to the headless runner | 6 |
| `src/model.rs` | `Action`, `Dialog`, `Page` | `Plugin(..)` variants (2, 4, 5b) and the matches that list every `Dialog` or `Page` (`src/ui/chats.rs` `tab_title`, `src/ui/keys.rs` `find_action`) | 2, 4, 5b |
| `src/backend.rs` | `Command`, `Event` | `Plugin(..)` variants | 2 |
| | `SendTurn` | carries the ticket | 4 |
| `src/backend/worker.rs` | `run` | field `plugins: plugins::Gate`, its init, a tick arm | 2 |
| | `handle_command` | the `Command::Plugin` arm (2); the gate, after the blocked and read-only checks and before `match command` (4) | 2, 4 |
| | `emit`, `open_batch` | event tap after the privacy gate; release after the outermost commit | 2 |
| | `on_logged_out` | data wipe | 2 |
| | `archive_message`, `send_text`, `send_files`, `send_pasted_image`, `store_and_send`, `edit_text`, `edit_settled` | the ticket travels with the send; each part ends in its row's transaction, an edit when it settles | 4 |
| | `revoke_here` | hands the cached file to the log before `drop_cached_media` | 5 |
| `src/archive.rs` | `prepare`, `clear`, `purge_chat_rows`, the privacy-id merge | host tables and the `meta` marker, wipes and re-keys (2); dropping old triggers (3); temporary triggers (5) | 2, 3, 5 |
| `src/app.rs` | field and init, `handle_events`, `apply`, `background_frame`, `next_clock_deadline`, `shutdown`, `finish_removed` | one call each | 2 |
| | `send_pending` | hands one composer Send over as a group | 4 |
| `src/account.rs` | `Account` | field `plugins: plugins::AccountState` | 2 |
| `src/ui/conversation.rs` | `bubble_frame`, `context_menu` | `message-band`, `message-menu` | 2 |
| | `composer` | `composer-band`, `ticket-band` | 4 |
| | `mention_picker`, the typing note, the `@` trigger | `composer.mention` | 5 |
| | `messages`, `header` | `timeline-band`; `chat-badge` | 5 |
| `src/ui/chats.rs` | `context_menu`, `row_ltr` | `chat-menu` (2), `chat-badge` (5) | 2, 5 |
| `src/ui/settings.rs`, `src/ui/info.rs` | `show` | declared settings, in the way `llm_providers::with_section` does (2); `settings-band` (4) | 2, 4 |
| `src/ui/mod.rs`, `src/ui/rail.rs`, `src/ui/info.rs` | the list column; `show`; the info panel | the queue; `page` and its rail item; `chat-panel` | 5b |
| `src/ui/mod.rs`, `src/ui/keys.rs`, `src/notify.rs` | `show`, the shortcuts, the notices | the curtain | 5b |
| `src/app.rs`, `src/account.rs`, `src/app/calls.rs`, `src/ui/chats.rs`, `src/ui/rail.rs`, `src/ui/calls.rs`, `src/ui/updates.rs`, `src/ui/communities.rs`, `src/ui/info.rs`, `src/ui/dialogs.rs` | where a chat is listed, counted, searched, announced, rung or changed with others (`visible_chat_indices`, `archived_unread`, `archived_count`, `unread_chats`, `unread_chat_count`, `all_unread_rows`, `label_unread`, `chats_to_mark_read`, `chat_notifiable`, `call_notification_eligible`, `call_is_visible`, `starred_list`, `new_call_list` and the like) | `plugins::focus::shows(chat)`, beside the check for locked chats; the mode and its switch in the rail | 5b |
| `src/ui/dialogs.rs` | `show`; `forward`, `forward_footer` | `dialog` (4); `forward.destination` (5) | 4, 5 |
| `src/ui/polls.rs` | `create` | `composer-band` for a poll | 4 |
| `src/calls.rs` | `Call::place`, `join_link`, `place_group`, `answer` | `plugins::audio::tap(..)` | 6 |
| `src/app.rs` | `tick_audio` | the autoplay queue, once nothing else plays | 5 |
| `src/app/calls.rs` | `handle_call_update` | answering for the recorder account | 6 |
| `src/backend/worker/calls.rs` | `emit_call`, `file_finished_call` | call events and the entry's ref | 6 |
| `src/ui/call.rs`, `src/ui/calls.rs` | `show`, `strip`, `history_row_ltr` | `call-band`, the recording mark, `message-band` on Calls rows | 6 |
| `src/ui/rail.rs`, `src/ui/mod.rs`, `src/ui/accounts.rs` | `show` after the lock check, `main_view`, `login_choices` | `private` accounts, account settings | 7 |
| notifications, search | their entry points | `private` accounts | 7 |
| `Cargo.toml` | `[target.'cfg(all())'.dependencies]` at the end of the file | Wasmtime crates | 2 |
| `src/ui/settings.rs` | `sections`, in the way `llm_providers::with_section` does | the pacing page | 5 |
| `Cargo.toml` | `[workspace]` and the dependency, as `feat/http-api` has them | `crates/send-pacing`, the same copy as `feat/http-api` | 5 |
| `assets/fork-i18n/plugins.POTFILES` | new file | host strings | 2 |

No field is added to upstream's `Settings`, and `build.rs` is not touched. Precedents: `origin/feat/call-transcription:src/call_transcription/recorder.rs` (`tap`) and `origin/feat/mcp:src/main.rs` (`run_mcp`).

### P4. Phases

| Phase | Host | Plugins, and what else ships |
|---|---|---|
| 1 | this document and the spike | none |
| 2 | Part I except the catalog, in four slices (below) | the plugins repository with SDK, one template and a sample plugin; the developer build |
| 3 | [D3]; the official catalog, install and update by click; the freeze at `0.1.0` | pilot: remote transcription. A fixup makes `feat/external-tools` also read the plugin's transcripts |
| 4 | [D4] | tone guard and translation, in the same release: apart, one of them would check or translate the wrong text |
| 5 | [D5]. First, `feat/plugin-host` takes the same copy of `crates/send-pacing`, with the same manifest lines at the same place, byte for byte, so git keeps one. Until `feat/http-api` leaves, a change to the crate goes into both | external tools, cross-account forward, message history, voice autoplay; external tools reads the transcripts the pilot shares, the first proof of shared records |
| 5b | [D5b], the queue and the rule of modes first, since every later surface asks it | the modes; archive extension (its reminders are queue items); a receipt reader and, by another author, a collection list: a receipt read by one adds a finding to the other's send, and neither names the other; then the label batch; then the carrier, between two computers. The receipt reader starts by trying to read scanned PDFs inside a plugin, before anyone promises it. No branch waits for this phase, so it comes after 5 |
| 6 | [D6] | HTTP API, MCP, call transcription; then the recorder account, if its open questions allow it |
| 7 | [D7] | guardian |
| 8 | [D8]; the adoption table may go ([D3]) | the authoring guide |

**Phase 2 in slices.** Each is a working whole, starts by rebasing `dev/plugin-host` onto `origin/fork-base`, brings its drawing tests, and ends with `--stage trial`.

1. **Thread:** development folder, manifest, consent with scope, `authorize` including locked chats, [S4] (turn limit, traps, restart, failures per kind, limiter), `ready`, `host`, `message-menu`, `ui.action`, `parlo plugin test`, minimal SDK and template. Done when the menu item appears right after enabling, its click reaches the plugin, and neither happens in a locked chat.
2. **Data:** host tables and marker, `store`, lifecycles, events after commit, `message.stored`, `message-band`. Done when a stored band paints after a restart with no instance running, and goes when its chat is cleared or the account is unlinked, also by official ZapFast.
3. **The pilot's needs:** declared settings with `description` and `overrides`, `provider`, `chat-menu` with a `Setting` item, translated text, `media.ensure-local`, `llm.transcribe`. Done when the pilot's first version transcribes one voice message on request.
4. **Hardening and authors:** Resume and the plugin's page, version skew ([M14]'s fixtures in the host's tests), fuzz targets, `validate|dev|logs`, the developer build. Done when someone who did not work on the host builds the sample from the template with Part I alone, a plugin suspended for three traps resumes from its page, and a plugin built against a newer API runs on this host.

**The host is a feature branch, not part of `fork-base`:** no other branch needs it, and a conflict in the base stops the whole sync chain while one in a feature does not. Phase 2 is built on `dev/plugin-host`, over `fork-base`. Once accepted it is pushed as `feat/plugin-host`, one commit over `fork-base`, and a pull request into `fork-base` adds it, last, to `FEATURES`, FORK.md's table and its Risk section. Later changes are `fixup!` pull requests into it. No branch depends on it.

**This document moves with it.** At the start of phase 2 a `fixup!` pull request deletes `docs/PLUGINS.md` from `fork-base`, and slice 1 adds it on `dev/plugin-host`, in that order (the reverse stops on a modify and delete conflict). If the phase 1 pull request is still open, it is closed instead, and slice 1 adds the file. Then the contract, the WIT and the schemas change in one pull request, and the base is not rewritten for each.

**Coexistence.** A build has the branch or permits its plugin, never both: the host refuses a plugin whose feature is compiled in, except from the development folder, where adoption is off. **Parity** is proven on a candidate build: a release build of `fork-base` merged with every branch in `FEATURES` except the one migrating. On a copy of a profile that used the branch, opened without network and with the real Parlo closed, a person installs the plugin from Settings and keeps their settings and data; live messages are tried on a test number linked to that build, since two copies of one linked session would spoil each other's keys. Only then does the branch leave `FEATURES`.

**What the host costs the rebase** is not measured yet. On 2026-12-28 the nine branches changed upstream's files in 406 places (`git diff -U0 --diff-filter=M origin/fork-base...<branch> | grep -c '^@@'`; remote transcription 69) and the base in 69. At the end of phases 2 and 3 the same count is taken for the host, with the conflicts it had in the syncs since it began, and the owner sees both before approving phase 3. Starting budget: 150 places for the host with every phase in. A phase that would pass it stops and asks.

**Acceptance that later phases already owe.** Phase 4: killing the process after the ticket write, the verdict, the release, the row insert and the network call loses no text and sends none twice; under SQLCipher, killing it at each step of the tone guard conversion leaves, after the next start, exactly one parked ticket per old row, no old trigger, and nothing sent. Phase 5: no value above the ceiling can be saved from the page or a hand-edited file, except one adopted ([D3]); one above the second value is not saved without the confirmation; with sending hours from 06:00 to 20:00, a send can leave at 06:00; with Sunday closed, an HTTP API send queued on Saturday night leaves on Monday, across a daylight saving change too; a refusal never raises a limit; lowering a limit holds the very next send; a rate refusal from WhatsApp stops the paced sends and none leaves until the user says so. Phase 5b: killing the process at any point of a batch sends no part twice and none after its deadline; Stop pressed between two parts lets no other leave; a message from a recipient takes that part out; with a translation on, what leaves is what the review showed; and an automatic answer still finds room in the hour of a full batch. With "Work" on, a message and a call in an archived and in an unarchived "Personal" chat change nothing on screen, make no sound and move no count, and both are in the summary after the switch; the same in an exception and in a chat with no label do; "Mark all as read" leaves the "Personal" chats unread; a "Personal" chat cleared here or on the phone stays out of "Work"; killing or disabling the plugin never leaves a chat without a way to reach it. Every phase: each invariant of its draft has a named test.

**End state.** `FEATURES=(feat/plugin-host)`; `release` is the base plus that branch; a new feature is a plugin in `drecchia/parlo-plugins`, not a branch. Until the pilot reaches parity new features still start as branches; after that, plugins only. Archive extension, guardian, voice autoplay, the recorder account, the label batch and the modes wait for their phases and are never branches.

[S1]: #s1-model-and-architecture
[S4]: #s4-runtime-lifecycle-isolation
[S5]: #s5-threat-model-capabilities-and-consent
[S6]: #s6-host-api-and-versions
[S7]: #s7-ui
[S8]: #s8-data
[S10]: #s10-starting-values
[D3]: #d3-legacy-adoption-phase-3-outside-the-contract-only-official-plugins-see-it
[D4]: #d4-send-pipeline-and-what-tone-guard-and-translation-need-phase-4
[D5]: #d5-chat-extensions-plugin-sends-shared-records-phase-5
[D5b]: #d5b-working-together-phase-5b
[D6]: #d6-listeners-command-line-calls-files-phase-6
[D7]: #d7-account-policy-phase-7
[D8]: #d8-open-ecosystem-phase-8
[P1]: #p1-feature-mapping
[P4]: #p4-phases
[M14]: #runtime-spike
[M18]: #runtime-spike
