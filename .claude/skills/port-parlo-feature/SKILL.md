---
name: port-parlo-feature
description: Turns a feature that lives on a `feat/*` branch of the Parlo fork into a plugin, with nothing lost for whoever uses it - PARITY.md, core crate, gaps in the API, component, stories, translations, and the user's old settings and data. Use to start, continue or update such a port, to bring over what changed on the branch since, to list what the API still lacks for a feature, or to say whether a branch can be dropped. Also for "porta a feature X para plugin", "migra o feat/translation para plugin", "o que falta para o plugin ficar igual ao branch", "já dá para tirar o branch?". For a plugin with no branch behind it use create-parlo-plugin.
---

# Port a Parlo feature

Somebody uses this feature every day, on a branch that will be deleted. The port is done when that person would not notice, or was told what changes. So the order is: write down what exists, then decide who carries each part, then code.

The port is made on a branch `feat/plugin-<name>` over `origin/fork-base` that touches only `plugins/<name>/`, and published from `drecchia/parlo-plugins`, where Parlo's own plugins live. `plugins/README.md` says how to build and test, `docs/PLUGINS.md` is the contract and the plan, and create-parlo-plugin has what is easily missed in any plugin. This skill has only what a port adds.

`plugins/transcription`, in `drecchia/parlo-plugins`, is the finished example: `PARITY.md`, `core/`, `component/`, `tests/`. Features that wait for later phases may have their `PARITY.md` and their core already, so look there before you start anything. Below, `<feature>` is the old branch's name and `<name>` the plugin's folder; they differ only for `feat/remote-transcription`, now `plugins/transcription`.

## 1. Fix the source

Work in a worktree of the plugin's branch, a new one from `origin/fork-base` when there is none, and read the old one with `git show`, without a checkout of it:

```sh
git fetch origin
git rev-parse origin/feat/<feature>
git diff --stat origin/fork-base...origin/feat/<feature>
```

If a `PARITY.md` exists, it names the commit it was read from. Run the `git diff` it gives, or `git diff <commit> origin/feat/<feature> -- <the feature's files>` when it gives none: what it prints is the work, in the file and in the code. When both are at the same commit, go to the first step that is not done. A rebased branch has new commits for the same content, so judge by the diff, not by the hash.

Read, in this order: the feature's row in P1 of `docs/PLUGINS.md`; its document on the branch (`git show origin/feat/<feature>:docs/<FEATURE>.md`; `git ls-tree --name-only origin/feat/<feature> docs/` lists them); then the code.

Done when: you have the full commit hash that everything after this refers to.

## 2. Write PARITY.md before any code

Put it in `plugins/<name>/`. The code of the branch mixes the feature with Parlo's window, worker and database, and whoever starts by copying it finds the forgotten half when a user does. The file has:

- the source commit, and the `git diff` command that shows what to port again;
- where each file of the branch goes, or why it goes nowhere;
- every behaviour a user can see, one row each, with what carries it: the manifest, a call, a rule the host keeps, the core, or **nothing yet**;
- "Changed" on whatever a user would notice as different, also where it is better;
- what the API lacks, numbered, so that specs and code can point to it.

Behaviours hide in these places, so go through each: the branch's document; its texts, in `assets/<feature>/i18n/pt-BR.po` or, for a branch without that file, in `assets/i18n/` and the code, each of which belongs to some row; the tests' names; the settings, with their defaults and when they are greyed out; every error and the text it shows; the numbers (how many at once, how long, what is dropped); what happens when Parlo closes in the middle, a message is deleted, a chat is cleared or locked, an account is unlinked; the keyboard and the screen reader; and what an older version left behind.

Done when: every text and every setting of the branch is in some row, and no row says "etc.".

## 3. Settle the gaps

For each "nothing yet", look in Part II of `docs/PLUGINS.md` and in `docs/specs/`, where each spec has a section "Every gap" that answers the numbered lists. Then one of these:

- **The contract has it after all.** Fix the row.
- **A draft has it.** Write its name and phase. The component waits; the core does not.
- **No draft has it.** It goes into the draft before anyone writes code (P1). The skill extend-plugin-host, on `feat/plugin-host`, is for that.
- **It could be left out or changed.** That is the owner's decision, not yours. P2 has the differences already accepted. Ask with the cost for the user in one sentence.

Do not get around a gap, with a record that stands for a missing event or a text that tells the user to do by hand what the branch did alone. It hides the gap from the people who can close it, and it becomes the behaviour.

Done when: each gap has a draft, a decision of the owner, or a question to the owner that you asked.

## 4. Move the logic into a core crate

`plugins/<name>/core`, with the manifest of `plugins/transcription/core/Cargo.toml` as the model. The workspace is the plugin's own, `plugins/<name>/Cargo.toml`, with its own `Cargo.lock`. It depends on `parlo-plugin-types`, never on `parlo-plugin`: it makes no call, reads no clock and touches no disk. It takes deliveries and answers, and gives back the calls to make. That is what lets a test stop it after each call and start it again, which no other test can do for a restart.

- Keep the branch's names and order of functions where you can, or the next `git diff` of the branch will be hard to follow.
- Bring the branch's tests with the code they test. They are the record of the bugs already fixed.
- Leave out what the host does now: drawing, HTTP, keys, the database, deleting with the message, translating.

Done when: `cargo test` in `plugins/<name>/` passes, with a test for each row the file gives to the core, one that stops at every call, and one that delivers the same thing twice.

## 5. Write the component

Only when the contract has every call it needs. `plugins/<name>/component` turns the core's requests into calls, each in a task of its own, and nothing else: see `plugins/transcription/component/src/lib.rs`. A decision made here is a decision no test sees. Then the manifest.

Translations come from the branch, not from you: `python plugins/sdk/scripts/import-translations.py . <name>` brings every language the branch has. A text you changed counts as new, so change the wording only with a reason.

Done when: `python plugins/sdk/scripts/package.py plugins/<name>` builds it.

## 6. Prove the parity

1. In `plugins/<name>/`: `cargo test --locked`, and `cargo clippy --locked --workspace --all-targets -- -D warnings`.
2. Stories in `plugins/<name>/tests/`, and the checks of "Testing it" in `plugins/README.md`.
3. At the end of `PARITY.md`, a checklist for a person, of what no test shows: what it looks like, a real provider, the phone, two accounts.

The last word is the parity trial of P4: a person, on a candidate build, with a copy of a real profile without its link and then a fresh profile linked as a new device. You prepare it and cannot pass it. Say "ready for the trial", never "at parity", and leave the boxes empty.

Done when: every row that is not "nothing yet" points to a test, a story or a line of the checklist.

## 7. Prepare the adoption of what the user has

Only the host moves old settings, tables and keys (D3). Do not look for a way to read `settings.json` or the archive from here. What the port owes is the information, in a section of `PARITY.md`:

- every setting, table, trigger, meta key, keyring entry and folder of the branch, checked in its code against the last column of P1;
- the declared setting that receives each old one, and the record each old row becomes, with its fields;
- what is lost, and what the user is told;
- how the plugin shows adopted data: the rows arrive after it was enabled, so its bands must be drawn when they do.

Try it on made-up data only. A real archive holds someone's messages, and a mistake there cannot be taken back.

Done when: someone could write the row of the table in the host from this section alone.

## 8. The branch, and the report

`git diff --name-only origin/fork-base...HEAD` must list only files of `plugins/<name>/`. A change the port needs elsewhere (the SDK, the host) is a pull request of its own, merged first. The skill fork-release publishes the branch; that is the owner's decision.

State the phase the port waits for, the rows that changed for the user, the gaps still open, and what was not verified. The branch leaves the fork only after the trial, and by the owner's decision (P4, "Coexistence"): until then Parlo hides the plugin, and a fix on the old branch must come here too, which is what the commit in `PARITY.md` is for. Then have it read with review-parlo-plugin.
