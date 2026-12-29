# parlo

Downstream fork of [crmne/zapfast](https://github.com/crmne/zapfast) (MIT).
It carries features the upstream declined, kept as separate branches rebased
onto each upstream release.

```
main ── fork-base ──┬── feat/mcp ──────────────────┐
  (upstream) (base) ├── feat/remote-transcription ─┤
                    ├── feat/external-tools ───────┼── release
                    ├── feat/http-api ─────────────┤
                    ├── feat/message-history ──────┤
                    ├── feat/call-transcription ───┤
                    ├── feat/translation ──────────┤
                    ├── feat/cross-account-forward ┤
                    ├── feat/tone-guard ───────────┤
                    ├── feat/plugin-host ──────────┤
                    └── feat/plugin-<name>, ... ───┘
```

`fork-base` is the base of the fork's development: one commit over `main`,
and every feature is one commit over it. A worktree of a feature therefore
has what the base carries (the agents' skills in `.claude/`, the scripts, the
fork's workflows). The script names the base in one place, `BASE=` in
`scripts/fork-sync.sh`.

| Branch | Content | Origin |
|---|---|---|
| `main` | Exact mirror of `upstream/main`. Never commit here: a ruleset blocks every push, and only the `Mirror main` workflow updates it. | crmne/zapfast |
| `fork-base` | The base, one commit over `main`: this file, `scripts/fork-sync.sh` with its self-test, the workflows (`.github/workflows/fork-sync-main.yml`, `fork-sync-base.yml`, `fork-release.yml`, `fork-pr.yml`, `fork-windows.yml`, `fork-linux.yml`), the agents' release skill (`.claude/skills/fork-release/`), Parlo's identity (`src/brand.rs`, `packaging/parlo/`, see "Identity"), and Settings > Providers: one list of language model providers (name, type, OpenAI-compatible endpoint, API key in the OS keyring bound to the endpoint's origin) with an internal API for the features to pick one by id. No feature reads it yet. Strings in every language through its own catalogs. See `docs/LLM-PROVIDERS.md`. And the kit for plugins, new files only: the SDK, the shared types, the WIT, the template, the scripts (`plugins/sdk/`), a sample (`plugins/sdk/sample/`), the author's guide (`plugins/README.md`), the contract (`docs/PLUGINS.md`, `docs/specs/`) and the skills to create, port and review one. See "Plugins". | [#109](https://github.com/drecchia/parlo/issues/109) |
| `fork/rerere` | Shared `git rerere` cache: conflict resolutions the script replays. Written by the script, never by hand. | — |
| `feat/mcp` | `zapfast --mcp`: MCP server over stdio, plus a private socket to the open window. See `docs/MCP.md`. | [cassiomiller10-hash/zapfast-mcp](https://github.com/cassiomiller10-hash/zapfast-mcp) |
| `feat/remote-transcription` | Manual transcription of voice messages through an OpenAI-compatible provider (OpenAI, Grok, Gemini, local). Key in the OS keyring. | [crmne/zapfast#142](https://github.com/crmne/zapfast/pull/142) |
| `feat/external-tools` | Forward dialog sends selected messages (text, images, video, audio) to a webhook or an Orca bot; the answer returns as a draft. See `docs/EXTERNAL-TOOLS.md`. | — |
| `feat/http-api` | HTTP API, off by default: other programs queue text, photos, videos, audio and voice messages to a chat. Settings sets the address (`127.0.0.1` by default) and the port; bearer token in the OS keyring; `GET /swagger.json` describes it. No throughput control yet ([#7](https://github.com/drecchia/parlo/issues/7)). See `docs/HTTP_API.md`. | [#7](https://github.com/drecchia/parlo/issues/7) |
| `feat/message-history` | Off by default: keeps what others delete for everyone and every earlier version of an edited message (ours too), if this device had received it first, in the encrypted archive (`message_revisions`). The bubble's menu shows the original under it, an edit as a word diff, and every version in a dialog. Downloaded media of a deleted message stays in the cache; nothing is fetched afterwards. Settings sets the retention (7, 30 by default, 90 days, never, or a number). No network access. See `docs/MESSAGE-HISTORY.md`. | [#46](https://github.com/drecchia/parlo/issues/46) |
| `feat/call-transcription` | Two switches, both off by default. Recording, behind a consent warning (LGPD), records the voice of the calls that run on this computer through a non-blocking tap on the call's audio (Opus, mono or stereo); on its own it sends nothing. Transcription, which needs recording on, sends each recording after the call to an OpenAI-compatible provider (OpenAI, Grok, Gemini, local), in ten-minute parts. Audio, details and a Markdown transcript go to a folder the user picks (`account-<id>/<contact>/<date>_<call id>`); the transcript previews under the call in the chat and on the Calls page, and a chat's menu lists its recorded calls (play, save a copy, open the transcript). Pause on the call screen. Key in the OS keyring. Strings in every language through the feature's own catalogs. See `docs/CALL-TRANSCRIPTION.md`. | [#58](https://github.com/drecchia/parlo/issues/58) |
| `feat/translation` | Translation of messages through a language model (OpenRouter or an OpenAI-compatible endpoint), off by default. Per chat, what arrives shows translated under each message on screen, and what we send is held, translated and sent with or without our approval; any message can also be translated on demand from its menu, shown only. Key in the OS keyring. Strings in Brazilian Portuguese through the feature's own catalogs. See `docs/TRANSLATION.md`. | [#77](https://github.com/drecchia/parlo/issues/77) |
| `feat/cross-account-forward` | With two or more accounts linked, the Forward dialog picks the account to send from. To another account the messages go out as new messages from it (that account's session cannot forward natively): text, photos, videos, audio and voice messages, documents (caption, type and file name kept) and locations; media missing from the cache is downloaded first by the source account. Polls, stickers, view-once, live locations, contact cards and interactive messages are refused with their kinds named. The copies arrive without the Forwarded label. No setting, no storage of its own. Strings in Brazilian Portuguese through the feature's own table. See `docs/CROSS-ACCOUNT-FORWARD.md`. | [#94](https://github.com/drecchia/parlo/issues/94) |
| `feat/tone-guard` | Tone guard, off by default: each text we send in a guarded chat (every chat, or those turned on from the chat list's menu) is first classified (jev by default) against a communication scenario written in Settings, which a language model compiles into the classifier's prompt on save. A rejected text is not sent: it stays above the composer in red with the reason, kept in the encrypted archive across restarts, with Delete, and, in the mode that allows it, Rewrite, whose suggestion goes to the message box once approved and is checked again when sent. Texts go out in the order they were sent. A text the classifier cannot judge is blocked by default, or sent unchecked when Settings says so. OpenAI-compatible endpoints (OpenRouter by default), keys in the OS keyring, each sent only to the endpoint it was saved for, mentions masked before they leave. Strings in every language through the feature's own catalogs. See `docs/TONE-GUARD.md`. | [#98](https://github.com/drecchia/parlo/issues/98) |
| `feat/plugin-host` | The runtime for plugins inside Parlo (`src/plugins/`, Wasmtime) and Settings > Plugins: what a plugin may do, the user's consent, its data, and the checks before a send. See `docs/PLUGINS.md`. | [#166](https://github.com/drecchia/parlo/issues/166) |
| `feat/plugin-<name>` | One plugin each, in `plugins/<name>/` and nowhere else: `feat/plugin-transcription`, `feat/plugin-translation` and `feat/plugin-tone-guard`, which will take the place of the branches of the same features. See "Plugins". | [#166](https://github.com/drecchia/parlo/issues/166) |
| `release` | Disposable: `fork-base` + a merge of every `feat/*` branch above. Builds come from here. Default branch of the repository. | — |

Each `feat/*` branch is one commit over `fork-base`. A branch is synced and
merged into `release` once it is in `FEATURES` in `scripts/fork-sync.sh`.

The base used to be called `fork/tooling`; the `backup/*` tags from before
the rename (`backup/pre-base-migration/fork-tooling`, for one) keep the old
name. A clone from before the rename catches up with:

```sh
git fetch origin --prune
git switch -C fork-base origin/fork-base
git branch -d fork/tooling                 # the old local branch, if any
git branch -u origin/fork-base <branch>    # each branch that tracked it
```

If `git branch -d` refuses, the local `fork/tooling` holds commits that were
never pushed: put them on a `dev/*` branch first (`git switch -c dev/<topic>
fork/tooling`, then a pull request as below), and delete it after.

## Sync with upstream

Three workflows, in a chain, so that a failure says which part failed:

1. **`Mirror main`** (`.github/workflows/fork-sync-main.yml`, twice a day at
   06:17 and 18:17 BRT, or *Run workflow*): fast-forwards `main` to
   `crmne/zapfast@main`, pushing with the `SYNC_DEPLOY_KEY` deploy key, the
   only bypass of the ruleset on `main`. It takes seconds and fails only when
   upstream rewrote its history or the key stopped working. It is the only
   part of the fork that talks to upstream: the script takes `main` from
   `origin/main` alone. Every run then starts the second workflow.
2. **`Rebase base`** (`.github/workflows/fork-sync-base.yml`, started by
   the first, by the merge of a pull request into `fork-base` or a `feat/*`
   branch, or *Run workflow*): the self-test, then
   `scripts/fork-sync.sh --stage base`, which rebases `fork-base` alone
   onto `main`, folds its `fixup!` commits, and pushes it when it changed.
   Nothing is built, so it takes minutes, and the fork's own base moves to
   the new upstream whatever state the features are in; the features follow
   it in the next `Build release`. A failure means
   `fork-base` conflicts with the new upstream, is two commits, or the
   script is broken, and opens (or comments on) the `fork-sync` issue. Then
   `scripts/fork-sync.sh --stage outdated` checks whether `release` lacks
   `main` or the tip of any branch in `BRANCHES` (the base and `FEATURES`);
   if it does, the workflow starts the third one, and its summary names what
   was missing. When that start is the step that failed, `fork-base` is
   already pushed: start the third by hand,
   `gh workflow run fork-release.yml -R drecchia/parlo`.
3. **`Build release`** (`.github/workflows/fork-release.yml`, started by the
   second, or *Run workflow*): one step per stage of `scripts/fork-sync.sh`,
   so the red step is the answer:

   | Step | A failure means |
   |---|---|
   | Self-test of the sync script | the script itself is broken |
   | Rebase the base onto main, the features onto the base | a branch conflicts with the new upstream, or a pull request was squash-merged without its `fixup!` title and the branch is two commits |
   | Merge the features into release | two features conflict with each other, or both declare the same dependency: no conflict in git, and `error: duplicate key` from cargo |
   | Clippy, Tests | a feature's code no longer passes on the new upstream |
   | Plugins | a plugin in `release` no longer passes its tests or its stories, or no longer builds with the SDK, or the plugin host refuses its package; the line `plugins: FAIL` names each. With no plugin in `release` it does nothing |
   | Push release and the branches | a branch changed during the run: run it again |

   The rebase stage replays each feature from `main` onto the rebased base,
   and drops on the way the feature's copy of the base's commit (and of its
   fixups), recognised by its subject. So a feature follows the base whether
   it sat on `main`, on an older base that `Rebase base` has since
   replaced, or on the current one, and stays one commit. A run with nothing
   new changes no SHA and pushes nothing: the merge commits take their dates
   from the commits they join.

   Nothing on GitHub changes before the push step: `release` keeps its last
   good version, and the workflow opens (or comments on) an issue labelled
   `fork-sync` that names the stage.

`Rebase base` and `Build release` share one queue (concurrency group
`fork-release`): both push `fork-base`, so one runs at a time.

The merge of a pull request into a `feat/*` branch or `fork-base` starts
`Rebase base` itself, which starts `Build release`: the branch's tip is no
longer in `release`. A pull request closed without a merge starts nothing.
The cron cycle and a start by hand still work. To rebuild at once with
upstream's news as well, run the chain from its start:
`gh workflow run fork-sync-main.yml -R drecchia/parlo`. Starting
`fork-sync-base.yml` alone rebuilds from the `main` GitHub already has, never
newer.

A pull request into `fork-base` or into a `feat/*` branch also runs
**`Fork checks`** (`.github/workflows/fork-pr.yml`) before the merge,
in a few minutes, longer when it touches plugins: `bash -n` and
`shellcheck` on both scripts, `actionlint` on the `fork-*.yml` workflows, the self-test, and the title, which must be
exactly `fixup! ` plus the subject that
`scripts/fork-sync.sh --stage subject <target>` prints: the base's one commit
for `fork-base`, the feature's own commit for a feature. It checks the
title again when it is edited, and fails on a `feat/*` branch that is not in
`FEATURES`. The title matters most on a feature: one titled after the base
(`fixup! <the base's subject>`) is taken by the next sync for a copy of the
base's commit and dropped, and the feature is force-pushed without it; the
check names that case. The features carry this workflow because they sit on
the base; a change to it reaches them with the next `Build release`.

`Fork checks` also tries the assembly of `release` with the pull request
merged (`scripts/fork-sync.sh --stage trial <target>`): the rebase and merge
stages of the sync, run in a scratch clone on GitHub's branches, then
`cargo metadata --no-deps` on the merged manifest. It pushes nothing and
moves no branch. It is red when the pull request adds a conflict between two
features, or leaves the merged `Cargo.toml` invalid (a dependency that
another feature declares too), and it names the branches and the files. The
rerere cache counts, as in `Build release`. A conflict in `Cargo.lock` alone
passes with a notice: no lock is completed there, `Build release` completes
it with cargo. When GitHub's branches already fail to assemble without the
pull request, the check passes with a warning that says what fails: it is
red only for what the pull request adds. The trial also holds each
`feat/plugin-<name>` branch to its own folder and is red when the pull
request changes a file outside `plugins/<name>/` (see "Plugins"). It
compiles nothing, so a clash that only the compiler sees still shows in
`Build release`, at Clippy or Tests. To run it before opening the pull request, commit on the `dev/`
branch and run the same command; without cargo it skips the manifest and
says so.

A second job builds, lints and tests the plugins whose folders the pull
request touches, those alone, and has the host's code read their packages; a
change in `plugins/sdk/` is tried on the sample and on two new plugins.
Parlo itself is not compiled.

### Conflicts

Conflict resolutions are shared through `git rerere` and the `fork/rerere`
branch: the script loads it before rebasing, replays every resolution it
knows (and carries on by itself when that covers the whole conflict), and
uploads the cache after a `--push`. A conflict seen for the first time still
needs a person, once:

```sh
git checkout fork-base
scripts/fork-sync.sh             # stops at the conflict
# resolve, git add, git rebase --continue
scripts/fork-sync.sh --push      # pushes the branches and the resolution
```

From then on the workflow resolves that conflict on its own.

A conflict that rerere leaves in `Cargo.lock` alone needs no person: the
script takes the lock of the side it builds on (the base a feature is
rebased onto, or `release` while the merge stage joins the features), lets
cargo add what the branch needs (`cargo update --workspace`, offline first,
as the merge stage does), checks it with `cargo metadata --locked`, and
carries on. The log names the branch and the crates added, dropped or at
another version compared with its old lock. It does not apply when another
file is in conflict too, when cargo fails, or where there is no cargo, as in
`Rebase base`: the run stops as before. Nothing reviews a lock completed
this way but `Build release` itself: its clippy and tests are what validate
it.
`FORK_SYNC_LOCK_CMD` replaces the cargo commands, for the self-test.

A conflict in a list needs no person either: upstream and a feature, or two
features, each added entries of their own at one place, and the common
version is empty there. The script keeps both sides (`resolve_lists`) in
`.rs` files and `Cargo.toml`, when every line either side added is a module
(`mod x;`), a named field with its type or value (`x: …,`), a manifest key, an
attribute or a comment, and says so in the log. An edited line, a function,
one name on both sides, an entry that spans lines or holds a number for an
index stops the run as before, and so does the whole file it is in. About
half of the conflicts so far were of this kind; Clippy and Tests validate the
result.

The script builds `main` from `origin/main`, so a local resolution sees the
same `main` as `Build release`. `--push` force-pushes `release`, `fork-base`
and the features, which their ruleset lets through only for the owner (the
Admin role) and the deploy key. The preferred way leaves the push to the
workflow and its Linux checks, and needs only a push to `fork/rerere`:
resolve locally without `--push`, publish only the rerere cache, then start
the chain.

```sh
git checkout fork-base
scripts/fork-sync.sh --stage rebase   # stops at the conflict
# resolve, git add, git rebase --continue; rerun --stage rebase until it passes
RR="$(cd "$(git rev-parse --git-common-dir)" && pwd)/rr-cache"
idx=$(mktemp -u)
GIT_INDEX_FILE="$idx" git --work-tree="$RR" add -A -- "$RR"
tree=$(GIT_INDEX_FILE="$idx" git write-tree) && rm -f "$idx"
git push origin "$(git commit-tree "$tree" -p origin/fork/rerere -m 'rerere cache'):refs/heads/fork/rerere"
gh workflow run fork-sync-main.yml -R drecchia/parlo   # Build release replays it
```

These are the steps of `save_rerere` in the script; the push is a plain
fast-forward of `fork/rerere`.

The script runs every stage in order locally (`scripts/fork-sync.sh`, with
`--no-test` to skip clippy, the tests and the plugins, `--push` to push). It
takes `main` from `origin/main`, never from upstream, and never pushes it: upstream's
commits reach the fork only through `Mirror main`. Four stages are not part of that run:
`--stage base` rebases and pushes `fork-base` alone, as `Rebase base`
does, and a conflict there is resolved the same way, rerunning
`--stage base` after `git rebase --continue`; `--stage outdated` only
fetches and answers whether `release` lacks `main` or a branch tip (exit 0
no, 3 yes and names them, anything else an error); `--stage subject
[<branch>]` prints the subject a pull request into the base, or into the
feature named, is titled after; `--stage trial <target> [<commit>]` answers
whether `release` would still assemble with the commit (`HEAD` when not
given) squash-merged into the target, as `Fork checks` asks it (exit 0 yes,
or no for a reason that is there without the commit; 1 when the commit adds
the reason).

`release` is force-pushed on every sync. An existing clone catches up with
`git fetch origin && git reset --hard origin/release`.

The script stops at once when a local branch never included its `origin`
tip: that copy is stale, and pushing it would discard what was pushed from
elsewhere. Take origin's version (or rebase onto it) and rerun. A local
branch that is only behind its `origin` tip, with nothing of its own (the
workflows' checkout when a pull request is merged into the branch during the
run), is moved up to it instead, unless that changes
`scripts/fork-sync.sh`: the copy running is then the old one, so the run
stops, and the run that merge started builds it.

The workflow files run from `release`, the default branch (`Rebase base`
started by a merge runs the copy in the branch merged into), but `Rebase
base` and `Build release` check out `fork-base` and run the script from
there. A fix to the script takes effect on the next run; a fix to a workflow
file only after one build of `release` has passed.

`scripts/fork-sync-selftest.sh` runs the script against scratch repositories
in a minute or two: the move of features from `main` onto the base, a
second run that changes nothing, an upstream that moved, a stale second
machine, a checkout left behind by a merge during the run, an amended
commit, the stages one by one, the base stage alone
and the full run after it, a fixup folded into the base, whether `release`
is out of date, the conflict message of each stage, the subject a pull
request is titled after, and the trial stage: a pull request that collides
with nothing, one that adds a conflict between two features, one that leaves
the merged manifest invalid, a conflict or an invalid manifest that is there
already, a conflict the rerere cache resolves.
`Rebase base` and `Build release` run it first; run it after any change to
the script.

Agents: `.claude/skills/fork-release/SKILL.md` is the release procedure
(`.claude/` is ignored upstream, so the file is added with `git add -f`).

### When upstream rewrites its history

The workflow only fast-forwards, so it fails. Then, from a clone with a
remote for upstream, which nothing else uses (once:
`git remote add upstream https://github.com/crmne/zapfast.git`,
`git remote set-url --push upstream no-push`, then `git fetch upstream`): in
*Settings > Rules > Rulesets*, set the `main` ruleset to *Disabled*,
`git push --force-with-lease origin upstream/main:main`, re-enable the
ruleset, and run `scripts/fork-sync.sh --push` (the owner only, as above).

### Deploy key setup (once)

`ssh-keygen -t ed25519 -f parlo-sync -N ""`, then the public key in *Settings >
Deploy keys* with write access, and the private key as the Actions secret
`SYNC_DEPLOY_KEY`. The `main` ruleset lists *Deploy keys* as its only bypass.

### Upstream's CI on main

Upstream's `CI` runs on every push to `main` too. GitHub cancels a job that
gets no runner in 15 minutes, which happens to its macOS jobs, and the run
then shows as failed. `CI retry` (`.github/workflows/fork-ci-retry.yml`,
every two hours) runs those jobs again, up to 12 attempts, and only when no
job that did run failed. It affects nothing else: `release` does not wait for
upstream's `CI`.

## Windows build

`Windows build` (`.github/workflows/fork-windows.yml`) builds the Windows
x86_64 executable from `release`, unsigned, for the owner's own use.
`Build release` starts it at the end of every green build, and it can be
started by hand (*Run workflow*). Not through `workflow_run`: the chain
starts `Build release` with `GITHUB_TOKEN`, whose events start no other
workflow, except `workflow_dispatch`. It takes about half an hour cold and
keeps the result as a workflow artifact for 30 days (and on the GitHub
Release, see "GitHub Release"), named
`parlo-windows-x86_64-<version>-<release SHA>`: `parlo.exe` (Cargo builds
`zapfast.exe`, the crate's name; the workflow renames it) with `LICENSE`,
`THIRD-PARTY-NOTICES.md` and the fork's `README.md`. Download it from the run's page
in *Actions*, or with `gh run download <run id> -R drecchia/parlo`.

The build sets `PARLO_BUILD` to the release commit, so About and the exe's
`ProductVersion` read `<upstream version>+<release SHA>`; `Cargo.toml` keeps
upstream's version.

## Linux build

`Linux build` (`.github/workflows/fork-linux.yml`) does the same for Linux
x86_64: `Build release` starts it right after `Windows build`, and it can be
started by hand (*Run workflow*, or `gh workflow run fork-linux.yml -R
drecchia/parlo`). It builds inside a `debian:12` container, as upstream's
Linux releases do, so the executable needs glibc 2.36 and runs on Debian 12,
Ubuntu 22.04 and newer (built on `ubuntu-latest` it would need 2.39); the
price is a container without the runner's preinstalled tools, so each run
installs the build dependencies and the toolchain first. arm64 is not built.
The artifact, kept 30 days (the tarball also goes on the GitHub Release, see
"GitHub Release"), is `parlo-linux-x86_64-<version>-<release SHA>`
and holds one `.tar.gz` of the same name (a tarball, so `parlo` keeps its
executable bit, which the artifact's zip would drop): `parlo` (Cargo's
`zapfast`, renamed) with `LICENSE`, `THIRD-PARTY-NOTICES.md` and
`README.md`. `PARLO_BUILD` is set as on Windows. No package, no `.desktop`
entry, no signature. It runs under ZapFast's identifiers like the Windows
exe (see "Identity"): the same profile, linked account and single-instance
lock as an installed ZapFast. Do not launch it to check a build: release
builds lack the `demo` feature, so it would open the machine's real profile;
`parlo --version` is safe.

## GitHub Release

Each version also becomes a GitHub Release, `v<version>`, whose files
download without signing in and keep their links (an artifact needs a login,
comes zipped and expires after 30 days). The version is the one in
`release`'s `Cargo.toml`, the same that names the artifacts (upstream's
version: the fork has no numbering of its own). After the push, `Build
release` creates the Release if it does not exist yet, with the tag on the
release commit, before it starts the two builds, so they only upload. Each
build then runs a `publish` job on `ubuntu-latest` (the only job there with
`contents: write`) that downloads its own artifact and uploads, with
`gh release upload --clobber` and `GITHUB_TOKEN`:

| File | From |
|---|---|
| `parlo-linux-x86_64-<version>.tar.gz`, `SHA256SUMS-linux-x86_64.txt` | `Linux build` |
| `parlo-windows-x86_64-<version>.exe`, `SHA256SUMS-windows-x86_64.txt`, `LICENSE`, `THIRD-PARTY-NOTICES.md` | `Windows build` |

A build started by hand creates the Release itself when it is missing,
tolerating the other build creating it at the same moment. The artifacts are
still uploaded as before.

Limits: the tag stays on the release commit of the first green build of that
version. Later builds of the same version (a feature merged, a fixup) replace
the files under the same names and links, so the files can be newer than the
tag; About shows the exact commit (`<version>+<release SHA>`). A failed
publish job leaves the previous build's files on the Release. Nothing is
signed. Upstream's `release.yml` is not used and stays disabled.

## Plugins

A plugin is a feature that is not compiled into Parlo: a WebAssembly package
that Parlo runs in a sandbox. `plugins/README.md` is the guide to write one,
`docs/PLUGINS.md` the contract and the plan. Here is what it means for the
branches.

- **The kit is on `fork-base`.** `plugins/sdk/` holds the only copy of the WIT
  and of the types shared with the host. No other branch changes them.
- **The host is a feature like the others,** `feat/plugin-host`: it changes
  upstream files at small hook points, and the rules below hold for it.
- **A plugin is a branch, `feat/plugin-<name>`, that touches only
  `plugins/<name>/`.** The folder has its own Cargo workspace and
  `Cargo.lock`, and no list names it: the scripts find plugins by
  `plugins/*/parlo-plugin.toml`. So two plugins never conflict, nor does a
  plugin with a feature or with upstream. What a plugin needs changed outside
  its folder is a pull request into `fork-base` or `feat/plugin-host`.
- **How they get into the build.** The merge stage puts the folders of the
  plugins in `FEATURES` into `release`. `Windows build` and `Linux build` then
  compile them, `python plugins/sdk/scripts/package.py --all --out <dir>`, and
  compile Parlo with `PARLO_BUNDLED_PLUGINS=<dir>`, which puts the packages in
  the executable; the run's summary lists them. Without the variable, or with
  no plugin in the tree, Parlo builds without any. The user finds them in
  Settings > Plugins, off, and they update with Parlo. Nothing is downloaded.
- **They are tried before a release.** Before `Build release` pushes `release`,
  its step *Plugins* (`scripts/fork-sync.sh --stage plugins`) runs each
  plugin's own tests, packages it, has the Parlo just built read the package
  (`parlo plugin validate`) and plays the plugin's stories in it
  (`parlo plugin test`). One that fails stops the release.
- **A plugin beside its old branch.** Parlo hides a plugin that came with it
  while the old feature it replaces is still compiled in. So transcription,
  translation and tone guard show up in Settings > Plugins only once
  `feat/remote-transcription`, `feat/translation` and `feat/tone-guard` leave
  `FEATURES`: after the parity trial, by the owner's decision
  (`docs/PLUGINS.md`, "Coexistence").

To build Parlo with its plugins by hand, from a checkout of `release` (Bash):

```sh
python plugins/sdk/scripts/package.py --all --out target/bundled
PARLO_BUNDLED_PLUGINS="$PWD/target/bundled" cargo build --release --locked
```

## Identity

The fork shows itself as **Parlo** ([#39](https://github.com/drecchia/parlo/issues/39)):
window title, tray, About, login, the empty conversation's logo, notifications,
the linked device's name (read by WhatsApp at pairing only, so an existing
link keeps its old name until linked again), the sound mixer's name, the
exe's icon and version resource (`build.rs`), and every upstream text that
names ZapFast. `src/brand.rs` holds the name, the version, the Windows
AppUserModelID and the assets' paths (`packaging/parlo/`); upstream's texts and
catalogs keep saying ZapFast, and `brand::rebrand` swaps the name where they
are shown (`i18n::gettext`, toasts, the shortcuts list), so the catalogs stay
untouched and rebase cleanly. The updater is off (`brand::UPDATES`): no
check, no notice, no update settings, until the fork publishes releases of
its own.

It is still ZapFast underneath: the crate and `Cargo.toml` (name and version,
which would conflict in `Cargo.lock` on every upstream bump), the profile
(`%APPDATA%\paolino\zapfast`, `%LOCALAPPDATA%\paolino\zapfast`), the keyring
entries, the autostart entry, the single-instance lock and the legacy port.
So Parlo shares the linked account with an official ZapFast on the same
machine, and only one of the two runs at a time. Only its notifications have
an identity of their own on Windows, the AppUserModelID
`io.github.drecchia.parlo`. Linux and macOS packaging (`.desktop`, Flatpak,
`Info.plist`, the Dock icon) still say ZapFast, and the macOS menus' Help
still opens ZapFast's guide.

## Rules that keep the rebase cheap

- One commit per feature. A change to an existing `feat/*` branch or to
  `fork-base` goes through a pull request: a `dev/<topic>` branch from
  that branch, a pull request back into it titled
  `fixup! <the branch's commit subject>`, squash-merged under that title.
  The squash commit is then a fixup, and the next `Build release` folds it
  into the branch's one commit: its rebase stage turns every commit after
  the first whose title starts with `fixup! ` into a fixup, whatever
  follows (GitHub appends ` (#N)`, which git's own `--autosquash` would
  not match). The repository allows only squash merges, titled with the
  pull request's title, so the title is what matters. A merge under
  another title stops the next build at its rebase stage.
- New code goes in new files (`src/mcp/`, `src/transcribe.rs`). Changes to
  upstream files stay at small hook points: a line inserted between two
  unchanged ones, not an upstream line edited.
- What upstream moves, the fork must survive without a hand:
  - A `match` on an upstream enum (`Locale`, `Content`, `LinkStatus`) ends in
    an arm for the variants upstream adds later, with the safe answer (not
    sent, not available, English).
  - The fork's screens draw labels, hints and tooltips through
    `src/fork_text.rs`, never through egui: when upstream changes its own
    text calls or bans egui's in `clippy.toml`, that one file changes.
  - No fork field in an upstream struct that upstream builds in many places
    (`View` in `src/ui/conversation.rs`): the message bubble's additions go
    through egui's memory (`offer` in `src/ui/conversation/translation.rs`).
  - Upstream's name stays in upstream's lines and tests; Parlo's is swapped
    in where a text leaves the app (`src/brand.rs`).
- The README GitHub shows is `.github/README.md`, the fork's own;
  `README.md` is upstream's, untouched.
- Two features never insert at the same place in a shared file (the list of
  Settings sections in `src/ui/settings.rs`, `src/app.rs`, `Cargo.toml`).
  Look at where the other features add their lines first, and keep at least
  one unchanged upstream line between their insertion and yours: git merges
  the two without a conflict only then.
- A feature never edits an upstream line of `Cargo.toml`, only adds lines.
  To turn on a feature of a crate upstream already declares, declare the
  crate again with only that feature in a table of its own at the end of the
  file, `[target.'cfg(all())'.dependencies]` (always true; cargo unifies the
  features of both entries), as `feat/mcp` does for tokio's `signal`. An
  edited upstream line conflicts whenever upstream changes it or a line next
  to it (the `whatsapp-rust` revision moves every few days, #118 and #140),
  and rerere cannot replay the old resolution, because the new upstream
  text is part of the conflict. The `reqwest` line that three features
  extend with `multipart` is the one such edit left; it conflicts only when
  upstream changes that line or the one before it.
- A dependency that two features both need is declared by both with the
  same lines at the same place in `Cargo.toml`, byte for byte, comment
  included: git then keeps one copy. Declared at two places, it merges
  without a conflict and `release` holds the key twice, which cargo refuses.
  `Fork checks` tries both cases on every pull request (the trial above).
- A new feature means a new `feat/*` branch from `origin/fork-base`,
  pushed with its first commit, and a pull request into `fork-base` that
  adds it to `FEATURES` in the script and to the table and the Risk section
  here.
- A plugin's branch, `feat/plugin-<name>`, changes nothing outside
  `plugins/<name>/` (see "Plugins"); `feat/plugin-host` is not a plugin.
- A feature never touches `assets/i18n/` (upstream regenerates its catalogs
  and `POTFILES`). Upstream's `tests/translation_sources.rs` wants every
  source that calls `gettext` listed in `POTFILES`; a feature lists its own
  in `assets/fork-i18n/<feature>.POTFILES`, a file of its own so that two
  features never edit the same list, and the base's hook in that test reads
  them too.
- Never push to `upstream`: its push URL is set to `no-push`.

## Working on a branch

A `dev/<topic>` branch starts from GitHub's copy of its target, in a worktree
of its own if you like; from a feature, the worktree has the base's files
too:

```sh
git fetch origin
git worktree add ../parlo-<topic> -b dev/<topic> origin/<target>
```

Every sync may rewrite the target under an open pull request: when `main` or
the base moved, or when a fixup was folded into it. The
`dev/` branch then still carries the target's old commit, and its pull
request would show (and squash back) the old base's content. Move it onto
the new target before the merge:

```sh
git fetch origin
git log --oneline origin/main..dev/<topic>   # <old>: the commit titled with the target's subject
git rebase --onto origin/<target> <old> dev/<topic>
git push --force-with-lease origin dev/<topic>
```

## Risk

These features are outside what the upstream accepts. MCP sends from the
account, remote transcription sends audio to a third party, external tools
send message text and media to endpoints the user configures, and the HTTP
API lets any program holding its token send from the account, with nothing
pacing the sends yet; on a non-loopback address the token and the messages
cross the network in plain HTTP. Message history keeps on this computer
what a sender deleted for everyone and what they edited away; anyone who can
open Parlo here can read it, and deleted media stays in the cache until it
expires. Call transcription records other people's voices, which many
laws (Brazil's LGPD among them) allow only with a lawful reason such as
their consent, keeps the audio and the text in a plain folder, and, with
transcription on, sends the audio to the provider chosen; Parlo does not tell the other people that it is
recording. Translation sends the text of the messages on screen, and of
what we write, with the names and mentions in it, to the provider chosen. Cross-account
forward lets one linked number send what another received, as its own new message, without
the Forwarded label that would tell the recipient it is not original. The tone guard sends
every text we send in a guarded chat, and the scenario it is judged by, to
the classifier chosen (mentions masked, names typed as text not), and what
we ask to rewrite to the rewriting model; a classifier can be talked into
approving, or wrong, so it is a guard rail for ourselves, not a filter to
trust. The language model providers in the base send nothing themselves:
they keep each API key in the OS keyring, under ZapFast's keyring service
like the archive key, and hand it out only for the endpoint origin it was
saved for; a feature that resolves one sends its text to that provider.
A plugin is code apart from Parlo's own. It runs in a sandbox, with no
files and no network of its own, but one that may read chats and use a
language model can send what it reads to the provider chosen for it; the
consent page says so. The ones that come with Parlo are reviewed here; one
installed from a file is checked by nobody.
WhatsApp bans accounts for automated use. Use a number you can
afford to lose.

External tools also forward an audio's transcription when remote
transcription made one: a `transcription` field for a webhook, a labelled,
quoted block for an Orca bot (#97). A bot gets media only as file paths, so
it now reads what was said in the audio and may pass it to the model behind
it. The two features share no code: external tools read remote
transcription's `transcriptions` table by its columns (`chat`, `message`,
`text`), so each builds and works without the other. A rename there stops
forwards from carrying transcriptions without an error; the test
`remote_transcriptions_table_when_present_has_the_columns_read` fails in
`release` when that happens.
