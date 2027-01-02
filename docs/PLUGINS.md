# Parlo plugins

- [Status and goals](#status-and-goals)
- [Decisions](#decisions)
- [Runtime spike](#runtime-spike)
- [Spec](#spec)
- [Part I: Contract](#part-i-contract)
- [Part II: Drafts](#part-ii-drafts)
- [Part III: Plan](#part-iii-plan)

## Status and goals

This is the contract between Parlo and its plugins ([#166](https://github.com/drecchia/parlo/issues/166)), and the plan it is built by. To write a plugin, start with [`plugins/README.md`](../plugins/README.md).

| What | Where | State |
|---|---|---|
| The kit: SDK, WIT, template, sample, scripts, skills, this document | `fork-base` | built; the API is `0.1.0`, and its kernel is frozen ([S6]). The drafts still change |
| The host inside Parlo | `feat/plugin-host` | Part I, and [D4] as [`docs/specs/phase-4.md`](specs/phase-4.md) has it, and phases 5 and 6 of [`docs/specs/phase-5-6.md`](specs/phase-5-6.md), with draft revisions, are built |
| Transcription, translation, tone guard, message history, cross-account forward, external tools, HTTP API, MCP server, call transcription | [`drecchia/parlo-plugins`](https://github.com/drecchia/parlo-plugins) | they took the place of the built-in features, after the owner tried them on a copy of his profile and on live messages ([P4]) |
| Plugins from a GitHub repository ([S5], [S9]) | `feat/plugin-host`, `package.py` | built; tried only against a local server, not yet against the real GitHub |
| Repositories of many plugins, and the official one, [`drecchia/parlo-plugins`](https://github.com/drecchia/parlo-plugins) ([S9]) | `feat/plugin-host` | built; tried only against a local server. Parlo has the keys of the official one, and offers nothing from it until its index is signed |
| Everything else in Part II | nowhere | drafts: no Parlo offers it. Of [D6] those are `calls.answer`, `calls.leave`, `outbox.retry`, `files.remove`, `files.reveal` and `stopping` |

The goals:

- Every feature of the fork lives entirely in a plugin, with no feature-specific code left in the core.
- The plugin system is powerful and flexible enough for today's features and future ones.
- A plugin is developed and built apart from Parlo's own code, by anyone, and plugged in at run time.

## Decisions

| Topic | Decision |
|---|---|
| Runtime | WebAssembly components (Wasmtime + WIT) only. No native or compiled-in plugin tier. Plugins are never compiled with the core |
| Language | Rust first, through the SDK; any language that targets the component model later |
| Where plugins live | In `drecchia/parlo`. The kit (SDK, WIT, template, sample, scripts, skills, this document) is on `fork-base`; the official plugins are in `drecchia/parlo-plugins`, a folder each. Someone else's plugin lives wherever its author wants |
| How plugins reach the user | The official ones come from the official repository, off until the user allows them. A build of Parlo can also carry plugins inside its executable; today's carries none. Any other is installed from a file, or from a repository on GitHub that the user added on the Plugins page ([S9]). |
| Updates by themselves | Only what comes inside a newer Parlo, and none does today. One from a repository, the official one too, signed or not, is updated only by the user's click: Parlo looks once a day and says so quietly, with a number on the Plugins button of the rail |
| LLM providers | Stay a host service (fork-base `llm_providers`), exposed to plugins as the `llm` interface. Keys never reach a plugin |
| Sends made by plugins | Pass through the send hooks by default. The gate sits in the worker, every send carries its origin, and a hook is told when a plugin makes one. Planned, not built: each hook covers only the origins it declares, and the user can exempt a plugin |
| Automation | Allowed under the fork's rule (`origin/fork-base:AGENTS.md`), in the fork only: MCP, the HTTP API, external tools' exports and automatic answers, the follow-up of #53, and the recorder account (#59) as a draft. Off by default, with the ban risk stated at consent |
| Sending to many | Allowed, in the fork only: one ok for a reviewed batch, for example everyone with a label. Its messages go through the pacing the HTTP API uses today, which moves from that feature into the host; that is ticked on every new batch, and the user may untick it after a warning that WhatsApp can ban the number. The user sets the sending hours (Monday to Friday, Saturday and Sunday apart) and the limits in Settings, warned above the recommended values and stopped at a ceiling |
| Pace of the HTTP API | The host's switch "Control the pace" on the HTTP API plugin's page, on by default and staying as the user left it, until WhatsApp refuses a send for its rate, which turns it on again. Off takes a confirmation that names the numbers and the risk of a ban, and holds for the HTTP API's sends only ([D6]) |
| Work and personal modes | A plugin, in phase 5b, over a rule the host applies everywhere. A chat with no label of any mode shows in all of them; a list of exceptions always gets through; the current mode says nothing about the others |
| Voice autoplay (#55) | A plugin, in phase 5 |
| Web pages inside Parlo | None. Parlo draws a plugin's page; a link opens the full site in the browser |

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

- **Part I, Contract ([S1] to [S10]):** what phases 2 and 3 build. Only names the pilot (transcription) uses, plus what cannot be added later without breaking a plugin.
- **Part II, Drafts ([D3] to [D8]), one per phase:** what each phase is for, the names it is expected to add, the invariants that must hold, and the open questions. The exact shapes of phases 4 to 6 are in [`docs/specs/`](specs/), which is newer where the two differ. The phase that builds a draft may change its names, shapes and numbers freely. Removing or weakening an invariant needs the owner's approval, like a change to the contract.
- **Part III, Plan ([P1] to [P4]):** the feature mapping, the accepted differences, the insertion points and the phases.

A name enters the contract when a shipped plugin uses it: the pilot for `0.1.0`, then the plugins whose parity closes each phase. A name that no row of [P1] uses is not listed, not even as a draft. An idea nobody has designed yet is written as **To design**, in words and without names.

## Part I: Contract

### S1. Model and architecture

A plugin **declares** a manifest, **observes** events, **calls** host functions, **keeps** records and **draws** trees at anchors; from phase 4 it also **decides** on hooks, and from phase 6 it **serves** requests (HTTP, the command line).

Code: module `plugins` (`src/plugins/`), on the branch `feat/plugin-host` ([P4]), in four parts that do not depend on each other's internals:

- `plugins::Host`: process-wide, owned by `App`. Owns the Wasmtime `Engine`, the instances and `authorize`. Depends on neither `App` nor egui, so `parlo plugin test` and, later, the headless mode reuse it.
- `plugins::Gate`: one per account `Worker`. Taps `Worker::emit` after the `privacy_ready` gate (events) and serves writes from the host (`Command::Plugin(Call { op, reply: oneshot })`, never echoed to the window). From phase 4 it also sees every `Command` in `Worker::handle_command`.
- `plugins::data`: the host tables and every lifecycle rule of [S8].
- `plugins::ui`: draws trees at the anchors and turns interactions into `Action::Plugin`. Trees are parsed and validated on the plugin threads, never inside a frame.

Plugin code never runs on the interface thread nor on a worker's loop. Instances run on a dedicated tokio runtime (threads named `parlo-plugins`), one instance per plugin per process.

With no plugin turned on the host starts no instance and opens no socket. With none that a repository has newer versions of ([S9]) it makes no request of its own.

### S2. Fixed now because later phases depend on it

Each row has a test in phase 2 or 3, except the hook half of row 3, which waits for phase 4. Since `0.1.0` the names of [S6] are fixed too; the drafts move by the rule at the top.

1. The world exports only `dispatch(kind, call)`, JSON both ways; a new kind never adds an export. A repeated delivery keeps its `id` and raises `attempt`.
2. Functions are WIT; anything that grows is data ([S6]): every function takes its options and returns its result as data, so one that exists grows by fields; bytes that flow are a `stream` in the signature from the start, or a new function. New functions come in draft packages. One host serves every plugin of its 0.1, whichever patch the plugin was built with, and links what it lacks as traps. Each draft interface is a package of its own.
3. Each kind has its own lane, limit and failure count. Hooks will never queue behind events nor be suspended by another kind's failures.
4. A worker never waits for a plugin: the answer comes back as another command.
5. The worker's connection is the only writer of an account's archive. A `store` write is acknowledged, and an event leaves, only after the worker's outermost batch commits; events also wait for `privacy_ready`.
6. `authorize(plugin, capability, account, chat?)` stands before every call, delivery, record and stored tree. The grant, the enable scope, locked chats, the account policy ("none" until phase 7) and the app lock are inputs from the first version. A refusal is a typed error, never a missing import.
7. Every record, stored tree and blob names its plugin, its account and, where it has one, its chat or message. One module does every wipe and re-key, and later tables join it. A chat is gone when its removal was recorded (`Worker::removed_outright`), never only because its row is missing: a chat with neither is new.
8. The host keeps the trees and never waits for a plugin to draw. It looks up the exact key, then `*`. `action` is an opaque string returned as is; there are no node ids.
9. An unknown component is a placeholder; an unknown field is ignored; text is translated when drawn; layout is start and end.
10. Unknown manifest entries are refused; only a contribution, event, hook or `[[consumes]]` may be `optional`, and the last one has to be. Consent is computed from the whole manifest and stored with a fingerprint.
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
| `id` | `<publisher>.<name>`, segments `[a-z0-9-]+`; `parlo.*` is accepted only from the plugins that come with Parlo or the development folder |
| `name`, `version` (semver), `description`, `license`, `authors`, `homepage`, `repository`, `icon` | identity |
| `api` | API version ([S6]) |
| `[[capabilities]] kind` | [S5]; only what no other block implies |
| `[[events]] event, when` | [S6] |
| `[[settings]]` | [S8] |
| `[[contributes.<anchor>]] id, when` | [S7]; entries of several plugins follow the plugin id |

`optional = true` on a contribution or event: a host that does not know it skips it instead of refusing the manifest, and `host.has` says so. A `[[consumes]]` without it is refused: Parlo does not check that another plugin provides the type, so its reader has to do without ([D5c]).

One `when` grammar serves everything, evaluated by the host, so a plugin is not started for what it does not want: `{ setting, kinds, from-me, chat-kinds }`, all present conditions must hold; no other operator. Drafts add `has-text` ([S7]) and `mention` ([D5]). `chat-kinds` are `direct`, `group`, `broadcast`, `channel`. `setting` holds when a boolean setting is true, or when one of another type has a value; the narrowest scope with a value wins, unless `overrides` applies ([S8]).

### S4. Runtime, lifecycle, isolation

**States.** Discovered, validated, awaiting consent, enabled, disabled, uninstalled. The user picks the enable scope per plugin: every account, chosen accounts, or chosen chats. Nothing outside it is delivered, and calls outside it are refused.

**Instances start on demand.** Any delivery starts the instance. It stops when idle: no live task for a while ([S10]).

**Kinds.** `dispatch` carries `id`, `account?`, `attempt` and `payload`; the SDK turns kinds into typed `async fn` handlers.

| Kind | Order | When the instance dies |
|---|---|---|
| `ready { reason: enabled \| updated \| restarted }` | before anything else, after enabling and after an update; `restarted`: after a trap, once the restart delay passes, and at each start while the plugin has old rows left to file, so a plugin resumes the work it kept in records. Until it is handled, a text with a name (`@name`) in it waits for a hook with `mention`: the names are in the tree that `ready` publishes. So does one sent while the plugin has a change of its own app settings in hand; when it answers with an error, it gets another `ready`. The moment to publish trees and adopt data; long work goes on in a task | sent again once, then at the next launch and on Resume until a handler succeeds |
| `event` | serial per (account, chat), several chats at once. The queue is the host's and bounded; the oldest is dropped, with a line in the plugin's log | the queue stays; the deliveries in flight are sent again once, one at a time; only one that traps while alone is dropped, with a line in the log, and counts as a failure |
| `ui.action` | serial per (anchor, key), its own lane, never dropped | not replayed; the host shows a toast |

An event or a click whose handler answers with an error is not tried again either, retryable or not: its code goes to the plugin's log. For a click the host also shows a toast, so a handler that already told the user what went wrong answers without an error. Only `ready` is tried again.

So a trap loses only the event that keeps causing it. A plugin checks its records first, since the same delivery, or work resumed by `restarted`, may come twice. What Parlo itself had queued when it is killed is lost, as in the pilot's branch today.

**Turn limit.** A turn is the time between entering and leaving guest code, tracked with Wasmtime's call hook. Every epoch tick yields the thread; a turn over the limit traps. Waiting never counts. The ticker stops while no guest runs.

**Failures.** A trap, a turn over the limit or a memory-limit hit ends the instance and everything in flight in it; it restarts after a growing delay. Failures are counted per kind, one per delivery however often it was tried; too many in a short time suspend that kind, not the plugin, with a toast and a log line. Events that arrive meanwhile are not queued; the log says how many. A suspension ends when the user presses Resume on the plugin's page, the plugin is updated, or Parlo restarts.

**Limits.** One limiter per instance sums linear memories, tables and the bytes the host holds in RAM for it. An excess on the host's side answers `too-large` and does not end the instance. Blobs are backed by files and do not count.

**WASI.** 0.2, linked only so that std works: clocks, random, standard error to the plugin's log, closed stdin; the rest that std imports is linked empty. Every host function that can wait is `async func`.

**When Parlo itself crashes.** A plugin whose code was running at that moment does not run until the user presses "Try again". Its switch still shows on: what its guard covers waits, or leaves where the user allowed that. Two early ends in a row with no plugin to blame give one start without plugins, and the Plugins page says so. `PARLO_SAFE_MODE` asks for the same.

**Wasmtime.** Each Parlo release takes the current Wasmtime, until an LTS lists component async as Tier 1. A sandbox-escape advisory triggers a release.

**Update.** An update that asks for a new or wider permission goes back to consent; the old version keeps running until the user accepts. **Uninstall** asks whether to delete the plugin's data. **Logs** are per plugin, `logs/plugins/<id>.log`; the host redacts JIDs and digit runs of seven or more; plugins must not log message contents or phone numbers.

### S5. Threat model, capabilities and consent

| Adversary | Defence | From phase | What remains |
|---|---|---|---|
| Malicious plugin | sandbox, `authorize`, consent computed from the manifest, credentials added by the host | 2 | a plugin that may read chats and has any exit can leak what it reads; consent says exactly that |
| Compromised update | official plugins are built from this repository and come in the same release as Parlo's own code, so they update with it, whatever they may do, while they ask for nothing new; from the official repository they need one of two keys compiled into Parlo; one from a file changes only when the user picks a new file; one from GitHub must match its index and, when its author signs, the author's key; consent when anything widens; it is installed only by the user's click, with a way back to the version before | 3 | a malicious version with the same permissions: see "An update that asks for nothing new" below. Nothing revokes a plugin ([D8]) |
| Buggy plugin | turn, memory and storage limits, failures per kind, data owned by the host | 2 | wrong results |
| Hostile message content (crafted media, prompt injection) | host decoders, bounded retries | 2 (send caps: 5; gestures for exits to the desktop: 5, 6) | a model can be talked into a wrong answer |
| Two plugins working together: one reads, the other has the exit | sharing a type counts as an exit and reading one as reading; both consents name the plugins at the other end that are on; turning off either plugin stops new sharing or reading | 5 | the user cannot cut one pair and keep both plugins on: it is not built, and comes before a second shared type or any call between plugins ([D5c]); what a writer shared before it was turned off can still be read; a reader can trust a false record; a writer can copy one chat into another chat's record |
| Local web page or process | token, `Host` and `Origin` checks, app lock rule | 6 | whoever controls the user's OS account controls Parlo |

- **Capabilities in the contract:** `messages:read` (messages, chats, contacts, media, the call log, own name and number) and `llm:use` (the providers the user picked for this plugin). Later phases add theirs (Part II).
- Every WIT function, event, anchor and manifest block names the capability it needs in its doc comment; the reference table is generated from it, and `parlo plugin validate` fails on one that names none. Each also says whether it reads, is an exit, or both; anchors tied to a message or chat, and later hooks and the composer, count as reading.
- **What consent limits, only the user changes.** `store.set-setting` for a setting that gates an event, a hook or an anchor, or that `on-error` or `answer` names, needs the `cause` of a control the user used at most ten seconds ago, for that control's chat only; otherwise `needs-gesture`. One click may carry several such changes.
- **Consent says what a hook covers**, texts, edits or files, and what becomes of what it could not look at. Any step of `on-error` towards `pass` asks again. A guard's `answer` is part of it: consent says whether the user can send what the guard did not check, and under which setting, and widening that asks again too.
- **What Parlo does not know, it holds.** When the list of plugins cannot be read, or the settings of a plugin that is on cannot be read or taken over, a text that a guard may cover waits; the card says why, and the user can send it. When the list cannot be saved at the start, no plugin runs in that run, and what their guards cover waits. A file another program has open, as a virus scanner does on Windows, is tried again for about half a second first; the next start tries again in any case. Who never installed a plugin is not affected.
- **Turning off or removing a guard** says first what is no longer checked.
- **Consent leads with the outcome.** A plugin that can read and has an exit (`llm:use` is one) is shown as "Can read your chats **and** send them to ...". One that can read and shares a type is shown as one whose findings other plugins get and may send elsewhere, whatever exits it has itself. Consent appears only on the host's Plugins page.
- **An update that asks for nothing new can still misuse what was already allowed.** For a plugin from GitHub nothing is installed without the user's click on "Update", but the click shows no code, and whoever controls the repository decides what the newer versions do. That is also whoever registers the name of a deleted GitHub account. This risk is accepted, and without a key the consent says so. With a key, a stolen repository is not enough: the thief needs the key too. So a plugin by a stranger that reads chats or checks what is sent deserves an author who signs.
- **Whoever holds a repository, or stands on the way to it.** Official is the place, the default branch of `drecchia/parlo-plugins`, **and** a signature by one of two keys compiled into Parlo. Nothing else gives a plugin an id of `parlo.*`, the data of a feature before it ([D3]), or the word official.

  | Who | Can | Cannot |
  |---|---|---|
  | controls the official repository, without a key | take it away or break it, so that no newer version comes; Parlo says after a week that it cannot be read | have anything of it offered or installed; go back to an older list (`serial`); change a published package (its hash is signed) |
  | has one of Parlo's private keys as well | publish as Parlo: an update that asks for nothing new needs one click, and may misuse what was already allowed | install anything without the user's click; get more than was allowed without a consent. Only a new Parlo takes a key back |
  | controls an added repository that is not signed | publish anything under ids not of Parlo; update what was installed from it, by the user's click; call itself what it likes | use `parlo.*`; replace a plugin that came from elsewhere without a consent that says so; look official: its address and "Not verified by anyone" stand under its name |
  | controls an added repository that is signed, without the author's key | take it away | have a list taken, unsigned or signed by another key |
  | answers in GitHub's place, or GitHub itself | the same as who controls the repositories; hold back a newer list; give a Parlo that never read one an older signed one | give an older list than one that was taken before; give another package than a list names |
  | sits in the network | see that Parlo talks to GitHub, and stop it; the page shows when the list it has was read | read which plugins, or change an answer: it is HTTPS, without a redirect, through the user's proxy |
  | added another repository to the user's list | offer a plugin of the same id, which the page marks as another one's | change what came from elsewhere, or what other repositories offer |
  | can write the file a list is kept in | have no list shown until the next answer: the file must have the hash Parlo noted, and the official one its signature | show a made-up list as the official one. Who may write all of Parlo's folder controls the user's account, and then Parlo |
- **Pictures in a list.** Parlo draws an SVG of plain shapes only, without links, styles, text or references, so a picture reads no file and asks no server.
- **Attribution.** The host shows the plugin's name on everything it draws for it; on message bands on hover and in the accessible description. In the menu of a chat and of a message the rows of all plugins are in one submenu, **Plugins**, one after another without titles or lines: each has its plugin's name on hover and in the accessible description, and it stands behind the label where two plugins have a row of the same label, and behind the button of a band, which a message's menu repeats.
- **Locked chats.** Chats the phone locked are absent from every call, event, shared record and anchor. A host-owned switch per plugin, "Include locked chats", is off by default; adoption keeps it on where the branch covered locked chats, and says so. A plugin with a listener or a CLI entry has no such switch ([D6]).
- **App lock.** While locked, UI deliveries wait.

### S6. Host API and versions

**Versions.**

- Open-ended data (events, content, options, UI trees, error codes) is JSON with a published schema: readers ignore unknown fields and treat an unknown kind as `unsupported`. The SDK types all of it.
- **The kernel is frozen** at `parlo:plugin@0.1.0`: the names below. A patch only adds functions or interfaces. In the data of those names a field may be added; none goes, changes its name or comes to mean something else. 0.2 would be a breaking version, served beside the previous one for two versions of Parlo (0.24 and 0.25, say, not two builds of one).
- **`api` in a manifest is a minimum:** the oldest patch of its 0.1 that the plugin works on. A Parlo of a later patch runs it as it is. A plugin that asks for a newer patch than Parlo has is refused with "update Parlo"; one built for a candidate, `0.0.N`, with "update the plugin". A plugin built with a newer SDK than its `api` says runs too: it asks `host.has` before it calls what came later.
- **From the candidate to `0.1.0`.** A plugin that comes with Parlo is replaced at the first start ([S9]). Any other built for `0.0.1` stays off: its row says that it has to be updated, it keeps its switch, settings and records, and what it checks waits for the user.
- **What keeps it frozen.** `plugins/sdk/parlo-plugin/tests/frozen/` has the WIT of each version as it was published, and a test of the kit fails when one of its functions changes or is gone. A new patch raises the number in the WIT and in `src/plugins/manifest.rs`, and adds its own copy there. The versions of the SDK's crates say nothing about the API.
- **Drafts carry their revision.** A draft interface is `parlo:draft-<name>@0.0.N`; a draft function of a contract interface lives in `parlo:draft-<interface>` and moves by a patch at parity. While an event, hook, anchor, component, option or setting type is a draft, its literal ends in its revision (`settings-band@2`), and a breaking change raises it. A host that does not know it refuses the manifest, or skips the entry under `optional`. A draft kind belongs to the literal that causes it. At parity the suffix goes, and the last one is served for two more Parlo releases. This document leaves the suffixes out.
- **Drafts without a revision.** Phases 4 and 5 also added to older names where no literal can carry a number. Every Parlo with API 0.1 has these, and they are not in the contract. A breaking change gives such a one a new name, and the old name is served for two more Parlo releases:
  - on `message.stored`, `original` and `accepted`; on `ui.action`, `values`; in a `when`, `has-text`;
  - on a contribution, `on-demand` with the kind `ui.needed`; on a setting, `placeholder`, `hidden` and an `enabled-when` that names a value;
  - in a text, `{ verbatim }` and a moment among the `args`; in a tree, `tip`, `icon`, `if-changed` and `menu-only`; in a menu, a submenu, a field, a `{ heading }` and `checked`;
  - every capability but `messages:read` and `llm:use`, and the `paths` of that one; `env`, `[[provides]]` and `[[consumes]]`.
- `host.has(name)` answers for `"<interface>.<function>"`, `"event:<name>"`, `"anchor:<literal>"`, `"component:<Name>"`, `"hook:<stage>"`, and `"option:<where>.<field>"` for a draft field of something older. A draft function answers under the same kind of name, `"outbox.resolve"`.
- The draft packages stand in `plugins/sdk/wit/plugin.wit` beside the kernel, which they do not change: a plugin built before one was added still loads, and `api` stays the same. A plugin that needs a draft shows it in the manifest, by a literal an older Parlo refuses.

**Names in the contract**, frozen since `0.1.0`, each with the behaviour of the pilot that uses it. With them go the kinds `ready`, `event` and `ui.action` ([S4]), the two capabilities of [S5], the three anchors and five components of [S7], and the setting types of [S8].

| Kind of name | Names | What the pilot does with it |
|---|---|---|
| Event | `message.stored` (ref, `content`, sender, from-me, is-new, live); messages from history sync are not delivered | a new voice message from someone else |
| `host` | `has`, `log(level, text)` | external tools: whether Parlo copies a message as Ctrl+C does; its own log |
| `media` | `ensure-local(message, manual)` returns `{ blob }`, a blob id (downloads, asks the phone to upload again when expired; `manual`: the user asked for it) | gets the audio |
| `store` | `get`, `list`, `batch`, `setting` ([S8]) | was it transcribed already; redraws its bands after an update; files the text; reads provider and model |
| `llm` | `transcribe(provider, model, blob, opts)` returns `{ text }`; the key is added by the host and sent only to the origin it was saved for | the request |
| `ui` | `set(anchor, key, tree \| none, { keep: session \| stored })` ([S7]) | the band and the menu |

`content` mirrors `model::Content`; the schema lists the kinds. A chat is `{ account, chat }`, a message `{ account, chat, id }`, both canonical: in every call the host resolves an old id to its new one, before it looks whether the plugin may see the chat. A blob id is valid until the instance that received it stops.

One error everywhere, handlers included: `{ code, message, retryable, retry-after-ms?, detail? }`. Codes: `invalid-params`, `capability-denied`, `out-of-scope`, `unavailable`, `offline`, `rate-limited`, `failed`, `gone`, `too-large`, `media-expired`, `provider-unknown`, `no-key`, `key-other-origin`, `keyring-unavailable`. The list is open; each phase adds its own.

Text the host shows is a source string or `{ key, args }`, translated from the plugin's `i18n/` when drawn. So are the manifest's `name` and `description`. For a plugin that does not come with Parlo, and on every consent, the author's own name stands beside its translation. A translation that breaks a rule the manifest's texts have is not used.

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
- An item can also be a submenu, `{ label, items }`, at most two inside one another; a field, `{ input, label, action }`; or a `{ heading }`. `checked` draws a check. A heading of the plugin's directly in a menu is not drawn, since the rows of all plugins are one list there; inside its own submenu it is.
- A contribution with `on-demand` has the host send `ui.needed` for what is on screen without a tree, after about 150 ms, once for each key and content.
- What a contribution's `when` says of the message and the chat (`kinds`, `chat-kinds`, `from-me`, `has-text`) always holds, because the user agreed to it. A tree set for one message outside it is refused with `out-of-scope`, and is not drawn. The `setting` in it decides whether the plugin is asked and whether its `*` is drawn, but does not hide a band or menu set for that very message: the user may have asked for that one.
- `none` stored at such an anchor means that there is nothing of its own to draw: it is not asked for again, and the plugin's `*` is drawn if it has one.
- A dialog takes no other key than a chat or `*`, opens only within ten seconds of the user's click, once for each click, and closes with Escape.
- A control is told from others by its `action`. One that appeared, moved or changed less than half a second ago takes no click and no key, so a click never reaches what took a button's place. Keep buttons in fixed places all the same.
- Among Parlo's own words the plugin's name is written out: above its bands on a card, over the message box and in a poll, and before its findings, reasons and notices.
- The card of a held send (`ticket-band@1`, D4) shows a park's `reason` only while the plugin has no tree for that ticket; then the plugin's own words stand. The reason is announced either way. What a click there sends must have been readable there, word for word: another text waits once more, on the host's own card.
- A bad tree keeps the last good one. Disabling a plugin removes its trees from the screen; an idle stop does not. After an update a plugin replaces its stored trees when it receives `ready`.

**Interactions.** A control carries `action`, an opaque string returned in `ui.action { anchor, key, action }`; `key` is the message, chat or held send it was drawn for; `*` only at an anchor that has no chat.

**Components:** `Stack`, `Text` (spans with tone and weight; or WhatsApp markup with emoji and mentions), `Progress`, `Button`, `Setting { key }` (a declared setting in the host's own control). Props are semantic (`tone = neutral | secondary | accent | success | warning | danger`); no styling language.

**Rules the host keeps for every tree.** Selectable text is registered as headerless copy rows, in draw order, so copying across messages keeps its sender lines. Buttons and links in a message band are repeated in that message's menu. A tree is one Tab stop; Tab and arrows move inside it. Icons need a label. All text goes through the bidi helpers. A link in marked-up text shows its real address and opens on a click through Parlo's own path (`Action::OpenUrl`), with the same checks. On an album, bands attach to the first item.

### S8. Data

**One store.** A record is `(account?, owner: none | chat | message, key, value)`, the value JSON. `store.list { account?, owner?, prefix, after, limit }` is ordered by key, across owners when `owner` is absent, and across the app and every account in scope when `account` is absent; each record names both. `store.batch(ops)` puts and deletes atomically. `store.setting(key, chat?)` returns the effective value. A saved value that does not read makes this key alone answer a retryable `unavailable`, never that nothing is set, until another value takes its place; while a database does not answer, so does every key that was not set since, in `store.set-setting` too. A hook passes the error on, so that its `on-error` decides.

- Account records are host tables in the account's `archive.db`, written on the worker's connection; reads use one read-only connection per account, behind `authorize` and closed until `privacy_ready`. App records are one encrypted host database with one keyring entry. While the archive is locked, `store` answers `unavailable`.
- A write whose chat or message was removed is refused with `gone`, after resolving re-keyed chats, so a slow handler never restores content the user cleared.

**Lifecycles are the host's** and never depend on the plugin running:

| Event | The host |
|---|---|
| Message or chat deleted | removes its records and stored trees, and what legacy tables still hold of it |
| Chat cleared | the same for its messages and records, but the chat's settings stay, also those still in legacy tables: a cleared chat must not lose its switch, or later its guard, in silence. So does a `chat-badge`, which says that one is on, with the plugin's record `badge` of that chat |
| Privacy id merged into a number | re-keys them |
| Account unlinked or removed | cancels the plugin's calls for it, clears the account's host tables and every legacy table that still exists, closes its read-only connection, deletes `state/accounts/<account>/plugins/`; on removal, after `backend.shutdown()` and before `remove_dir_all` |
| Profile used by official ZapFast or an older Parlo in between | a marker in upstream's `meta` table, checked before any host table is used, is missing after an unlink there: the host wipes the account's host tables, never a legacy table (the marker is also missing on the first start with the host, where there is nothing to wipe); at open, after resolving re-keyed chats, it drops message records whose message is missing and chat records whose chat was removed (from phase 4 also tickets not newer than the chat's `removal_point`) |

**Settings** are declared, drawn and validated by the host, and stored as host records (app settings in the app database, chat settings in the account's archive), outside upstream's `Settings`: `key`, `label`, `description`, `type = bool | string | provider`, `default`, `scope = app | chat`, `when` (a chat setting's `chat-kinds`), `enabled-when = "<setting>"`, and `overrides = "chat"` on an app setting: each chat also has its own value; while the app's is on, the chat's shows on and is locked.

- They are on the plugin's own page, which "Configure" opens from the Plugins page; chat settings are drawn in the chat's info panel.
- A control disabled by `enabled-when` or locked by `overrides` names the setting that decides and links to it. A `provider` control with no provider, or with a key problem, says so and offers Settings > Providers. Picking a provider there is what lets the plugin use it.

### S9. Distribution and developer workflow

**Sources.** Five. Only the repositories use the network:

| Source | Who it is for | Rules |
|---|---|---|
| Comes with Parlo | nobody today: no build carries one | an official plugin, built with this Parlo and carried in its executable; off until the user allows it; updates with Parlo; adopts legacy data ([D3]) |
| The official repository, `drecchia/parlo-plugins` | everybody | the official plugins; signed with a key built into Parlo; updated by the user's click; adopts legacy data as well |
| A `.parlo-plugin` file the user picks | third-party plugins | shown as checked by nobody; pinned to its SHA-256; never a `parlo.*` id; no updates by itself: a newer file is installed the same way, and asks for consent again, since a file does not prove who made it |
| A repository on GitHub | third-party plugins | the finished package, downloaded as below, and updated only by the user's click; shown as verified by nobody; never a `parlo.*` id |
| The development folder | authors | loaded again at each build; any id |

Whatever the source, nothing of a plugin runs before the user allows it, and one that asks for more than before goes back to consent. Downgrades are refused, except to and from the development folder, and when going back to the version before (below). The page says where each one is from: "Came with Parlo", "From Parlo Plugins Oficial", "From the development folder", "From a file, not verified by anyone" or "From GitHub, not verified by anyone".

**The ones that come with Parlo,** in a build that carries some, and what becomes of them in one that does not:

- One that was never turned on reads "Comes with Parlo, off", with the button "Turn on…".
- An update happens at the first start of the new Parlo, before any plugin runs and without a click. It keeps the scope, the switch, the order, the records and the settings. A plugin has one switch, its own row's. Where a version, or this Parlo, takes a second one away, the update starts nothing: a plugin that was on with that one off is turned off, once, and its row says so. Who goes back to the version before finds it as it was. An older Parlo finds such a plugin off, and it stays off after it. What it had waiting to be sent waits here until the user turns it on or off; an older Parlo knows only that it is off, and may end what waits. A yes to the consent of the update counts as turning it on, but for one that only listens, when the update adds or moves no address; and it opens only the addresses the update adds or moves. This holds also for one that runs programs, opens a listener or controls accounts ([D5], [D6] and [D7] bring those permissions), as long as it asks for nothing new: its code comes in the same release as Parlo's own. One that does not run because it took Parlo down is updated too, and still waits for the user to start it again. The same version with other bytes counts as an update. One that asks for more waits: the installed version goes on, and its row offers "Review the update". It goes on only while Parlo serves the API it was built for ([S6]); else it is off until the user agrees. One that fails, on a full disk for example, leaves the old version, and the next start tries again. An older Parlo leaves a newer installed version alone.
- One that was updated from the official repository is replaced only by a higher version inside a later Parlo, never by an older or equal one, nor by one up to a version that took Parlo down. When a later Parlo carries none, it goes on, also without a network.
- A plugin with the same id from a file or the development folder is never replaced unasked: its row offers "Use the one that comes with Parlo", which asks for consent and keeps its records and settings. An author goes from the development folder to the release this way.
- One that was removed is offered in the list again, and never comes back by itself.
- An installed package that is lost or damaged on the disk is put back when Parlo carries the very same one.

**From a repository on GitHub,** with one plugin or many. Tried so far only against a server on the same computer, never against the real GitHub.

*Adding it.* "Add", "Add repository…" on the Plugins page, with the address of a repository, `https://github.com/<owner>/<repo>`, or of the folder in it that has the index, `.../tree/<ref>/<folder>`. Without a ref it is the default branch. A ref is a branch or a tag, never a commit, `refs/...` or `pull/...`: GitHub answers those also with commits of forks and pull requests, under the owner's name. Any ref of 7 to 64 hexadecimal digits counts as a commit, so also a tag like `20261229`. A branch with a slash in its name cannot be used. The consent page names the repository, with the ref and the folder, and says that nobody verified the plugin.

*The repositories.* The official one is always in the list; others are added by their address and can be removed. What was installed from one that was removed stays, is not looked for any more, and its row says so. What was still to be installed from it, after a call or an answer, is dropped. Nothing is asked of any of them before the user opens the list, adds one or looks for updates; the daily look asks those that an installed plugin came from, one request each. An installed plugin of Parlo's own counts as from the official one, wherever it came from.

*What it publishes,* at the root of the repository, or of the folder the address names:

```
parlo-plugins.json                    the index: what it has, and where
parlo-plugins.sig                     { "key", "signature" }; optional but for the official one
dist/<id>-<version>.parlo-plugin      every version there is
```

`file` is the package's path from there, of plain names with `/`: never `..`, never absolute, never another repository. `dist/` is the custom, not a rule. Parlo never compiles anything and never runs a script from the repository. `package.py` writes the index of an author's own repository beside the package it builds, and keeps what it says of earlier versions.

```json
{ "format": 1, "name": "...", "serial": 12, "plugins": [
  { "id", "name", "description", "i18n"?: { "pt-BR": { "name"?, "description"? } }, "icon"?, "experimental"?,
    "versions": [ { "version", "api", "needs"?, "file", "size", "sha256" } ] } ] }
```

- **Limits:** 2 MiB, 200 plugins, 200 versions of each, 50 names in `needs`, 50 languages; a name 60 characters, a description 300, each on one line; an icon 4 KiB; `serial` at most 2^53 - 1. A plugin, a version of one and a file name stand there once. What breaks this refuses the index whole, and the one before stays. Fields Parlo does not know are ignored. An `icon` that is more than plain shapes, or whose elements are nested deeper than 16, is left out.
- **Which version:** the newest whose `api` this Parlo serves and whose `needs` it has, by the names of `host.has`; a prerelease only where there is nothing else, or for who has one. With none left the plugin reads "Needs a newer Parlo".
- **What counts is the package.** It must have the size and the hash the index says, and its manifest the id, version and API; the consent comes from the manifest. A package is never changed once it is published, so another one there is refused, and the page says so.
- **`serial` only grows.** An index with a smaller one than was last taken from that place is refused, also after a restart.
- **The signature** is Ed25519 over `parlo-plugins 1\n` and then the exact bytes of the index; key and signature in lowercase hexadecimal. `parlo plugin sign <parlo-plugins.json> --key <file>` checks every package it names and writes the signature beside it. The right key over other bytes means that GitHub has only one of the two files yet: "is being changed right now". Once a repository was signed, its index is taken only with the same key, and the plugins installed from it too. While it is not, each look asks for a signature too, also when the index is the same. Only the answer that the file is not there counts as no signature.
- **The last index is kept** on the disk and shown without a network, with when it was read. It is checked like one that was just fetched, and must be the very one that was taken.
- **The same id in two repositories** is one plugin: it is updated from where it came from, and the other's reads "You have a plugin with this id from another place".

*Fetching.* Only `https://raw.githubusercontent.com/<owner>/<repo>/<ref>/<path>`: no GitHub API, no token, no private repository, no redirect to another host. It is Parlo's own HTTP client, so the user's proxy and certificates apply. Nothing about the user is sent. The limits hold during the download. Right after a push the files may not match, because GitHub caches: Parlo tries later and raises no alarm.

*Updates.* Never by themselves, signed or not. Parlo looks 20 to 60 seconds after a start, then every 22 to 26 hours, and on "Look for updates". It downloads the newer package to say what is new in it, and runs nothing of it. It says so with no window, toast or notice: the Plugins button of the rail has the number of plugins with a newer version, those that came with Parlo and wait for consent included. On the page, one list has every newer version, from which to which and what more it asks for, each with its button, which the plugin's own row has too. "Update all" takes those that ask for nothing new and keep their name; the others stay with "Review the update". Each place is asked on its own, and why one did not answer, or a package was refused, is said of that plugin alone. Plugins from a file are named there as not looked for.

| The newer version | What happens |
|---|---|
| asks for no more than was allowed (permissions, places, events, provider use, scope, limits of `when`) | the list has "Update", which installs it at once; what the old version is doing gets a limited time to finish |
| asks for more | the list says what more it asks for and has "Review the update", and consent shows only what is new; the old one goes on until then |
| changes its name, in any language of its `i18n/` | asks too: the name is what Parlo writes beside what a plugin draws. One that also asks for more shows both |
| needs a newer Parlo | the row says so |

- An older or equal version is never taken, and a prerelease only when the installed one is a prerelease.
- Settings, records and grants stay, and the package before is kept, unless it was built for an API this Parlo no longer serves. "Go back to <version>" works once for each update; the version left is offered again at the next look, and one inside a later Parlo takes its place by itself only when it is higher than that.
- Parlo goes back by itself only when Parlo went down while the plugin ran, within 24 hours of the update. It does so at the next start, the row says it, and neither that version nor any before it is offered again. A version that cannot start or fails too often stays, the row says why, and the user can go back.
- What a version wrote into its records stays when it is left: a version has to read the records of the next one, or ignore them.
- When the repository is gone, renamed or has the plugin no more, the plugin goes on working and its row says so; after a week in which the repository could not be read it says that Parlo does not know of newer versions.

*Whose it is.* The install remembers the repository, with folder and ref, and the key that signed. Once one version was signed, every later one from that repository, whatever the ref or folder, has to be signed by the same key, whatever the user answers. An author may start to sign later. Authors sign with Parlo itself: `parlo plugin key <file>` makes the private key, once, and prints the public one; it replaces no file, and warns when the file is inside a git repository. Neither that nor `sign` opens a window or an account, and both exit with 1 on a problem. The key stays out of the repository, and its author keeps a backup: when it is lost, people have to remove the repository and its plugins, together with their data, and add them again. [S5] says what remains.

*Removed, with its data kept.* As long as the data stays, Parlo remembers the plugin's name, origin and key. Installing the same id from elsewhere says whose data it takes over; from the same repository without the same key it is refused until that data is deleted. The Plugins page lists such data, with "Delete what it kept".

*From an address of one plugin.* Parlo took plugins once from a `parlo-plugin.json` of their own. It reads that no more. One that was installed so goes on, is not looked for, and its row says to add its author's repository; installing it from there, when it is the same place, keeps its data and asks nothing new.

*The official one.* Its keys are the constant `OFFICIAL_KEYS` in `src/plugins/source.rs`, one in use and one in reserve. An index that neither signed is refused. One with no signature at all offers nothing either, and the page says that it is not signed yet, without an alarm. The private halves never leave the owner's computer. An update from there of a plugin that came inside Parlo keeps its data, settings, grants, scope and order, and "Go back to <version>" leads to the one that came inside.

**The page.** Plugins have a page of their own, which the button above Settings in the rail opens, or Ctrl+Shift+5; Settings only has a line that leads there.

- At the top the search, "Look for updates" and "Add": a repository, a file, and last, for authors, the development folder. Dropping a `.parlo-plugin` file on the page is like picking it. Below it the pages for all plugins: the pace of what they send, the order in which they change it, and the repositories.
- **Installed** has a row each, with one switch: whether the plugin works, and the only place that says so. Its menu has "Configure", "Uninstall…", and "Update" or "Go back to <version>" when there is one. One that is on and lacks something, such as a provider, a port another program uses or a number whose sending is stopped, says so in its row.
- **Available** has the plugins of each repository, and what comes with Parlo and is off.
- "Configure" opens the plugin's own page: its settings, what it may do and where, its log and where it comes from. Settings count at once. Save is only where several things go together, the pace and where a plugin works, and leaving without it asks. Escape goes one step back.

**The build.** `python plugins/sdk/scripts/package.py --all --out <dir>` compiles every `plugins/*/parlo-plugin.toml` of the tree to a package in `<dir>`. Building Parlo with the environment variable `PARLO_BUNDLED_PLUGINS=<dir>` puts those packages in the executable; without it there are none and everything still builds. The crate `crates/bundled-plugins`, on `feat/plugin-host`, does this in a `build.rs` of its own; a folder that is named and missing stops the build, and one without a package only warns. Only the `.parlo-plugin` files directly in it count, a relative path starts at the root of the repository, and of two versions of a plugin the newer is taken. A package that cannot be read never stops Parlo from starting: the Plugins page names it. The plugins in `<dir>` are those whose branches were merged into the tree, and nothing lists them anywhere. One that replaces a feature still compiled in is carried but hidden ([P4], Coexistence). The sample is in `plugins/sdk/sample/`, so it never ships. Since the official plugins left for their own repository, a release has no such folder and is built without the variable.

**Compiled code.** The host compiles `plugin.wasm` itself and caches the result per content hash and exact Wasmtime version under the cache folder; it never loads a precompiled artifact from a package. The cache only saves time: when it cannot be read or written, the plugin is compiled for that run alone.

**For authors.** `plugins/sdk/` holds the SDK crate (`parlo-plugin`: bindings from the WIT, typed `async fn` handlers over `dispatch`, typed JSON with an `Unknown` case, component builders), the crate `parlo-plugin-types` and the WIT, both the only copy, which the host uses too, and one template. [`plugins/README.md`](../plugins/README.md) is the guide. The WIT, its doc comments and the schemas are the source of truth; the reference tables are generated from them. Build: `cargo build --release --target wasm32-wasip2`.

`<package>` is the built folder or a `.parlo-plugin` file.

- `parlo plugin validate <package>`: manifest, translations, and the component's imports against the capabilities. It names the functions this Parlo lacks.
- `parlo plugin test <package> [<story>...]`, in every build: runs the built component in the **real host**, without a window, an account, the network or the keyring, through stories in TOML: made-up chats and messages, a stand-in provider, what happens in order, and what bands, menus and records must then say. Without a path, those of the package's `tests/`. For plugins with hooks a story can `send` a text, look at its `card`, `press` a button there after ticking `answers`, and check what was `sent` and what came back to the message `box`; `spot` and `click` with `at` reach the bands above the message box, in a poll and in Settings, and the dialog. A `card` with only a `text` matches while the text is still being checked: name its `findings` or `lines` to wait for the answer. `edit` changes a message of ours and `clear` clears a chat. There are no files. Exit code 1 when one fails, 2 when one cannot be read.
- `parlo plugin dev <folder> --profile <real or a root folder>`: puts the package into that profile's development folder at every change and prints the plugin's log. An open Parlo loads a changed plugin again by itself. Reload keeps records and asks for consent only when something widens. A plugin in the development folder cannot adopt legacy data. A developer build with a synthetic profile is still to come.
- `parlo plugin logs <id> [--follow] [--profile <real or a root folder>]`. The plugin's row on the Plugins page shows the end of the same log.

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

Built, for transcription, translation, tone guard, message history and external tools; still outside the contract. Features of later phases join the table with their plugins ([P1])

**For:** every migration keeps the user's settings and data.

**Shape.** One closed table in the host, `src/plugins/legacy.rs`: for each official plugin that takes the place of a feature, the exact settings keys, tables, triggers and keyring entries of that feature, and for each old setting the declared setting that receives it. A manifest cannot name any of them. The host functions are `legacy.read` and `legacy.finish` in `parlo:draft-legacy@0.0.1`. Only an installed plugin whose origin is official gets anything; another, also one of the same id from the development folder or a file, gets `capability-denied`.

1. **Snapshot.** In `main::run`, outside demos, before the settings are read: for each feature no longer compiled in, its keys are copied once from the raw `settings.json` and each account's file into `state/plugins/legacy.json`, a private file written atomically. What it holds once is never replaced. A feature counts as compiled in while its keys appear in the serialized `Settings::default()` (`legacy::compiled_in`); then its entry does nothing. Settings nobody changed are not copied. While settings wait in the file the plugin host starts even with no plugin installed, and Parlo says once which features that were on are plugins now. When an official plugin first starts they move into the plugins' encrypted database; the file stays and keeps digests of what was taken over, so it is taken over once. When the file cannot be written, Parlo copies each settings file whole beside it, as `settings.before-plugins.json`, and the next start copies from those; if that fails too, Parlo does not start, and says why. A damaged `legacy.json` is set aside as `legacy.damaged.json` and made again from the settings files. Each save of a settings file also puts back every key this build does not read, as it was at the start, so a feature without an entry here loses nothing either.
2. **Without the branch.** At every open of an archive, before anything else uses it, one transaction per feature. The feature's triggers go first and the host's own cleaning takes their place: rows of a message or chat that is gone go at a clear or removal, or at the next open. For the tone guard each held text becomes a parked ticket, marked `interrupted` if it was still being checked, and its row goes. Its finding is "Held by the tone guard", a `stop` answered by "Send anyway"; Send runs the guards that are installed. A quote or mention that cannot be read is dropped, never the text. A text whose conversion fails stays in its table for the next open.
3. **Consent and adoption.** The consent dialog of the plugin lists what comes along: whether it was on, the provider or address it sends to, how many chats and messages. Saying yes is the one confirmation. The host then writes the settings before the plugin is on, and those of each account's chats before anything in it runs a hook. Until they are written, the plugin's hooks hold what they would look at; a notice says so, and turning the plugin off and on tries again. A saved value of the new plugin is never replaced. Old keys are handled by the host alone: the tone guard's own endpoints and keys become a provider; an old address of translation or transcription picks the one provider that has it, else the user picks. An old key that is not text counts as no key, and a provider made from an old key is not made again once the user deleted it. No key passes through the plugin or a log.
   Until `legacy.finish`, `ready` comes again at each start. The plugin files the rest itself: `legacy.read({ item, cursor?, account? })` answers `{ rows, cursor? }`. The first page of an item waits up to 60 seconds for the accounts to open, unless it asks for one `account` (draft of phase 6), which answers at once; an account that opens later has its turn at the next start, as has what an older Parlo queued for the HTTP API since, and so has one whose rows could not be read, while the others go on. The plugin never files an old transcript or translation over one that is there, nor over one the user asked for meanwhile.
4. **Finish.** `legacy.finish({ skipped? })` marks each account the plugin was handed everything of, then the whole once every account is. `skipped` is true when the plugin could not read or keep some rows, not when their message was deleted. An account is partly taken over when rows were left out: of locked chats, of chats out of scope, damaged ones, or `skipped`. Its tables stay, and that is not final: when the user widens the scope or includes locked chats, the plugin starts again and is offered the rows. Nothing old is deleted: not the tables, not the keyring entries. Only a build made with the environment variable `PARLO_DROP_LEGACY` set, the first release that ships without the branch, drops the tables, only of accounts wholly taken over, and the keyring entries.
5. **Unlinked accounts.** Unlinking an account while no plugin is on also makes the plugins' database forget its old chat settings, at the latest when Parlo next starts.

| Item | Row |
|---|---|
| `transcription.messages` | `{ message, text, provider, model }` |
| `translation.usage` | `{ calls, tokens }` |
| `translation.recent` | `{ languages }` |
| `translation.messages` | `{ message, target, source, text, at, newest }`; `text` null: it was in that language already |
| `translation.chats` | `{ chat }`: the chats with languages chosen |
| `tone-guard.compiled` | `{ compiled, threshold-model }` |
| `tone-guard.compiled-chats` | `{ chat, compiled }`, each chat with a scenario of its own; `compiled` may be null |
| `message-history.versions` | `{ message, number, kind, content, at, blobs? }`, oldest first; `kind` is `edited` or `deleted` |

**Going back to an older release** that still has the features works while nothing old is deleted, so until a build with `PARLO_DROP_LEGACY`:

- The old settings, those of chats included, are written back into the settings files at every save, as they were when Parlo started. What the user changed in the plugin does not go back. Those of an account go from its file when the account is unlinked.
- What the older release changes in those settings is not taken over again. The consent then says that the settings are from when this Parlo first started.
- The old tables and keyring entries are still there. What a plugin made since, such as a new transcript, is not in them.
- The texts the tone guard held became held sends and do not go back: the older release does not show them. They are here again when the user returns to a Parlo with plugins, unless their chat was removed or the account unlinked in between.

**Invariants:** a trigger never outlives the table it writes to; a held text and its ticket change in one transaction; a failure leaves the archive as it was and never stops it from opening; no plugin names a core table or keyring entry, or sees a key; no converted text leaves by itself; nothing old is filed over what is there already.

**Open:** how long adoption stays before its reading code goes (phase 8 at the earliest); a place in Settings that lists and deletes old data nobody took over; transcripts and translations made by an older Parlo after the plugin finished are not taken over again.

**For phase 5:** until message history is adopted, the host goes on applying its stored `message_history_days`.

### D4. Send pipeline, and what tone guard and translation need (phase 4)

Draft, phase 4. Built on `feat/plugin-host` as draft revisions (`transform@1`, `ticket-band@1`); [`docs/specs/phase-4.md`](specs/phase-4.md) lists the names as built and what was left out of this list

**For:** translation, tone guard; in phase 5, external tools; from phase 5b, any other plugin's check before a send.

A **ticket** is the host's record of one send; one composer Send is one ticket. The gate sits in `Worker::handle_command`, just before `match command`.

**Names.** `[[hooks]] stage, kinds, origins, when, on-error, timeout`, kind `hook`; stages `transform`, `guard`; verdicts `continue { text?, mentions? }`, `stop { reason?, restore: none | original | text }`, `park { reason }` for a `transform`; `findings [{ id, level: stop | warn | unchecked, text, source?: message, answer? }]` for a `guard`; `outbox.resolve(ticket, continue | stop)`, `outbox.withdraw(ticket)`, `outbox.restore(ticket, text)`; `ticket?` and `original?` (the text before a hook changed it) on `message.stored`; `messages.read`, `chats.get`; `llm.chat`, `llm.request` (`POST` only, on the `paths` in `llm:use`); `host.sleep`, `host.locale`; `store.set-setting`; `settings.changed`; `ui.toast`, `ui.open`, `ui.close`, `ui.refresh`, `ui.needed` for contributions with `on-demand`, `digest`; `ui.changed` and named input values; anchors `settings-band`, `composer-band { message, poll }`, `ticket-band`, `dialog`; components `Card`, `Collapsible`, `Input`, `Toggle`, `Choice`; menu items with submenus, checks and one text item; setting types `enum`, `integer`, `number`; `when` with `has-text`.

**Invariants, sends:**

1. **Nothing lost, nothing twice.** The ticket is written before the first hook. Killing the process at any step loses no text and sends none twice; the host never resends what may have left.
2. **No stuck chat.** Only a ticket being checked holds the chat's line, and it has a deadline. A parked one delays nothing. Every part ends: row inserted, upload failed or cancelled, edit settled.
3. **No guard skipped silently.** A plugin that is on and cannot run (a crash, a broken package, a pending consent) still counts, with the hooks the user agreed to: its `on-error` applies and the user is told. In safe mode its sends always wait, and the card says that checks are off. Order: `intercept` (only the user's sends), each `transform` in the user's order, then every `guard` side by side on the same final text; only a `transform` changes text. Whenever a hook cannot answer, a locked chat included, `on-error` (`pass` or `park`, or a setting that holds one) decides; in a locked chat the plugin is told nothing and the card appears only inside the open locked folder. A hook ended by something else's trap is called again.
4. **Nothing leaves by itself.** Only the user releases a ticket that guards parked or a plugin proposed. A `transform` may release the one it parked, but only in answer to the user's action on it. Alone, a plugin may only stop or withdraw its own. A reconnect, or a disabled or uninstalled plugin, never releases one; a batch part already released only waits for its pace ([D5b]).
5. **Nothing typed is dropped.** Restoring needs the open chat and an empty composer; otherwise the ticket parks. The host always draws a parked ticket, with Edit and Delete.
6. The blocked and read-only checks run before the hooks and again at sending, also for commands inside `Command::Plugin`. Upstream's send commands gain no field; an unwrapped one is the user's. A user's send that matches no hook, with nothing ahead of it in line, goes out exactly as today.
7. A hook never sees its own plugin's sends. What other plugins send goes through every `transform` and `guard`, whatever the hook's `origins` say: `["user"]` is the one value there is, and it is checked in the manifest and used for nothing. It stays so, since the guards that declare it would silently stop looking at what plugins send. A hook that has to tell the two apart reads `sender` (`option:hook.sender@1`): absent when the user wrote it. That the user can exempt a plugin's sends from a hook is planned, not built.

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

Draft, phase 5. The SDK has most of these names behind its feature `phase-5`, so plugins can be compiled against them; no host runs them yet. [`docs/specs/phase-5-6.md`](specs/phase-5-6.md) has the exact names and is newer where the two differ

**For:** external tools, cross-account forward, message history, voice autoplay (#55).

**Names.** `outbox.propose(chat, content, reply-to?)` (not yet), `outbox.send`, `outbox.status`, stage `intercept`, origin `plugin:<id>`; `http.fetch`; setting types `secret` (always an address), `list`; `chats.accounts`; `account.changed`, `ready`; the change log (`message.edited`, `message.revoked`); records with `blobs`, `if-absent`, `if-present`; `[[provides]] type`, `[[consumes]] type, optional`, `share`, `state` and `source` on a record, `store.list { type }`; `quoted` on `message.stored`; `composer.compare-and-set`; `schedule.set`, kind `schedule.due`; `media.play(message)` with capability `media:play` (not yet); `process.run`, `process.file`; `ui.copy`; anchors `timeline-band`, `chat-badge`, `composer.mention`, `forward.destination`; components `Badge`, `List`, `MessagePreview` (drawn, played and opened as in a bubble); `Text` spans with background and strikethrough; `when` with `mention`. Capabilities `messages:read { previous }`, `messages:propose` (not yet), `messages:send`, `composer:edit`, `net:http { origins, user-origins, lan }`, `process:exec { commands, env-override }`.

**Invariants, sends:** a plugin's send returns a ticket, not a message id; a plugin sees only the tickets it created or parked. Status tells a send that surely did not leave from one that may have left; only the first can be retried. Media says whether it goes as an image, video, audio or document. Sends are capped per plugin and account and per plugin and chat, counted from persisted tickets, editable, and can all be paused; consent states WhatsApp's ban risk. A confirmation in the host's Forward dialog credits exactly the messages and chats confirmed, once.

**Invariants, proposals.** A proposal is a ticket born parked. Only the user's click in the host's card releases it; the plugin can only withdraw it. The card shows the chat, the whole content and the plugin's name, and marks invisible characters. What is shown is what goes: a changed proposal is a new one. Edit moves the text to the message box; a proposal never fills the box by itself nor replaces what is typed. The card opens over the chat where the user asked for it; one nobody asked for waits in its own chat, whose row in the list says so. Hooks run after the click. There is no "send all": several at once is a batch, with its own review ([D5b]). Most plugins need only `messages:propose`; the automatic answer of external tools, cross-account forward (whose confirmation is the host's Forward dialog), the HTTP API, MCP and #53 need `messages:send`.

**Invariant, one ceiling per number.** Besides the caps per plugin, which stay for every chat, one ceiling per account limits how many different cold chats plugins write to in a day without a click. A chat is cold when nobody there wrote in the last 24 hours, by the archive and live messages only; in a group, only a reply to such a message is warm. Counted from persisted tickets, and editable by the user, with the ban risk stated.

**Invariants, one pace per number.** Pacing is the host's, never a plugin's: the `send-pacing` library, with one line and one ledger of sends per account, and settings only the user changes.

- The whole model (preparation, intervals, quotas, rest) holds every part of a batch, unless the user unticked it for that one ([D5b]), and every HTTP API send, unless the user switched the pace off for them ([D6]). An automatic answer in a chat that is not cold, and a send a person is waiting for (MCP), neither prepare nor rest, but they enter the ledger, wait for its intervals and quotas, and go ahead of a batch, as HTTP API sends do. A batch never uses a whole quota: a share of each stays free for them ([S10]). An answer that would still wait too long is parked, never sent late.
- The user's own sends never wait and spend no quota; a proposal the user released and a forward confirmed in the host's dialog are the user's own. They only push the next paced send by the minimum interval.
- A send at an hour the user picked (#53) neither prepares nor rests, and one that cannot leave near that hour asks. Any other plugin send gets the whole model.
- The send is reserved in the ledger in the transaction that marks its ticket as sending, and a reservation is never given back.
- `outbox.status` says what a waiting send waits for and when it should go.
- Pacing lowers the rate. It does not prevent a ban, and the settings and the consent say so.

**Invariants, pacing settings.** One page of the host in Settings, per account. No plugin, HTTP or MCP call can read it as a permission or change it.

- **What it shows:** sending hours, sends a minute, an hour and a day, the time between two, breaks (meals and short ones) on or off, and from phase 5b the batch's share and people who never had a message. The finer values of the library (typing speed and the like) keep their defaults and stay out of the page; ones adopted from the HTTP API are kept, and those riskier than the defaults are listed there and go with "Back to recommended".
- **Sending hours by day.** Monday to Friday, Saturday and Sunday are each set to hours of their own, "closed" (nothing paced leaves that day) or "all day" (no limit by hour); until the user changes them, all three are the same. The library works out its window date by date already (`quiet_window` in `rest.rs`) but knows one pair of times: it gains the other two as optional fields, with a value of its own for a closed day, since equal times already mean "all day"; a settings file without them behaves as today, and both copies of the crate change together ([P4]).
- On a closed day, HTTP API sends wait for the next open one, unless their pace is off. A batch is not carried over: its default deadline is the end of that day's sending hours, and on a closed day the review says that nothing leaves unless the user picks a later deadline. The user's own sends and automatic answers follow no sending hours.
- **The hours shown are the hours used.** The library also keeps a night's sleep of its own, about 23:00 to 07:00 by default: the host does without it. Days on which an adopted pace sent at any hour and slept get the recommended hours, and the consent says so.
- **Three zones** ([S10]). Up to the recommended value, nothing is said. Above it, a line beside the field says how much above and that the risk of losing the number grows. Above the second value, the change needs a confirmation that names the number at risk. The ceiling cannot be passed. Setting a day to "all day", or leaving less than six hours of a night without sending, counts as above the second value; closing a day never warns; turning breaks off, as above the recommended one. One Save asks once, listing every value that needs it.
- **It says what a value does,** worked out by the library: "50 people take about 2 h 30". It never says "safe": the recommended values are Parlo's guess, and WhatsApp publishes none.
- Values that contradict each other (an hour below a minute, hours that leave no time awake) are not saved, and the page says which.
- A lower limit holds at once, also for a running batch. A higher one holds from the next send, never lets out a burst, and the review and the queue show the new time. "Back to recommended" is one click.
- **Off is the user's alone.** The pace can be switched off in two places, both the host's: for one batch ([D5b]) and for the HTTP API's sends ([D6]). No plugin, API client, update or adopted setting can do it. Whatever leaves without it still enters the ledger, so what is paced afterwards waits for it.
- **WhatsApp's own answer wins.** When it refuses a send for its rate, paced sends of that account stop, each limit riskier than its recommended value goes back to it, a safer one stays, and the page and the queue say why; only the user starts them again.
- Values adopted from the HTTP API ([D3]) above the ceiling are kept as they were, marked as above it, and can only go down. A managed profile ([D8]) can lower the ceiling.

**Invariants, change log:**

- One ordered log per account, written in the transaction of the change by `TEMP` triggers, so nothing stays behind for official ZapFast to fire; at least once, one at a time, `seq` as the idempotency key.
- It runs only while an enabled plugin with `previous` subscribes and its `when` holds: with the plugin's switch off, nothing is captured. It goes on while that kind is suspended, and stops when the user disables the plugin.
- `message.edited` is logged only when the text or caption changes; a content update that only moves a media path is not an edit.
- `Worker::revoke_here` hands the cached file to the entry before `drop_cached_media`.
- An entry that keeps failing is set aside, never blocks the rest, and does not suspend the kind. The log is bounded. Clearing or deleting a chat wipes its entries at once.

**Invariants, schedules:** the host keeps them across restarts. One missed while Parlo was closed, or its account offline, is delivered once when it can be, starts the instance, and says how late it is.

**Planned, not built: "Keep on this computer".** No Parlo has this switch, and nothing may tell the user that it does. What is enforced today is locked chats, which no plugin sees unless the user ticks "Include locked chats" for it ([S5]). It comes before any plugin that sends chats the user did not pick one by one (#173, #174). External tools already sends without a click, when a contact mentions a tool, but only in the chats where the user ticked that tool. What has to hold once it is built:

A host-owned switch on a chat or an account, offered when an account is linked. It wins over every grant, and plugins installed later obey it from their first start.

- A plugin with any exit (a provider that is not on this computer, `net:http`, `messages:send`, a command, a listener, a file outside its own folder) does not see that chat, exactly as with a locked one. A guard it blinds counts as one that cannot answer.
- Nor does it see a record, its own included, owned by that chat or whose source is in it. A record that names no chat, from a writer that can see a kept chat, reaches only readers with no exit.
- Exits are worked out at every call and delivery. Before a plugin that could see a kept chat gains one, or a reader of its records does, the host says what that means and asks; a no leaves things as they were, a yes restarts the instance and deletes its records that name no chat. Turning the switch on restarts the plugins with an exit and deletes their records, trees and queue items of that chat, but not its settings.
- What already left cannot be called back, and the switch says so. A writer that lies about where a record came from is the risk [S5] states.

**Invariants, exits:** an origin is granted only by what the user typed or confirmed in the host's control, and is checked on every redirect hop. A secret is a setting the plugin can never read, goes only to the origin it is bound to, and may be a whole URL; it has a keyring entry of its own per plugin, account and list item, removed with its owner. A path from `process.file` outlives the command. `process:exec` is shown as "can run programs with full access to your computer", with the resolved path; a changed path asks again; shells, interpreters and paths a plugin can write to are refused. Writing to the clipboard needs a gesture. Everything the host shows for a plugin (dialogs, notifications, timeline rows) carries its name.

**Invariants, playing by itself.** `media.play` adds a voice message to one queue, the host's, for every plugin and account, in order of arrival. Nothing overlaps: what the user plays, records or hears in a call comes first, and the queue waits. It works with the chat closed and the window hidden. It never marks the message as played nor the chat as read, since the contact would be told of something the user did not do. The host accepts only a message that just arrived from someone else, never one from history or a view-once one, and downloads it if needed. It shows what is playing, with the chat's name and a stop, has one pause for all of it, and is silent under the app lock and, from phase 5b, the curtain.

**Invariants, shared records.** Plugins work together through what they already know, never by calling each other; what may change that is in [D5c]. A shared record is a record of its writer that others may read.

- **Types** are `<publisher>.<name>` with a schema in the writer's package. `parlo.*` types are common ones (`parlo.transcript`, `parlo.receipt`, `parlo.mark`, `parlo.person`), reviewed in this repository, so plugins of different makers meet there. A type gains only optional fields; a new meaning is a new name. The host refuses a record that does not match its schema.
- Only the writer changes or deletes its record. Two writers give two records, and the reader sees both. The host adds the writer, whether it is active, and the time; the writer says `state: read | doubt | unread` and the `source`, a message and, for sound, a stretch. `read` never means true.
- Every read is checked with the **reader's** permissions, scope and locked-chat switch, plus any capability the type names because its content came from it. A record whose source the reader may not see is not delivered.
- One with no chat or message (a price list, a list of people) reaches only a reader enabled for the whole account; one with no account, only a reader enabled for every account its writer is. If its writer may see locked chats, the reader needs that switch too.
- Consent names the pair: "External tools reads the transcriptions of voice messages this one makes" on the writer's, "This one reads the transcriptions of voice messages Transcription makes" on the reader's, and the same on the row of each. Each type Parlo knows has such sentences of its own, since its name says nothing to a person. The names are those of the plugins installed and turned on when the page is drawn; they are no part of what was agreed to, so another plugin that comes or goes asks nothing again.
- **Cutting a pair is not built.** Turning off the writer stops new records, and turning off the reader stops the reading; there is no way to keep both on and apart. It is built before a second shared type or any call between plugins ([D5c]).
- **A record is a claim.** It may add a finding, hold something or draw a stamp with its writer's name; the host never settles a ticket because of one.
- It lives and dies as any record ([S8]), and names no blob. In phase 5 nobody is told of a change: a reader lists again when it needs the records. From phase 5b, `record.changed` leaves after the commit and may be lost, so a reader still lists again on `ready`; equal values make no event, changes merge to the newest, a writer never hears its own, and deliveries per type are limited, so two plugins cannot feed each other without end. A plugin that starts sharing rewrites its records on `ready { updated }`. `parlo plugin test` accepts fixture records of any shared type, with their writer active or not.

**Invariants, UI:** a blob named in a session tree lives as long as the host keeps that tree, also after the instance stops; one that comes from a file is read in place; a stored tree names only assets and blobs a record keeps. No keystroke reaches a plugin: the host matches mentions in the whole draft and controls the typing indicator. Forward has one chat list, the host's; the host itself sends nothing; the dialog closes only once the plugin accepted, and a failed confirmation cannot send later. Timeline rows are placed by time, and their height counts in rows the list skips.

**Open:** the item fields of `forward.destination`, and of `composer.mention` (other triggers, inserted text, an item disabled with its reason); which files `ui.copy` may take; retention of kept blobs; the first common types; whether autoplay sounds in a muted or archived chat, and how long a message may wait in its queue.

### D5b. Working together (phase 5b)

Draft, phase 5b

**For:** the archive extension, and several plugins working in the same chats: ten plugins must not make ten lists, ten warnings and ten customer records.

**Names.** Anchors `queue-item`, `chat-panel`, `page` with its rail item; `source: { message, from?, to? }` on `Text`, `Button` and queue items; `{ name: chat }` in `Text`; `public` on a node; components `Image` (an asset or a blob, never an address; it needs a label) and `Table`, whose cells may carry `source` and `action`; `subject?` on a queue item; `operator` and `origin` on a record; `fresh` on `ui.set`, `ui.fresh(name, until)`; events `app.started`, `composer.active`, `chat.opened`, `chat.changed`, `record.changed`; `outbox.batch(items, { title, until? })` with capability `messages:batch`; `chats.labels`, `chats.list { label }`, with capability `chats:labels`, whose consent says that your private labels are read; `focus.define(modes)`, `focus.enter(mode)`, event `focus.changed`, setting types `labels` and `chats`, of which a plugin learns only whether they are set, with capability `chats:focus`; `http.stream` (`http.fetch` with a streamed answer); `media.open` with the `blob` resource, also on a ticket's parts; `chats.get { members }`, `chats.list`, `chats.contact`; `llm.chat` with image and document parts, segments with times on `llm.transcribe`; `manage.set-archived`; `host.timezone`; `host.has("option:<name>")`. Capabilities `contacts:lookup`, `chats:manage`.

**Invariants, the queue.** One list, the host's, in the chat list's column. A plugin only says that an item exists: `ui.set("queue-item", { chat?, message?, id }, { title, reason, subject?, source?, due?, waiting-since?, notify?, actions })`, always stored; it goes with the chat or message it names, or with its plugin. The host draws one line per subject, with "+3" for the rest: the subject is the chat, unless the plugin names another (one request asked in three chats is one line, six deliveries in a route's group are six, a round of 15 quotes is one). A named subject belongs to its plugin. Pin, snooze and dismissal act on items, and a line stays while one item is left. Due first, then the longest waiting, with the reason. Lines never move while the user reads: new ones wait behind "3 new". Pin, snooze, filters and dismissal are the user's; a dismissed item stays away until its value changes, and stays under a "Done" filter with the time and the operator. `notify` gives one desktop notice, when the item appears or at `due`, without starting the plugin; past the limit notices are grouped, never dropped, and one for a `due` always comes, at once or, for an item of another mode, in the summary when that mode is entered. A plugin that is disabled, suspended or failing is named above the list. Items of locked chats appear only inside the open locked folder, give no notice and never count in an open line.

**Invariants, a batch.** A batch is a list of tickets born parked, each with its chat and its own text, that one ok releases.

- **How it starts.** A "Send to many" button opens one window: write the message, tick the labels that get it, see how many people that is (someone with two of the labels counts once), and go on to the review. "Control the pace" is ticked, with the time the batch will take beside it.
- **Without the pace.** Only the user unticks it, in the host's control and for this batch alone: the next one starts ticked, and no plugin, setting or saved batch can ask for it. A warning at once says how many messages will leave one right after the other from which number, and that WhatsApp can ban it; the review repeats it on the button that sends. Then intervals, sending hours, quotas and the smaller limit for people who never had a message do not hold. What stays: the review, the guards, Stop, whoever writes in the meantime leaving the batch, and the end of the whole batch at WhatsApp's first refusal for its rate. Its sends enter the ledger, so whatever is paced afterwards waits for them.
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

**Open:** a code per operator, for what only one person may confirm, such as releasing goods or money; letting one answer out of a chat kept on this computer, once that is built, on the user's click; an item that must be answered before it can be dismissed; a second order for the queue, by an amount the item carries; how a carrier declares types the user picks; the curtain's exact list; whether `page` may cover the whole window; keying a team server by chat while a privacy id is not merged yet on every computer; PDFs read inside a plugin (not tried); a list of people who asked not to receive batches; whether a batch may start at an hour the user picks; whether a mode may also leave out chats with no label, which would give quiet hours; whether a community follows its groups into a mode. A sequence that goes on by itself after one ok ("ask the next supplier if this one says no") has no draft.

### D5c. Plugins that need each other (on paper)

Agreed on paper, not built. Today only `[[provides]] type` and `[[consumes]] type, optional = true` exist, for records of the type `parlo.transcript` ([D5])

**For:** a plugin that requires another one and uses what it offers (#203), and plugins that prepare a message received for the ones after them (#238). One declaration serves both:

```toml
[[provides]]
type = "parlo.deliver"
via = "service"

[[consumes]]
type = "parlo.transcript"   # no `via`: a record
optional = true
```

| `via` | What passes between the two |
|---|---|
| `record`, also when there is no `via` | a shared record ([D5]) |
| `context` | what a plugin found about the message being handled, for the plugins after it |
| `service` | a call, which the host receives, checks and delivers |

**Decided, needing.**

- The need is of a type, never of a plugin's name. Any plugin that provides the type meets it.
- Types and services are ones Parlo knows. So what the user agrees to depends on the plugin's own manifest, not on which others are installed.
- Without `optional = true` the type is a requirement. While nothing provides it the plugin is paused, and its row gives the reason.
- Circles are refused at installation. They cannot be found later: `HostCall.from`, the delivery a call was made in, is a hint and not a fact.

**Decided, what leaves.**

- A service says whether it sends out. Whoever uses one that does counts as sending out, in its consent and wherever exits count.
- The caller's word on which chat something came from is never trusted.
- The control that cuts a pair is built before the first call between plugins, and before a second shared type.

**Decided, destinations.** An address, its login, its signature and which plugins may use it are a part of Parlo, as Settings > Providers is, and not a plugin that others call: a plugin can hold no credential (S2, 11). Delivery that survives a restart is added only if #174 shows that `store.batch`, `schedule` and `http.fetch` are not enough for it.

**Order.** Requirements first; then destinations, with the first of #173, #174 and #183; then calls, with #232 and #233.

**The freeze waits for none of this.** No name has to be reserved for it: an older Parlo refuses a key it does not know, such as `via`, and a `[[consumes]]` without `optional = true`.

**Open:** which plugin answers when two provide the same service; the first services, and how their versions are told apart; how `context` is ordered beside the user's order of the hooks.

### D6. Listeners, command line, calls, files (phase 6)

Draft, phase 6. The host runs these names, and the SDK has them behind its feature `phase-6`, but for the six the table at the top of this document lists. [`docs/specs/phase-5-6.md`](specs/phase-5-6.md) has the exact names and is newer where the two differ

**For:** HTTP API, MCP, call transcription, the recorder account (#59).

**Names.** `[[contributes.listeners]]`, `[[contributes.cli]]`, kinds `http`, `cli`, `serve.input`, `serve.respond`; `calls.audio`, `call.changed`, `calls.answer(call)`, `calls.leave(call)`; `files.pick`, `root`, `list`, `open`, `create` (with `append` and `flush`), `write-atomic`, `remove`, `open-external`, `reveal`, setting type `folder`; `media.create`; `messages.query`; `chats.lookup-phone`; `client-token`, `if-parked`, `outbox.retry`; `manage.mark-read`; `stopping`; `env`, `host.env`; anchor `call-band`; component `AudioPlayer`. Capabilities `calls:audio`, `calls:answer`, `files:folders`.

**Invariants, doors:**

- The listener opens when the user turns its plugin on, or agrees to it, and is open while that is on, at launch too. It has no switch of its own; the consent says at which address, and an update that adds a listener or moves one asks. One that was closed when it still had a switch stays closed until the user opens it on the page or turns the plugin off and on; an address for other computers then goes back to this one. A plugin that does nothing but listen, with all of it closed, is turned off. Its port, address and token are the user's, and the host starts the instance on a request. The host checks the token, `Host` and `Origin`, and strips the token. It listens on loopback unless the user typed another address and confirmed it. Public routes and extra origins are declared and shown at consent; `*` is refused; public routes skip the `Origin` check and hold no user data. Only the user waives the token, on loopback, and then no web page is let in, listed or not. An open request keeps the instance alive; when a client leaves, its streams close and its dispatch is cancelled ([D4]). `outbox.retry` keeps the message id.
- While an app lock is set, listeners and CLI runs are refused unless the user opted in on the host's page. Plugins with a listener or CLI entry never see locked chats. An adopted HTTP API that was on is opted in, as before, and the consent says so.
- A CLI run takes the single-instance guard without raising a window, boots the accounts' backends, writes only the plugin's bytes to standard output, and starts, beside the command's own plugin, only those that own hooks; a send that would park fails instead, since nobody can answer. What other plugins had waiting to be sent stays as it is, neither sent nor ended, and goes on once Parlo is open. Their schedules and a look for updates wait for the window too. A message that arrives during a run is told to the plugins that run, so one without a hook that works on new messages by itself misses it.

**Invariants, the HTTP API without the pace.** "Control the pace" is a switch of the host on the HTTP API plugin's page. It is on by default and stays as the user left it, until WhatsApp refuses a send for its rate (below).

- **Only the user turns it off,** in the host's control. Neither the plugin, an API client, an update nor adopted settings can. Turning it off takes a confirmation that names the numbers and says that WhatsApp can ban them, and the page goes on saying it while it is off.
- **What it lifts, for the HTTP API's sends only:** intervals, sending hours, quotas, breaks, the preparation (typing) and the smaller limit for people who never had a message. Batches, automatic answers and every other plugin keep their pace.
- **The daily ceiling on cold chats ([D5]) stays.** So that it does not surprise, the page shows it right beside the switch, where the user can change it, and the confirmation names it: "still at most N chats a day where nobody wrote in the last 24 hours, all plugins together".
- **What else stays:** one send at a time per account, in order; the guards; Stop; the plugin's caps on waiting items; the ledger, which these sends enter too.
- **WhatsApp's first refusal** for its rate stops the queue and turns the pace on again by itself. The notice says both, and the queue waits until the user resumes it.

**Invariants, sound and files:** the audio tap is bounded and lossy, sits at call setup, never on the device callback, and is installed only while its setting is on; the host shows a recording notice when it is first enabled and a mark on the call strip while sound is kept for anyone. A plugin that stops hears no more of a call that is up. A crash loses at most a second of a recording. The folder a plugin has before the user picks one is named at consent, and lies in `Parlo plugins/<id>` in the documents unless the plugin comes with Parlo. File paths never leave the folder the user granted, once links are resolved, nor reach Parlo's own folders or credential folders (`.ssh`, `.gnupg`, `.aws`, `.kube`, `.docker`). Only media and text types the host verified are opened, on a gesture; anything else is revealed.

**Invariants, answering by itself.** Off until the user, in the host's control, names one account and the numbers that may call it in. The host checks that list, not the plugin, an empty list answers nobody, and neither does an invitation that does not say who sent it. Only an invitation to a call among several people is answered this way, never a person calling one to one. The host joins with the microphone closed and the speaker silent, and a plugin can open neither. The recording mark is on. The transcript goes out as any plugin's send ([D5]), under its caps. Consent states the ban risk and that other people are recorded.

**To design: changing sound before it is sent.** A `transform` ([D4]) changes only text today: of a voice message or a file, the caption. For a plugin that cleans the noise of a voice message, or changes the voice, a verdict would also have to give back a file. It needs the bytes of a send's parts to be readable and a new file to be made from bytes, which are drafts of [D5b] and of this phase. What must hold: the ticket keeps the original until the send ended; the user can listen to the result before it goes, and send the original instead; guards look at what will leave; the file is written by the host's encoder, so a plugin cannot send something that is not sound under that name. Not covered: changing the sound of a call while it happens. A plugin only listens to calls.

**To design: a call's picture.** Frames of a video call handed to a plugin, for a recording with picture or a reader of what a shared screen shows. The same consent, the same notice when it is first turned on and the same mark on the call strip as for sound, in words that say "picture", and a permission apart from sound's: allowing one never allows the other. The tap is bounded and drops frames, never the call. What it costs was not measured: the spike measured only sound ([M13], [M18]). To settle first: whose picture (theirs, ours, a shared screen), encoded or decoded frames, how many a second and how large, the memory limit of [S10], and what a plugin may keep.

**Open:** for #59, tried before any code: whether adding a person to a one-to-one call on the phone reaches that person's linked device as an invitation it can answer, and whether it names who added them; and the clash with Parlo's one call at a time, which today declines a call to another account while one is up. SQL, only if the HTTP API plugin proves that `store.batch` is not enough; which types `open-external` verifies; relaying a CLI run into the running app.

### D7. Account policy (phase 7)

Draft, phase 7

**For:** guardian (#165). **Names:** `policy.request(account, { private, read-only })`, `policy.state`; capability `accounts:policy`; setting scope `account`.

**Invariants:** only the host's dialog activates a policy. Enabling the plugin asks about locked chats, so none is skipped in silence. `private` hides the account from the interface, notifications, search and every other plugin, and wipes other plugins' data for it. It ends only by removing the account and pairing it again; on an account already linked the dialog says so, says the local history is lost on the way out, and asks for the account's name typed and the app-lock password if one is set. It survives the plugin being disabled or removed. `read-only` makes the worker refuse sends, receipts and presence.

**Open:** what other plugins' app records may still say about a private account; speech in videos (whether `llm.transcribe` takes a video).

### D8. Open ecosystem (phase 8)

Draft, phase 8

**For:** other publishers, and whoever looks after many computers. **Names:** a list of revoked plugins, the managed profile. Plugins from a Git repository, repositories of many and the official one left this draft for [S9].

**Plugins of the Parlo team outside Parlo's releases.** Built, as the official repository ([S9]), but for one thing: they do not update by themselves. The owner decided on 2027-01-01 that every update from a repository waits for the user's click.

**Taking back a bad plugin.** Not built. A repository can leave a version or a plugin out of its index, and its row then says that the repository has it no more; what is installed goes on. A `revoked` list would also stop plugins already installed. Until then a bad version is answered by a higher one. Nor does Parlo help to find repositories: their authors name them to people.

**Invariants:** the official index is signed with an offline key, a key in reserve is compiled in, and an older index is refused. Another repository's key is pinned once it signs. An update from any repository waits for the user's click. A plugin with `process:exec`, a listener or `accounts:policy` never updates by itself, unless it comes inside Parlo and asks for nothing new ([S9]).

**Invariants, managed profile.** A file that names the plugins, versions, settings and widest permissions this computer accepts. It only narrows; it is honoured only from a folder that needs administrator rights; if it cannot be read, no plugin starts. No server, no telemetry. It limits Parlo, not the person: whoever holds a linked device has the whole history, so hiding a chat is a courtesy, not access control, and cutting a computer off means unlinking it from the phone.

**Open:** how the author of a repository changes its key. Today each person removes the repository and adds it again, and removes the plugins that came from it, with what they kept.

## Part III: Plan

### P1. Feature mapping

The coverage checklist, not contract. A phase starts by walking its rows, behaviour by behaviour, against the branch's docs file and its draft; a behaviour no draft carries goes into the draft before code is written. Core remainder in every row: none, except the temporary adoption table ([D3]). Declared settings are used by every row and not repeated.

| Feature (phase) | Host API used | Legacy adopted |
|---|---|---|
| `feat/remote-transcription` (3) | `message.stored`; `media.ensure-local`; `llm.transcribe`; `store`; `message-band`, `message-menu`, `chat-menu`; an app setting with `overrides = "chat"`; shares `parlo.transcript` (from phase 5) | tables `transcriptions` (dropped only once external tools left), `auto_transcribe_chats`; settings `transcription_llm_provider`, `transcription_model`, `transcription_auto`, `transcription_migration`, `transcription_provider`, `transcription_base_url`; delete keyring `transcription-api-key` |
| `feat/translation` (4) | hook `transform` (text, edit, media), `park` for the preview, `original?`; `message-band` with `on-demand`, `ui.refresh` when the language changes; `messages.read`, `llm.chat`; `ticket-band`, `composer-band`; `message-menu`, `chat-menu` with `store.set-setting` | table `parlo_translations_v2`; triggers `parlo_delete_translations_v2`, `parlo_delete_translations`; settings `translation`; account settings `translation_chats`; delete keyring `translation-api-key` |
| `feat/tone-guard` (4) | hook `guard` (text, edit), `on-error` named by its setting; `findings`, `outbox.withdraw`, `outbox.restore` (the rewrite); `llm.request`, `llm.chat`; `ticket-band`, `composer-band`, `settings-band`, `chat-menu`, `dialog`; `ui.toast` | tables `parlo_tone_guard` (rows become parked tickets), `parlo_tone_guard_scenarios`; triggers `parlo_tone_guard_chat_gone`, `parlo_tone_guard_scenario_chat_gone`; settings `tone_guard`; account settings `tone_guard_chats`; delete keyring `tone-guard-api-key`, `tone-guard-rewrite-api-key` |
| `feat/external-tools` (5) | `forward.destination` (rows with a prompt); `messages.read`; `media.ensure-local`; `list` setting with secret URLs, `http.fetch` multipart; `process.run`, `process.file` (`orca`, `orca-ide`, override `ORCA_CLI_COMMAND`), `host.sleep`; `composer.mention`; hook `intercept` with `mention`; `message.stored`; `timeline-band`, `message-band`, `chat-menu`, `chat-badge`; `outbox.send` (auto reply); `composer.compare-and-set`; `ui.copy`; reads `parlo.transcript` (optional). It sends to a tool without a click when a contact mentions one, in the chats where the user ticked that tool | tables `tool_notes`, `tool_mention_tools`, `tool_orca_chats`, `tool_mention_chats`; settings `external_tools`, `tool_mentions` |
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
- An external tool's answer is no longer copied by itself when the message box is in use: `ui.copy` needs a gesture (phase 5).
- MCP file sending needs a folder, from Settings or `ZAPFAST_MCP_FILE_ROOTS`; without one it reaches none. The host's switch replaces `ZAPFAST_MCP_ALLOW_APP_LOCKED` (phase 6).
- The MCP plugin speaks JSON-RPC 2.0 by itself over `serve`, without `rmcp` (phase 6).
- Speech in videos (#165) is decided with guardian (phase 7).
- Tone guard: "Send anyway" takes two clicks, the answer and Send (phase 4).
- A message sent from the phone passes no check.
- Not covered, by choice: a second window with only the board (Parlo draws in one viewport; lock, focus, curtain and speech would each need a second path); tabs that filter a chat by case; quiet hours, which belong to Parlo itself, as do large text beyond today's zoom (it stops at 2.0, so body text at 28 points and small text at 23; 32 points are needed, with nothing smaller in grey and one thing at a time on screen), speech that reads a chat aloud well, the way back to the last draft, a rehearsed update, a tested backup, a list of what was exported and a board of the company's computers. Each is an issue of its own, large text and speech first.
- A team plugin needs a server of its maker or of the company; without contact it says so, and two people may still answer in the same second (phase 5b).
- Modes are asked in about thirty functions of upstream, one condition each, the places that ask about locked chats today. It is the widest insertion of the plan: each is a line of its own (`.filter(..)` or `&& ..`), never an edited one, and a test compares the functions that ask about locked chats with the list, so a new one fails after a rebase until someone decides (phase 5b).
- Modes do not reach the phone: silencing the other chats there would mean changing the mute of each one at every switch (phase 5b).
- After WhatsApp refuses a send for its rate, the HTTP API's queue waits for the user; today it retries by itself, up to five times (phase 6).
- Sending to many under one ok can cost the user their number: nobody outside WhatsApp knows its limits, and pacing only lowers the rate (phase 5b).
- With its pace switched off, the HTTP API can send as fast as its clients ask, and a user can lose the number that way. The host warns, and stops at WhatsApp's first refusal, which may come too late (phase 6).
- At the default pace a batch is slow: 20 an hour, so 70 people take more than three hours (phase 5b).
- Out of scope: the phone as a remote earpiece for Parlo's calls (#61). It needs a mobile app, calls placed and answered from another device, and sound both ways over the network in real time; a plugin only listens to call audio.
- A plugin that holds a stream open is never idle; the Plugins page shows what each one uses (phase 5b).

### P3. Insertion points in upstream files

Everything else is in `src/plugins/`. Rows of phases 4 to 7 are drafts. Rows go through egui memory, not new fields of upstream's `View`. No two features may insert at the same place (FORK.md): the phase that writes an insertion records the unchanged upstream line that separates it from the branches' own, and `scripts/fork-sync.sh --stage trial` proves it. Each anchor ships, in its own phase, with a test that fails when it stops drawing. A `match` this adds on an upstream enum ends in an arm for later variants.

| File | Function | What | Phase |
|---|---|---|---|
| `src/lib.rs` | modules | `pub mod plugins;` | 2 |
| `src/main.rs` | `run` | `parlo plugin` commands | 1 |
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
| `Cargo.toml` | `[target.'cfg(not(any()))'.dependencies]`, a table of its own at the end of the file | Wasmtime crates (2); `crates/bundled-plugins`, the packages that come with Parlo, and the shared types of `plugins/sdk/` (3) | 2, 3 |
| `src/ui/settings.rs` | `sections`, in the way `llm_providers::with_section` does | the pacing page | 5 |
| `Cargo.toml` | `[workspace]` and the dependency, as `feat/http-api` has them | `crates/send-pacing`, the same copy as `feat/http-api` | 5 |
| `assets/fork-i18n/plugins.POTFILES` | new file | host strings | 2 |

No field is added to upstream's `Settings`, and `build.rs` is not touched. Precedents: `origin/feat/call-transcription:src/call_transcription/recorder.rs` (`tap`) and `origin/feat/mcp:src/main.rs` (`run_mcp`).

### P4. Phases

| Phase | Host | Plugins, and what else ships |
|---|---|---|
| 1 | this document and the spike | none |
| 2 | Part I except plugins that come with Parlo, in four slices (below) | the kit with SDK, one template and a sample plugin; the developer build |
| 3 | [D3]; plugins that come with Parlo, install from a file | pilot: remote transcription, as the plugin `transcription`. A fixup makes `feat/external-tools` also read the plugin's transcripts |
| 4 | [D4] | tone guard and translation, in the same release: apart, one of them would check or translate the wrong text |
| 5 | [D5]. First, `feat/plugin-host` takes the same copy of `crates/send-pacing`, with the same manifest lines at the same place, byte for byte, so git keeps one. Since `feat/http-api` left it is the only one | external tools, cross-account forward, message history, voice autoplay; external tools reads the transcripts the pilot shares, the first proof of shared records. Then the freeze at `0.1.0` ([S6]) |
| 5b | [D5b], the queue and the rule of modes first, since every later surface asks it | the modes; archive extension (its reminders are queue items); a receipt reader and, by another author, a collection list: a receipt read by one adds a finding to the other's send, and neither names the other; then the label batch; then the carrier, between two computers. The receipt reader starts by trying to read scanned PDFs inside a plugin, before anyone promises it. No branch waits for this phase, so it comes after 5 |
| 6 | [D6], built but for what the recorder account needs | HTTP API, MCP, call transcription, which took the place of their branches; then the recorder account, if its open questions allow it |
| 7 | [D7] | guardian |
| 8 | [D8]; the adoption table may go ([D3]) | none |

**Phase 2 in slices.** Each is a working whole, starts by rebasing `dev/plugin-host` onto `origin/fork-base`, brings its drawing tests, and ends with `--stage trial`.

1. **Thread:** development folder, manifest, consent with scope, `authorize` including locked chats, [S4] (turn limit, traps, restart, failures per kind, limiter), `ready`, `host`, `message-menu`, `ui.action`, `parlo plugin test`, minimal SDK and template. Done when the menu item appears right after enabling, its click reaches the plugin, and neither happens in a locked chat.
2. **Data:** host tables and marker, `store`, lifecycles, events after commit, `message.stored`, `message-band`. Done when a stored band paints after a restart with no instance running, and goes when its chat is cleared or the account is unlinked, also by official ZapFast.
3. **The pilot's needs:** declared settings with `description` and `overrides`, `provider`, `chat-menu` with a `Setting` item, translated text, `media.ensure-local`, `llm.transcribe`. Done when the pilot's first version transcribes one voice message on request.
4. **Hardening and authors:** Resume and the plugin's page, version skew ([M14]'s fixtures in the host's tests), fuzz targets, `validate|dev|logs`, the developer build. Done when someone who did not work on the host builds the sample from the template with Part I alone, a plugin suspended for three traps resumes from its page, and a plugin built against a newer API runs on this host.

**The host is a feature branch, not part of `fork-base`:** no other branch needs it, and a conflict in the base stops the whole sync chain while one in a feature does not. Phase 2 is built on `dev/plugin-host`, over `fork-base`. Once accepted it is pushed as `feat/plugin-host`, one commit over `fork-base`, and a pull request into `fork-base` adds it, last, to `FEATURES`, FORK.md's table and its Risk section. Later changes are `fixup!` pull requests into it. No branch depends on it.

**The contract is on `fork-base`,** with the kit: this document, the WIT and `parlo-plugin-types`, one copy of each. The host and every plugin sit over it and read it from there, so they cannot disagree on its text. No other branch changes those files. A change to the contract is therefore a `fixup!` pull request into `fork-base` first, then one into `feat/plugin-host`, and one into each plugin branch that it breaks. In between, a build may stop at a host that does not serve the new contract: open all of them before the first is merged.

**A plugin that a build carries is a branch of one folder.** There is none today. `feat/plugin-<name>` is one commit over `fork-base` that touches only `plugins/<name>/`, with its own workspace and `Cargo.lock`. There is no list of plugins, no shared lock and no shared CI file to edit, so two of them never conflict, and leaving one out of the build is leaving its branch out of `FEATURES`. It builds and is tested without the host.

**Coexistence.** A build has the old branch of a feature or offers its plugin, never both: while the feature is compiled in, the host hides the plugin that comes with Parlo and refuses it from anywhere else, except from the development folder, where adoption is off. One that was installed before stays in the list, off, with "this Parlo does the same without it"; its hooks hold no send, and it runs again in a Parlo without the feature. `release` can so carry both branches; a plugin shows up only once its feature's branch leaves `FEATURES`, as the branches of all nine plugins that come with Parlo have.

**Parity** is proven by a person, on a candidate build: a release build of `fork-base` merged with every branch in `FEATURES` except the one migrating, made without `PARLO_DROP_LEGACY`, because a copied profile shares the old keyring entries with the real one. There are two checks, on two profiles:

1. **What was there came along.** On a copy of a real profile that used the branch, without its link: `session.db` and its side files (`-wal`, `-shm`, `-journal`) are left out of every account, and the copy is never linked to a phone. The real Parlo is closed. In the copy the answers of external tools, the HTTP API, MCP and call recording are off. The person turns on the plugin in Settings and looks whether the settings, the choices of each chat, the transcripts, the translations, the held texts and the providers came along. They may use a provider on messages that are already there.
2. **It works on live messages.** On a fresh profile, linked as a new device.

Two copies of one linked session are never opened: they would spoil each other's keys. Only after both checks does the branch leave `FEATURES`.

**What the host costs the rebase** is not measured yet. On 2026-12-28 the nine branches changed upstream's files in 406 places (`git diff -U0 --diff-filter=M origin/fork-base...<branch> | grep -c '^@@'`; remote transcription 69) and the base in 69. At the end of phases 2 and 3 the same count is taken for the host, with the conflicts it had in the syncs since it began, and the owner sees both before approving phase 3. Starting budget: 150 places for the host with every phase in. A phase that would pass it stops and asks.

**Acceptance that later phases already owe.** Phase 4: killing the process after the ticket write, the verdict, the release, the row insert and the network call loses no text and sends none twice; under SQLCipher, killing it at each step of the tone guard conversion leaves, after the next start, exactly one parked ticket per old row, no old trigger, and nothing sent. Phase 5: no value above the ceiling can be saved from the page or a hand-edited file, except one adopted ([D3]); one above the second value is not saved without the confirmation; with sending hours from 06:00 to 20:00, a send can leave at 06:00; with Sunday closed, an HTTP API send queued on Saturday night leaves on Monday, across a daylight saving change too; a refusal never raises a limit; lowering a limit holds the very next send; a rate refusal from WhatsApp stops the paced sends and none leaves until the user says so. Phase 5b: killing the process at any point of a batch sends no part twice and none after its deadline; Stop pressed between two parts lets no other leave; a message from a recipient takes that part out; with a translation on, what leaves is what the review showed; and an automatic answer still finds room in the hour of a full batch. With "Work" on, a message and a call in an archived and in an unarchived "Personal" chat change nothing on screen, make no sound and move no count, and both are in the summary after the switch; the same in an exception and in a chat with no label do; "Mark all as read" leaves the "Personal" chats unread; a "Personal" chat cleared here or on the phone stays out of "Work"; killing or disabling the plugin never leaves a chat without a way to reach it. Phase 6: neither the plugin, a request, an update nor adopted settings turn off the pace of the HTTP API; without the confirmation it stays on; off, the ceiling on cold chats still holds, and the page and the confirmation show its number; off, it is still off after a restart, and the page still warns; its sends leave one at a time and in order, pass the guards and enter the ledger, and a batch or an automatic answer of the same account is paced as before; Stop holds what has not left; WhatsApp's first refusal stops the queue, turns the pace on and says so, and nothing leaves until the user resumes, then at the pace. Every phase: each invariant of its draft has a named test.

**End state.** `FEATURES` holds `feat/plugin-host` and nothing else; `release` is the base plus that branch. The official plugins are in `drecchia/parlo-plugins`. A new feature is a plugin. Until the pilot reaches parity, one that the API cannot carry yet may still start as a `feat/<name>` branch; after that, plugins only. Archive extension, guardian, voice autoplay, the recorder account, the label batch and the modes wait for their phases and never become branches of Parlo's own code.

[S1]: #s1-model-and-architecture
[S4]: #s4-runtime-lifecycle-isolation
[S5]: #s5-threat-model-capabilities-and-consent
[S6]: #s6-host-api-and-versions
[S7]: #s7-ui
[S8]: #s8-data
[S9]: #s9-distribution-and-developer-workflow
[S10]: #s10-starting-values
[D3]: #d3-legacy-adoption-phase-3-outside-the-contract-only-official-plugins-see-it
[D4]: #d4-send-pipeline-and-what-tone-guard-and-translation-need-phase-4
[D5]: #d5-chat-extensions-plugin-sends-shared-records-phase-5
[D5b]: #d5b-working-together-phase-5b
[D5c]: #d5c-plugins-that-need-each-other-on-paper
[D6]: #d6-listeners-command-line-calls-files-phase-6
[D7]: #d7-account-policy-phase-7
[D8]: #d8-open-ecosystem-phase-8
[P1]: #p1-feature-mapping
[P4]: #p4-phases
[M13]: #runtime-spike
[M14]: #runtime-spike
[M18]: #runtime-spike
