#!/usr/bin/env bash
# Rebuilds the release branch of parlo on top of crmne/zapfast.
#
#   main                     mirror of upstream/main, never committed to.
#                            On GitHub it is protected by a ruleset and only
#                            the "Mirror main" workflow updates it; this
#                            script resets it locally but never pushes it.
#   fork/tooling             this script and its self-test, FORK.md, the
#                            workflows, the agents' release skill
#   feat/*                   one branch per feature, rebased onto main
#   release                  rebuilt every time: main + merge of every branch above
#   fork/rerere              shared git rerere cache (conflict resolutions),
#                            so the workflow replays what was resolved by hand
#
# Usage: scripts/fork-sync.sh [--push] [--no-test]    every stage, in order
#        scripts/fork-sync.sh --stage <name>          one stage
#
# The stages, which the "Build release" workflow runs as one step each, in
# this order and in the same clone, so a failure names what failed:
#
#   rebase   fetch, then rebase every branch onto upstream's main
#   merge    rebuild release from main and the branches
#   clippy   lint release
#   test     test release
#   push     push release and the branches, and upload the rerere cache
#
# Three more stages, never part of a full run: tooling and outdated for the
# "Rebase tooling" workflow, subject for "Fork tooling checks":
#
#   tooling  the rebase stage for fork/tooling alone, then its push when it
#            moved, and the rerere cache
#   outdated read-only past a fetch of origin: whether origin's release lacks
#            origin's main or the tip of a branch in BRANCHES. Exit 0: release
#            is current. Exit 3: it is not, and the missing ones are named.
#            Any other exit status is an error.
#   subject  read-only past a fetch of origin: prints the subject of
#            fork/tooling's one commit over origin's main, which a pull
#            request into fork/tooling is titled after (`fixup! <subject>`)
#
# Stops at the first conflict rerere cannot resolve: resolve it,
# `git rebase --continue`, rerun with --push (which also uploads the
# resolution), or with --stage tooling when that stage stopped.
set -euo pipefail

# As the rebase's sequence editor (see rebase_onto_main): after the branch's
# first commit, every `fixup! …` commit becomes a fixup of it. GitHub titles
# a squash merge `<pull request title> (#N)`, which git's own --autosquash
# does not match against the subject it names.
if [ "${1:-}" = --fold-fixups ]; then
  todo=$2
  # A todo line is `pick <hash> <subject>`; recent git writes
  # `pick <hash> # <subject>`.
  awk 'BEGIN { first = 1 }
    /^pick / {
      if (!first && $0 ~ /^pick [0-9a-f]+ (# )?fixup! /) sub(/^pick/, "fixup")
      first = 0
    }
    { print }' "$todo" > "$todo.folded"
  mv "$todo.folded" "$todo"
  exit 0
fi

# Rebasing fork/tooling rewrites this file while bash is still reading it:
# run from a copy.
if [ -z "${FORK_SYNC_COPY:-}" ]; then
  copy=$(mktemp)
  cp "$0" "$copy"
  FORK_SYNC_COPY="$copy" exec bash "$copy" "$@"
fi
trap 'rm -f "$FORK_SYNC_COPY"' EXIT

BRANCHES=(fork/tooling feat/mcp feat/remote-transcription feat/external-tools feat/http-api)
RERERE_BRANCH=fork/rerere
PUSH=0
TEST=1
STAGE=
while [ $# -gt 0 ]; do
  case "$1" in
    --push) PUSH=1 ;;
    --no-test) TEST=0 ;;
    --stage)
      STAGE=${2:-}
      shift
      ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done
case "$STAGE" in
  "" | rebase | merge | clippy | test | tooling | outdated | subject) ;;
  push) PUSH=1 ;;
  *) echo "unknown stage: $STAGE (rebase, merge, clippy, test, push, tooling, outdated, subject)" >&2; exit 2 ;;
esac

# Whether this run includes a stage: all of them without --stage.
stage() {
  [ -z "$STAGE" ] || [ "$STAGE" = "$1" ] || return 1
  echo "== $1"
}
# clippy, test and push work on the release that the merge stage left checked out.
on_release() {
  [ "$(git branch --show-current)" = release ] && return 0
  echo "stage $1 needs the release branch that the merge stage builds; run the stages in order." >&2
  exit 1
}

cd "$(git rev-parse --show-toplevel)"
if [ -n "$(git status --porcelain)" ]; then
  echo "working tree is dirty; commit or stash first" >&2
  exit 1
fi

git config rerere.enabled true
git config rerere.autoupdate true
RR="$(cd "$(git rev-parse --git-common-dir)" && pwd)/rr-cache"
mkdir -p "$RR"

unmerged() { [ -n "$(git diff --name-only --diff-filter=U)" ]; }

# Rebase onto main, folding the `fixup! …` commits that squash-merged pull
# requests leave into the branch's first commit, so each branch stays one
# commit. When rerere resolved every conflict, carry on by itself.
rebase_onto_main() {
  GIT_SEQUENCE_EDITOR="bash '$FORK_SYNC_COPY' --fold-fixups" \
    git rebase -q -i main && return 0
  local tries=0
  while [ "$tries" -lt 100 ]; do
    tries=$((tries + 1))
    # A failure that left no rebase in progress never got going: report it,
    # rather than push the branch as it was.
    [ -d "$(git rev-parse --git-path rebase-merge)" ] ||
      [ -d "$(git rev-parse --git-path rebase-apply)" ] || return 1
    unmerged && return 1
    echo "rerere resolved the conflict; continuing"
    GIT_EDITOR=true git rebase --continue && return 0
  done
  return 1
}

# Called as `save_rerere || ...`, which turns errexit off in here: every step
# that can fail returns by hand. An empty commit id in particular must never
# reach the push, where `:refs/heads/x` deletes the branch.
save_rerere() {
  local idx tree parent="" commit
  idx=$(mktemp -u)
  GIT_INDEX_FILE="$idx" git --work-tree="$RR" add -A -- "$RR" || return 1
  tree=$(GIT_INDEX_FILE="$idx" git write-tree) || return 1
  rm -f "$idx"
  if git rev-parse -q --verify "origin/$RERERE_BRANCH" >/dev/null; then
    parent="origin/$RERERE_BRANCH"
    [ "$(git rev-parse "$parent^{tree}")" = "$tree" ] && return 0
  fi
  commit=$(git commit-tree "$tree" ${parent:+-p "$parent"} -m "rerere cache") || return 1
  [ -n "$commit" ] || return 1
  git push origin "$commit:refs/heads/$RERERE_BRANCH" || return 1
  echo "rerere: cache uploaded to $RERERE_BRANCH"
}

# What the rebase and tooling stages do first: fetch, refuse a stale local
# copy of the branches given, load the rerere cache, reset main to upstream.
prepare_rebase() { # prepare_rebase <branch...>
  local branch tip seen at
  git remote get-url upstream >/dev/null 2>&1 ||
    git remote add upstream https://github.com/crmne/zapfast.git
  git remote set-url --push upstream no-push

  # The only fetch of origin: the push leases against what it saw.
  git fetch upstream main
  git fetch origin

  # A local branch that was never at origin's tip is stale: rebasing and
  # force-pushing it would discard what someone else pushed. Stop before the
  # long build, not after it.
  for branch in "$@"; do
    tip=$(git rev-parse -q --verify "refs/remotes/origin/$branch") || continue
    git rev-parse -q --verify "refs/heads/$branch" >/dev/null || continue
    seen=0
    for at in $(git rev-parse "refs/heads/$branch") $(git reflog show --format=%H "refs/heads/$branch"); do
      if git merge-base --is-ancestor "$tip" "$at"; then seen=1; break; fi
    done
    if [ "$seen" = 0 ]; then
      echo "local $branch never included origin/$branch ($(git rev-parse --short "$tip")): it is stale." >&2
      echo "Take origin's version first: git checkout $branch && git reset --hard origin/$branch" >&2
      echo "(or rebase your local commit onto it), then rerun." >&2
      exit 1
    fi
  done

  # Bring in resolutions recorded elsewhere (another machine, a previous run).
  if git rev-parse -q --verify "origin/$RERERE_BRANCH" >/dev/null; then
    git archive "origin/$RERERE_BRANCH" | tar -x -C "$RR"
    echo "rerere: $(find "$RR" -mindepth 1 -maxdepth 1 -type d | wc -l) recorded resolution(s) loaded"
  fi

  # -B names upstream/main outright: a fresh clone has no local main, and a bare
  # `checkout main` is ambiguous between origin/main and upstream/main.
  git checkout -q -B main upstream/main
  echo "main -> $(git log -1 --format='%h %s')"
  if [ "$(git rev-parse origin/main)" != "$(git rev-parse upstream/main)" ]; then
    echo "warning: origin/main ($(git rev-parse --short origin/main)) is not upstream/main yet;" >&2
    echo "         run the 'Mirror main' workflow so GitHub's main matches this release." >&2
  fi
}

# Rebase one branch onto main and hold it to one commit.
rebase_branch() { # rebase_branch <branch>
  local ahead first
  git checkout -q "$1"
  if ! rebase_onto_main; then
    echo
    echo "rebasing $1 onto main ($(git rev-parse --short main)) stopped: a conflict, or git's error above." >&2
    if [ "$STAGE" = tooling ]; then
      echo "Resolve it, run 'git rebase --continue', then rerun this script with --stage tooling;" >&2
    else
      echo "Resolve it, run 'git rebase --continue', then rerun this script with --push;" >&2
    fi
    echo "the resolution is saved to $RERERE_BRANCH and replayed from then on." >&2
    exit 1
  fi
  # One commit per branch: a pull request squash-merged without its
  # `fixup! <subject>` title stays a commit of its own and stops here.
  ahead=$(git rev-list --count main..HEAD)
  if [ "$ahead" != 1 ]; then
    first=$(git rev-list --reverse main..HEAD | head -n 1)
    echo "$1 is $ahead commits over main, and each branch is one commit:" >&2
    git log --format='  %h %s' main..HEAD >&2
    echo "squash-merge its pull requests as 'fixup! $(git log -1 --format=%s "$first")'." >&2
    exit 1
  fi
  echo "$1 rebased: 1 commit ahead"
}

if stage rebase; then
  prepare_rebase "${BRANCHES[@]}"
  for branch in "${BRANCHES[@]}"; do
    rebase_branch "$branch"
  done
  # Back to the branch this script lives on: the next stage is run from it.
  git checkout -q fork/tooling
fi

# Only when named: it moves the fork's own base onto a new upstream apart from
# the features, so a failure here is about fork/tooling alone.
if [ "$STAGE" = tooling ]; then
  echo "== tooling"
  prepare_rebase fork/tooling
  rebase_branch fork/tooling
  before=$(git rev-parse origin/fork/tooling)
  if [ "$(git rev-parse fork/tooling)" = "$before" ]; then
    echo "fork/tooling already on main: nothing to push"
  else
    git push --force-with-lease origin fork/tooling
    echo "pushed fork/tooling $(git rev-parse --short "$before") -> $(git rev-parse --short fork/tooling)"
    save_rerere || echo "warning: the rerere cache was not uploaded to $RERERE_BRANCH" >&2
  fi
fi

# Only when named, and read-only past the fetch: BRANCHES is the one list of
# what release must hold, so "Rebase tooling" asks here whether to start
# "Build release". Out of date is exit 3, not 1: an error exits 1 (or git's
# 128) and must read as neither answer.
if [ "$STAGE" = outdated ]; then
  echo "== outdated"
  git fetch -q origin
  git rev-parse -q --verify refs/remotes/origin/release >/dev/null ||
    { echo "origin has no release branch" >&2; exit 1; }
  missing=()
  for ref in main "${BRANCHES[@]}"; do
    git rev-parse -q --verify "refs/remotes/origin/$ref" >/dev/null ||
      { echo "origin has no $ref branch" >&2; exit 1; }
    rc=0
    git merge-base --is-ancestor "origin/$ref" origin/release || rc=$?
    case "$rc" in
      0) ;;
      1) missing+=("$ref") ;;
      *) echo "git merge-base failed for $ref ($rc)" >&2; exit 1 ;;
    esac
  done
  if [ "${#missing[@]}" = 0 ]; then
    echo "release contains main and every branch: nothing to rebuild"
    exit 0
  fi
  echo "release lacks: ${missing[*]}"
  exit 3
fi

# Only when named, and read-only past the fetch: the oldest commit of
# fork/tooling over main that is not itself a fixup, the one the next sync
# folds every `fixup! …` into. Only the subject goes to stdout.
if [ "$STAGE" = subject ]; then
  git fetch -q origin
  subject=$(git log --reverse --format=%s origin/main..origin/fork/tooling |
    awk '!found && !/^fixup! / { print; found = 1 }')
  [ -n "$subject" ] || { echo "fork/tooling has no commit over origin/main but fixups" >&2; exit 1; }
  echo "$subject"
  exit 0
fi

if stage merge; then
  git checkout -q -B release main
  for branch in "${BRANCHES[@]}"; do
    if ! git merge --no-ff -q -m "Merge $branch into release" "$branch"; then
      if unmerged; then
        echo "conflict merging $branch into release; resolve, commit, rerun with --push." >&2
        exit 1
      fi
      echo "rerere resolved the merge of $branch"
      git commit -q --no-edit
    fi
  done

  # Cargo.lock may need entries for crates that two features add together.
  cargo update --workspace --offline >/dev/null 2>&1 || cargo update --workspace >/dev/null
  if [ -n "$(git status --porcelain Cargo.lock)" ]; then
    git commit -q -m "Refresh Cargo.lock for the combined features" Cargo.lock
  fi
  echo "release -> $(git log -1 --format='%h') ($(git rev-list --count main..release) commits over upstream)"
fi

if [ "$TEST" = 1 ] && stage clippy; then
  on_release clippy
  cargo clippy --locked --all-targets -- -D warnings
fi

if [ "$TEST" = 1 ] && stage test; then
  on_release test
  cargo test --locked --all-targets
fi

if [ "$PUSH" = 1 ] && stage push; then
  on_release push
  # main is not pushed: the ruleset rejects it, the workflow owns it.
  # The lease covers a push made since the rebase stage fetched; the staleness
  # check there covers one made before it. Not --force-if-includes: a fresh
  # clone has no reflog for origin's branches, and git then refuses every
  # rebased branch.
  # --atomic: one refused branch refuses them all, so release never lands
  # beside a branch it was not built from.
  git push --atomic --force-with-lease origin release "${BRANCHES[@]}"
  echo "pushed release $(git rev-parse --short release) and ${#BRANCHES[@]} branches"
  # release is out by now: a cache that did not upload is a warning, and the
  # next push uploads it.
  save_rerere || echo "warning: the rerere cache was not uploaded to $RERERE_BRANCH" >&2
fi
