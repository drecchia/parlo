---
name: extend-plugin-host
description: Adds a host function, event, hook, anchor, component, setting type or capability to Parlo's plugin host, in `src/plugins/`, with its draft, the contract, permissions, limits and tests. Use when a plugin needs something the API does not offer, when a phase of docs/PLUGINS.md starts, or when `plugins/sdk/wit/plugin.wit` or the crate `parlo-plugin-types` must change. Also for "o plugin precisa que o Parlo ofereça X", "adiciona uma função no host", "nova âncora para plugin", "expor X para os plugins". To write a plugin with what exists, use the skills create-parlo-plugin and port-parlo-feature.
---

# Extend the plugin host

Every name you add is a promise to plugins you will never see, and a door to someone's messages. It is cheap to add, and expensive to take back. So the need comes first, then the rules, then the code.

`docs/PLUGINS.md` is the design; the sections named here (S5, D4, P3) are its sections. `AGENTS.md` has the rules for Parlo's code, `FORK.md` those of the branches, and the skill fork-release the order for publishing. The contract, the SDK and the template are in `plugins/sdk/`, on `fork-base`; the host in `src/plugins/`, on `feat/plugin-host`; each of Parlo's own plugins in `plugins/<name>/` of `drecchia/parlo-plugins`.

## 1. Find the plugin that needs it

Name the plugin and the behaviour: a numbered gap in `plugins/<name>/PARITY.md`, or a row of P1. Without either, stop: the design lists no name that nobody uses ("Spec").

Then look for the smaller answer:

- A field more on a request, an answer or an event that exists (S6).
- A rule the host keeps by itself, with nothing for the plugin to call. Whatever must hold when the plugin is broken or malicious belongs here.
- A name a draft already has: Part II, and `docs/specs/`, which is newer where the two differ.

Done when: you can finish the sentence "without this, `<plugin>` cannot ...", and none of the three does it.

## 2. Write the draft and its invariants

Before code, in the D section of its phase, by the rules under "Spec". Answer each of these, in the draft or in the doc comment of the WIT:

- Which capability? Does it read, is it an exit, or both? What does the consent page say, in the user's words?
- What does it answer for a locked chat, and for one outside the scope? What while the app is locked?
- What if the message, chat or account goes away during the call? If the instance ends during it? If the same request comes twice?
- What is the largest request, answer, number and wait? The values go in S10.
- What does a plugin see on a Parlo that lacks it?

Done when: the owner has seen the draft, or it was there already and you changed no invariant.

## 3. Change the contract

It has one copy: `plugins/sdk/parlo-plugin-types/src/lib.rs` for the JSON and `plugins/sdk/wit/plugin.wit` for the functions. Parlo builds with the first (`crate::plugins::types`), and so does every plugin. Both belong to `fork-base`, so a change to them goes there, and the host's half to `feat/plugin-host`.

The API is JSON in strings: what does not fit compiles on both sides and fails only when a plugin runs.

Which package and version a change goes to is in S6, "Versions". What is easily missed:

- **The kernel is frozen.** No function of `parlo:plugin` changes or goes, and `plugins/sdk/parlo-plugin/tests/frozen.rs` fails when one does. A name starts as a draft. One that reaches parity joins the kernel as a new function, and that raises the patch in several places at once: the `package` line of the WIT, `API` in `src/plugins/manifest.rs`, `is_draft` in `src/plugins/runtime.rs`, and a copy of the WIT's kernel under `tests/frozen/`. `api` in a manifest is raised only by the plugin that calls it.
- **A draft interface is a package of its own, in the same file:** a nested `package parlo:draft-<name>@0.0.N { ... }` in `plugin.wit`, imported by the world. The SDK's `wit_bindgen::generate!` needs `generate_all` for it. `link.rs` must link the function under that package and version, not under `PACKAGE`; until it does, `host.has` says no and a call traps.
- **A new field in a shared struct breaks every plugin core that builds it by hand,** also when the JSON stays compatible. Run `cargo test` in the folder of each and correct it on its branch.

Give the SDK its typed call or handler (`plugins/sdk/parlo-plugin/src/lib.rs`) in the same change.

Done when: Parlo, the SDK and `plugins/sdk/sample` build with the change.

## 4. Build it

New code in new files under `src/plugins/`. Follow what is there: `media.ensure-local` for a call that asks the worker, `store.get` for one that reads, `message.stored` for an event, `message-band` for an anchor. The compiler finds the `match`es; it does not find these:

| Adding | Also |
|---|---|
| a function | `Function` with its `ALL` and `path`, in `src/plugins/runtime.rs` |
| an event, a hook or an anchor | `EVENTS`, `HOOKS` or `ANCHORS` in `src/plugins/manifest.rs`; an anchor also `Anchor::ALL` in `src/plugins/ui.rs`; a hook also its handler in the SDK, and what happens to the send when it fails or is late (D4) |
| a component | `COMPONENTS` in `src/plugins/host/api.rs`; the checks in `src/plugins/ui/tree.rs` |
| a capability | `CAPABILITIES` in `src/plugins/manifest.rs`, with `reads`, `exit` and the sentence of the consent page; `Outcome` in `src/plugins/consent.rs` |
| a text Parlo shows | `assets/plugins/i18n/pt-BR.json`; a new source file that translates, `assets/fork-i18n/plugins.POTFILES` |
| anything a story should play | `src/plugins/story.rs` and `src/plugins/story/script.rs`, and "Testing it" in `plugins/README.md` |

**`authorize` on every path.** One check at the door is not enough, because the answer changes while things wait. Ask before the call; again in the worker, which knows what is in the chat now; again after every wait, before the result is used; before a delivery leaves; and at every draw. `Asked::transcribe` in `src/plugins/host/api.rs` shows why: it asks for the file a second time, since the chat may have been locked after the blob was given. A list asks for each item. What is not there and what may not be seen get the same answer, `out_of_scope()`, or the refusal itself tells a plugin which chats are locked.

**Limits before the work.** Check a size before you parse, copy or allocate, and count what the host holds for the plugin. The mistake that comes back is a limit on the wrong side of a step that makes things grow, such as filling in a label or unpacking a file.

**Parlo never waits for a plugin.** S1 and S2 have the rule. Damaged plugin data is logged and set aside: it must not stop an account from opening.

**`host.has` tells the truth.** It answers for functions from `Function::ALL`, for events, hooks and anchors from the manifest's tables, for components from `COMPONENTS`. A name goes in there in the same commit as its code, never before: a plugin that hears yes will call it.

Done when: each question of step 2 has a line of code you can point to.

## 5. Test what a user would notice

`nothing_reaches_a_locked_chat_or_an_account_out_of_scope`, in `src/backend/worker/plugins/tests/pilot.rs`, goes through every function and anchor. Give it a real request for yours, not a `continue`. Beside it:

- the chat cleared, or the account unlinked, during the call;
- the instance ending before the answer, and the delivery coming again;
- one more than each limit;
- for an anchor, a test in `src/backend/worker/plugins/tests.rs` that sees it drawn, and fails when upstream moves the place where it is (P3);
- for a new reader of what plugins write, a round in `src/plugins/fuzz.rs`;
- a newer plugin on an older host and the reverse, in `src/plugins/story/tests.rs`, if the shape of a delivery changed.

The fixtures in `tests/fixtures/plugins/` are built packages. The one named `-published` is what an earlier release shipped, and is never built again. After a change of the drafts they use, build them again with `python plugins/sdk/scripts/package.py` in the tree that has the plugin, and copy the files.

```sh
cargo test --locked --lib plugins
cargo test --locked --test translation_sources
```

On Windows set `PERL` first (fork-release, "Build the binary"). The full gate is in `AGENTS.md`.

Done when: they pass, and the test of the locked chat fails if you take out your `authorize`. Try that once.

## 6. Touch upstream as little as possible

`FORK.md`, "Rules that keep the rebase cheap", has the rules, and P3 the insertion points. Look at what the `feat/*` branches add at the same place before you choose yours, and record the separating line in P3.

Commit, then try the assembly of `release`. It moves no branch:

```sh
scripts/fork-sync.sh --stage trial feat/plugin-host
```

While `feat/plugin-host` is not in `FEATURES` of that script, the target is `fork-base`. P4, "What the host costs the rebase", has the command that counts the insertions, and the budget. Past it, stop and ask.

Done when: the last `trial:` line starts with `trial: pass`, and P3 has your row.

## 7. Leave the document true

In the same pull request: the draft says what was built, S10 has the values, P2 what the user will find different. Then the plugin of step 1 uses it, on its branch, and closes its gap in `PARITY.md`. Until then you have an API that only its author has tried.
