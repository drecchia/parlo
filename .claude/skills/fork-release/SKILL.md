---
name: fork-release
description: Release procedure of the parlo fork. Use to publish a feature branch, rebuild or build `release`, sync with upstream, add a `feat/*` branch, change `scripts/fork-sync.sh` or the Mirror main / Rebase base / Build release workflows, or when one of their runs failed.
---

# Fork release

`FORK.md` on `fork-base` is the source of truth for the branch model (main → the base `fork-base` → each `feat/*` → `release`) and the three sync workflows (Mirror main → Rebase base → Build release). Read it first. This skill is the order of work and the traps `FORK.md` does not spell out.

The remote decides: every step starts from `git fetch origin`, and `origin/<branch>` wins over any local branch you did not just change yourself. The development machine is ephemeral: work exists once it is pushed to its branch on GitHub.

## Where a change goes

| Change | Branch |
|---|---|
| Code or docs of one feature | a pull request into that feature's `feat/<name>` |
| `FORK.md`, `scripts/fork-sync*.sh`, `.github/workflows/fork-*.yml`, this skill | a pull request into `fork-base` |
| One plugin: its code, manifest, translations, stories | a pull request into [`drecchia/parlo-plugins`](https://github.com/drecchia/parlo-plugins), not here (`FORK.md`, "Plugins") |
| The runtime for plugins, `src/plugins/` | a pull request into `feat/plugin-host` |
| The plugin kit (`plugins/sdk/`), `docs/PLUGINS.md`, the plugin skills | a pull request into `fork-base`, before the host and the plugins that need the change |
| A new feature | a plugin, when the contract has what it needs (skill create-parlo-plugin); else a new `feat/<name>`. Either way a branch from `origin/fork-base`, pushed with its first commit, plus a pull request into `fork-base` for `FEATURES` |
| Process summary in Portuguese | issue #1 (`gh issue edit 1 -R drecchia/parlo`) |
| Anything | never `main`, never `release`; no direct push to an existing `feat/*` or `fork-base` |

## Traps

- **GitHub builds `release`, not this machine.** `Build release` runs the stages of `scripts/fork-sync.sh` on Linux. Run the script locally only to resolve a conflict (see `FORK.md`), and on Windows only under Git Bash (`"/c/Program Files/Git/bin/bash.exe" scripts/fork-sync.sh`).
- **Two sources.** Workflow files are read from `release`; `Rebase base` and `Build release` check out `fork-base` and run the script from there. A script fix works on the next run. A workflow-file fix works only after one green build.
- **One build at a time.** `Rebase base` and `Build release` share one queue. While one is in progress, merge no pull request into `fork-base` or `feat/*`: its push is leased and will be refused.
- **Runs you did not start belong to the owner.** Leave them queued or running.
- **Only `Mirror main` talks to upstream.** The script takes `main` from `origin/main`. To bring upstream's news in at once, run `gh workflow run fork-sync-main.yml -R drecchia/parlo`, which starts the rest; `Rebase base` alone never brings them.
- **`gh` needs `-R drecchia/parlo`.** Without it, `gh` picks the repository from the clone's remotes and its default-repository setting, which differ from clone to clone (a clone may have an `upstream` remote, which `FORK.md` adds for an upstream history rewrite). `-R` names the fork every time.
- **Run the script from the checked-out `fork-base`,** never from a copy taken out of another commit.
- **A sync can rewrite the target of an open pull request.** The base moves when `main` moves or a fixup folds; every feature moves with it. Before the merge, move the `dev/` branch onto the new target (`FORK.md`, "Working on a branch": `git rebase --onto origin/<target> <old> dev/<topic>`, then `git push --force-with-lease`), or the squash brings the old base back.

## Publish a change

Every change to an existing `feat/*` branch or to `fork-base` is a pull request that the owner reviews and merges.

1. Start from GitHub's copy, in a worktree if you like: `git fetch origin && git worktree add ../parlo-<topic> -b dev/<topic> origin/<target>` (or `git switch -c dev/<topic> origin/<target>`), where `<target>` is the `feat/*` branch or `fork-base`. A feature's worktree has the base's files too (this skill, the scripts).
2. Take the target's subject: `subject=$(git log -1 --format=%s origin/<target>)`. Commits on the `dev/` branch can have any title; the pull request's title is what becomes the squash commit.
3. Changed `scripts/fork-sync.sh` only: run `scripts/fork-sync-selftest.sh`.
   Done when: it prints `selftest: fork-sync.sh passed`.
   Changed a file that another feature changes too (`src/ui/settings.rs`, `src/app.rs`, `Cargo.toml`): commit, then run `scripts/fork-sync.sh --stage trial <target>`, which tries the assembly of `release` with your commit merged and moves no branch.
   Done when: its last `trial:` line starts with `trial: pass`.
4. Push and open the pull request:
   `git push -u origin dev/<topic>` and `gh pr create -R drecchia/parlo --base <target> --head dev/<topic> --title "fixup! $subject" --body "<what, why, how it was verified>"`.
   Done when: the pull request exists, its title is exactly `fixup! ` plus the target's subject, and the `Fork checks` run on the pull request is green (syntax, shellcheck, actionlint, self-test, trial assembly of `release`, title), for `fork-base` and for a `feat/*` target alike. Into a feature, never use the base's subject: the next sync would drop the commit and force-push the feature without it.
5. Stop and hand the pull request to the owner. The repository allows only **Squash and merge**, titled with the pull request's title; the owner merges and deletes the `dev/` branch.
6. After the merge, `release` rebuilds by itself: the merge starts `Rebase base`, which starts `Build release` because the target's tip is not in `release` yet (a pull request closed without a merge starts nothing). The cron, twice a day (06:17 and 18:17 BRT), and a start by hand still work; to bring upstream's news in too, start the chain from its start: `gh workflow run fork-sync-main.yml -R drecchia/parlo`. Wait for that `Build release` run with one `gh run watch <id> -R drecchia/parlo --exit-status --interval 60`. A cold build takes about half an hour. Its rebase stage folds the fixup, so the target is one commit again.
   Done when: the run is green, `git fetch origin` then `git rev-list --count <below>..origin/<target>` is `1` (`<below>` is `origin/main` for `fork-base`, `origin/fork-base` for a feature), and `git merge-base --is-ancestor origin/<branch> origin/release` succeeds for `main` and every branch in `BRANCHES`.
7. Update issue #1 when the branch list or the process changed.

A new feature: `git switch -c feat/<name> origin/fork-base`, one commit, `git push -u origin feat/<name>`; then a pull request into `fork-base` (steps 1 to 5) that adds `feat/<name>` to `FEATURES` and to the table and the Risk section of `FORK.md`.

A new plugin is no branch here: it goes into `drecchia/parlo-plugins`.

The base used to be called `fork/tooling`; older `backup/*` tags keep that name. In a clone from before the rename: `git fetch origin --prune && git switch -C fork-base origin/fork-base`, then delete the old local branch (`FORK.md` has the steps).

## When a run fails

`Mirror main` red: upstream rewrote its history, or the deploy key. `FORK.md` has the manual sync.

`Rebase base` red: `fork-base` alone, never a feature. Self-test red: as in the table below. Rebase red: a conflict of `fork-base` with the new upstream (resolve once by hand: `scripts/fork-sync.sh --stage base`, resolve, `git rebase --continue`, `--stage base` again), or "N commits over main" (as in the table below). Start red: `fork-base` is already pushed; start `Build release` by hand.

`Fork checks` red at **Trial assembly of release**: with the pull request merged, `release` would not assemble. The last `trial:` line names the reason: two features in conflict in a file, or an invalid merged `Cargo.toml` (a dependency that another feature declares too). Fix it on the `dev/` branch, following the two rules in `FORK.md` ("Rules that keep the rebase cheap"): keep one unchanged upstream line between your insertion and the other feature's, and declare a shared dependency with the same lines at the same place as the other feature. Check with `scripts/fork-sync.sh --stage trial <target>` before the push. A warning in place of the red means `release` already fails to assemble without this pull request: it is not this pull request's to fix, so tell the owner. The trial catches conflicts between features and an invalid merged manifest only. It compiles nothing, so a clash that only the compiler sees still shows in `Build release`, at Clippy or Tests.

`Build release` red: the red step names the stage, and the `fork-sync` issue repeats it with the end of the log.

| Red step | Do |
|---|---|
| Self-test, or anything before it | Reproduce with `scripts/fork-sync-selftest.sh`, fix on `fork-base`, publish |
| Rebase, "N commits over main" | A pull request was squash-merged under another title. Stop and tell the owner: the branch needs the extra commit folded (`git rebase -i main`, mark it `fixup`) and a `--force-with-lease` push, a rewrite of a shared branch that is the owner's call |
| Merge, `error: duplicate key` | Two features declare the same dependency at two places in `Cargo.toml`. No hand resolution exists: publish a fix on one `feat/*` branch that puts its lines where the other feature has them, byte for byte |
| Rebase (conflict), Merge | Resolve once by hand as `FORK.md` describes ("Conflicts"), then publish only the rerere cache to `fork/rerere` and start the chain, so `Build release` replays the resolution and validates it on Linux. `--push` instead force-pushes `release`, `fork-base` and the features, which their ruleset allows only for the owner (Admin). A conflict in `Cargo.lock` alone, or where both sides only added entries to a list, does not stop here: the script resolves it and logs what it did; Clippy and Tests are what validate it |
| Clippy, Tests | Fix on the `feat/*` branch that owns the file, publish |
| Plugins | The last line, `plugins: FAIL`, names what failed, a story with its plugin. A release carries no plugin today, so this step has nothing to do. Should one be back in `FEATURES`: fix it on its `feat/plugin-<name>`; when an SDK change broke it, on `fork-base`; when the plugin host refuses a package or fails a story that was right, on `feat/plugin-host`. Then publish |
| Push | A branch moved during the run: start the build again |

Stop and report after one failed run of the same cause. `release` keeps its last good version in the meantime.

## Build the binary

Build what GitHub validated, from a detached checkout of the exact commit:

```sh
git fetch origin && git checkout --detach origin/release
cargo build --release --locked      # target/release/zapfast(.exe)
```

Close any ZapFast started from `target/release` first: on Windows the linker cannot replace an open `.exe`.

Windows needs a full Perl and CMake for the bundled OpenSSL and Opus. Git's own `perl` lacks modules, so name them:

```sh
export PERL='C:\Strawberry\perl\bin\perl.exe'     # winget install StrawberryPerl.StrawberryPerl
export CMAKE='<Visual Studio Build Tools>\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe'
```

GitHub builds the Windows x86_64 exe too: `Windows build` (`.github/workflows/fork-windows.yml`), which `Build release` starts at the end of every green build with `gh workflow run`, or which you start by hand (`gh workflow run fork-windows.yml -R drecchia/parlo`). Not `workflow_run`: the chain starts `Build release` with `GITHUB_TOKEN`, whose events start no other workflow, `workflow_dispatch` aside. Its artifact `parlo-windows-x86_64-<version>-<release SHA>` (kept 30 days) holds `parlo.exe` (Cargo's `zapfast.exe`, renamed) and the licence files; download it from the run in *Actions* or with `gh run download <run id> -R drecchia/parlo`. Parlo's updater is off, so the exe never updates itself. It shares the profile, the linked account and the single-instance lock with an installed official ZapFast. Do not launch it to check a build: it opens the machine's real profile.

The Linux x86_64 executable comes the same way: `Linux build` (`.github/workflows/fork-linux.yml`), started by `Build release` right after `Windows build`, or by hand (`gh workflow run fork-linux.yml -R drecchia/parlo`). It builds in a `debian:12` container, so the executable needs glibc 2.36 (Debian 12, Ubuntu 22.04 and newer). Its artifact `parlo-linux-x86_64-<version>-<release SHA>` (kept 30 days) holds one `.tar.gz` (a tarball, so `parlo` keeps its executable bit) with `parlo` (Cargo's `zapfast`, renamed) and the licence files. It shares the profile and the single-instance lock with an installed ZapFast too, and release builds lack the `demo` feature: do not launch it to check a build (`parlo --version` is safe).

Both builds also publish to the GitHub Release `v<version>` (the version in `release`'s `Cargo.toml`): `Build release` creates it after the push, before starting them, and each build's `publish` job uploads its files with `gh release upload --clobber` (`parlo-linux-x86_64-<version>.tar.gz`, `parlo-windows-x86_64-<version>.exe`, `SHA256SUMS-*.txt`, the licence files). The tag stays on the first green build of a version; later builds replace the files. See `FORK.md`, "GitHub Release". Never create tags or releases by hand, and never use upstream's disabled `release.yml`.
