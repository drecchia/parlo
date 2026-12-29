---
name: review-parlo-plugin
description: Hostile review of a Parlo plugin before anyone else runs it - what the consent page promises against what the code does, what leaves the computer, locked chats, logs, work done or paid twice, and texts that pass for Parlo's own. Use before a plugin is published, installed or updated, to audit someone else's plugin or `.parlo-plugin` file, or to judge a pull request that touches one. Also for "revisa esse plugin", "esse plugin é seguro?", "posso instalar isso no Parlo?", "vê se o plugin vaza alguma coisa". It reads and reports; it does not fix.
---

# Review a Parlo plugin

The user decides from one consent page. This review answers whether that page tells them the truth, and what it costs them when things go wrong. S4 to S8 of `docs/PLUGINS.md` are the rules, and D4 for a plugin with `[[hooks]]`. Do not install the plugin in the user's Parlo, and change none of its files.

## 1. Is the source what is in the package?

Read `Cargo.toml`, `Cargo.lock` and any `build.rs` first: building runs them on this computer. Then build a copy, since building writes in the folder. `package.py` finds the SDK by the path in the plugin's `Cargo.toml`, which is relative, so a copy needs one of these:

- **A plugin of this repository**: copy the checkout, not the folder. `git worktree add --detach <scratch>/parlo <branch>`, then `python <scratch>/parlo/plugins/sdk/scripts/package.py <scratch>/parlo/plugins/<name> --out <scratch>/built`. At the end, `git worktree remove --force <scratch>/parlo`.
- **Any other**: copy its folder to `<scratch>/copy`, outside this repository. In the copy, where a `Cargo.toml` has `parlo-plugin` or `parlo-plugin-types` with a `path`, write the absolute path of `plugins/sdk/parlo-plugin` or `plugins/sdk/parlo-plugin-types` of this checkout, with `/`. One with `git` stays as it is. Then `python plugins/sdk/scripts/package.py <scratch>/copy --out <scratch>/built`.

Compare the `plugin.wasm` inside `<scratch>/built/<id>-<version>.parlo-plugin`, a zip, with the one in the package under review. Equal bytes confirm the source. Different ones prove nothing by themselves: they also change with the system, the compiler and the folder the SDK is in, so a package built in another checkout differs from yours. Then say that the source was not confirmed. Without a package or without the source, say which one you reviewed. For a branch `feat/plugin-<name>`, also check that it changes nothing outside `plugins/<name>/`: `git diff --name-only origin/fork-base...<branch>`.

## 2. Read for harm

- **Consent.** Find the line of code that uses each entry of the manifest. An entry without one is asked for nothing, and a later version could use it without asking again. Does the description say what is sent, to whom, and what it may cost?
- **Ways out.** Follow content from each way in to the provider, to a link in a band, to the log (`expect`, `{:?}` and panics print there too), and to records. One owned by the app outlives the deleted message, the cleared chat and the locked one.
- **Updates.** Compared with the version people have: what does it do now with permissions they gave before? Nobody is asked again when nothing new is asked for.
- **Twice.** At each `.await`, end the instance and start again. What is counted, sent or paid twice, and what bounds it? What does a burst of a thousand messages do?
- **Text from strangers.** Empty, huge, or written to look like Parlo or to steer a model.
- **Every language.** Read each file of `i18n/` against the English source. A translation can claim what the source does not ("Verified by Parlo"), and most users see only that one. Name the languages you could not judge.

## 3. Reproduce each finding

A reading is a guess until it runs. In a scratch copy, use the first that can show it:

- **A stand-in.** Point the `parlo-plugin` dependency at a small crate of the same name that you write: the types again from `plugins/sdk/parlo-plugin-types`, `Plugin` and `Delivery`, an `export!` that does nothing, and `store`, `ui`, `media`, `llm`, `log`, `has` and `spawn` over maps in memory. Then a native test calls the real handler: the same delivery twice, an empty text, a call that fails with `gone`, and afterwards looks at what the maps still hold.
- **A story**, when you have a Parlo that plays them (`plugins/README.md`, "Testing it"): locked chats, restarts, what a band says.

Keep the input and the output for the report. What you could not reproduce stays in it, marked "read, not run".

## 4. Report

Order by harm: **P1** content or money goes where consent does not say, the user is deceived, or data is lost; **P2** more is asked, kept, logged or repeated than needed; **P3** the rest a user would notice.

```markdown
**Verdict: publish | fix first | do not install.** The reason, in one sentence.
What it can do, in the user's words.
## Findings
1. **P1, `file:line`: what goes wrong.** Input, then result. Reproduced by ... | read, not run. Fix: the smallest change.
## Checked and sound
## Not checked
```

"Not checked" is never empty: whether the package is the source, which languages, what was read but not run.
