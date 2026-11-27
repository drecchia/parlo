#!/usr/bin/env bash
# Rebuilds the release branch of parlo on top of crmne/zapfast.
#
#   main                     mirror of upstream's main, never committed to.
#                            On GitHub it is protected by a ruleset and only
#                            the "Mirror main" workflow updates it; this
#                            script takes it from origin and never pushes it.
#   the base ($BASE below)   one commit over main: this script and its
#                            self-test, FORK.md, the workflows, the agents'
#                            release skill. Every feature sits on it.
#   feat/*                   one branch per feature, one commit over the base
#   release                  rebuilt every time: the base + a merge of every feature
#   fork/rerere              shared git rerere cache (conflict resolutions),
#                            so the workflow replays what was resolved by hand
#
# Usage: scripts/fork-sync.sh [--push] [--no-test]    every stage, in order
#        scripts/fork-sync.sh --stage <name>          one stage
#        scripts/fork-sync.sh --stage subject [<branch>]
#
# The stages, which the "Build release" workflow runs as one step each, in
# this order and in the same clone, so a failure names what failed:
#
#   rebase   fetch, then rebase the base onto origin's main and every
#            feature onto the base
#   merge    rebuild release from the base and the features
#   clippy   lint release
#   test     test release
#   push     push release, the base and the features, and upload the rerere
#            cache; nothing when origin has them all already
#
# Three more stages, never part of a full run: base and outdated for the
# "Rebase base" workflow, subject for "Fork checks":
#
#   base     the rebase stage for the base alone, then its push when it
#            moved, and the rerere cache
#   outdated read-only past a fetch of origin: whether origin's release lacks
#            origin's main or the tip of a branch in BRANCHES. Exit 0: release
#            is current. Exit 3: it is not, and the missing ones are named.
#            Any other exit status is an error.
#   subject  read-only past a fetch of origin: prints the subject of the
#            base's one commit over origin's main, which a pull request into
#            the base is titled after (`fixup! <subject>`); given a feature,
#            the subject of the feature's own commit instead; a branch that
#            origin lacks, or a feat/* one not in FEATURES, is an error
#
# Stops at the first conflict that neither rerere nor resolve_lock (a
# conflict left in Cargo.lock alone) resolves: resolve it,
# `git rebase --continue`, rerun with --push (which also uploads the
# resolution), or with --stage base when that stage stopped.
#
# FORK_SYNC_LOCK_CMD, when set, runs in place of the cargo commands that
# complete and check Cargo.lock (see refresh_lock); the self-test sets it.
set -euo pipefail

# An awk function, for the sequence editor and the subject stage: whether a
# subject is the base's commit (`drop` holds the base's subject) or a fixup
# of it, with or without the ` (#N)` GitHub adds to a squash merge.
BASE_COMMIT_AWK='
  function base_commit(s,  bare) {
    if (drop == "") return 0
    bare = s
    sub(/ \(#[0-9]+\)$/, "", bare)
    return s == drop || bare == drop || bare == "fixup! " drop
  }'

# As the rebase's sequence editor (see rebase_onto): after the branch's
# first commit, every `fixup! …` commit becomes a fixup of it. GitHub titles
# a squash merge `<pull request title> (#N)`, which git's own --autosquash
# does not match against the subject it names. With FORK_SYNC_DROP set to the
# base's subject, a feature's copy of the base's commit, and of its fixups,
# is dropped: the feature is replayed onto the base itself.
if [ "${1:-}" = --fold-fixups ]; then
  todo=$2
  # A todo line is `pick <hash> <subject>`; recent git writes
  # `pick <hash> # <subject>`.
  awk "$BASE_COMMIT_AWK"'
    BEGIN { first = 1; drop = ENVIRON["FORK_SYNC_DROP"] }
    /^pick / {
      subject = $0
      sub(/^pick [0-9a-f]+ (# )?/, "", subject)
      if (base_commit(subject)) { sub(/^pick/, "drop"); print; next }
      if (!first && subject ~ /^fixup! /) sub(/^pick/, "fixup")
      first = 0
    }
    { print }' "$todo" > "$todo.folded"
  mv "$todo.folded" "$todo"
  exit 0
fi

# Rebasing the base rewrites this file while bash is still reading it:
# run from a copy.
if [ -z "${FORK_SYNC_COPY:-}" ]; then
  copy=$(mktemp)
  cp "$0" "$copy"
  FORK_SYNC_COPY="$copy" exec bash "$copy" "$@"
fi
trap 'rm -f "$FORK_SYNC_COPY"' EXIT

# The base of the fork's development: one commit over main, and the branch
# every feature sits on. Its name is set here and nowhere else.
BASE=fork-base
# One commit each over the base, merged into release in this order.
FEATURES=(feat/mcp feat/remote-transcription feat/external-tools feat/http-api)
BRANCHES=("$BASE" "${FEATURES[@]}")
RERERE_BRANCH=fork/rerere
PUSH=0
TEST=1
STAGE=
OF=
while [ $# -gt 0 ]; do
  case "$1" in
    --push) PUSH=1 ;;
    --no-test) TEST=0 ;;
    --stage)
      STAGE=${2:-}
      shift
      ;;
    *)
      # `--stage subject <branch>`: the one positional argument.
      if [ "$STAGE" = subject ] && [ -z "$OF" ] && [ "${1#-}" = "$1" ]; then
        OF=$1
      else
        echo "unknown option: $1" >&2; exit 2
      fi
      ;;
  esac
  shift
done
case "$STAGE" in
  "" | rebase | merge | clippy | test | base | outdated | subject) ;;
  push) PUSH=1 ;;
  *) echo "unknown stage: $STAGE (rebase, merge, clippy, test, push, base, outdated, subject)" >&2; exit 2 ;;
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

# Completes Cargo.lock for the manifests checked out: what they need and the
# lock lacks is added, nothing it holds is upgraded. Offline first, since the
# crates are usually cached. FORK_SYNC_LOCK_CMD, when set, runs in its place,
# and stands for the check in resolve_lock as well: the self-test has neither
# a registry nor a network to give cargo.
refresh_lock() {
  if [ -n "${FORK_SYNC_LOCK_CMD:-}" ]; then
    bash -c "$FORK_SYNC_LOCK_CMD"
    return
  fi
  cargo update --workspace --offline >/dev/null 2>&1 || cargo update --workspace >/dev/null
}

# The crates whose versions differ between two locks, one per line, as
# `name <old versions> -> <new versions>`; `-` for a side without the crate.
lock_changes() { # lock_changes <old lock> <new lock>
  awk -v old="$1" '
    FNR == 1 || /^\[\[package\]\]/ { name = "" }
    /^name = / { name = $3; gsub(/"/, "", name) }
    /^version = / && name != "" {
      v = $3; gsub(/"/, "", v)
      if (FILENAME == old) { sep = (name in a) ? "," : ""; a[name] = a[name] sep v }
      else { sep = (name in b) ? "," : ""; b[name] = b[name] sep v }
    }
    END {
      for (n in a) if (!(n in b) || a[n] != b[n]) print n, a[n], "->", ((n in b) ? b[n] : "-")
      for (n in b) if (!(n in a)) print n, "-", "->", b[n]
    }' "$1" "$2" | sort
}

# A conflict left in Cargo.lock alone is mechanical: the side being built on
# (the base a branch is rebased onto, or release in the merge stage) keeps
# its lock, and cargo adds what <branch>'s manifests need. A conflict in any
# other file, or a cargo that fails or is missing (as on "Rebase base"), is
# left to a person as before, with the conflict markers back in Cargo.lock.
resolve_lock() { # resolve_lock <branch>
  local old changes
  [ "$(git diff --name-only --diff-filter=U)" = Cargo.lock ] || return 1
  old=$(mktemp)
  git show "$1:Cargo.lock" > "$old" 2>/dev/null || : > "$old"
  if git checkout -q --ours -- Cargo.lock && refresh_lock &&
    { [ -n "${FORK_SYNC_LOCK_CMD:-}" ] || cargo metadata --locked --format-version 1 >/dev/null; }; then
    git add Cargo.lock
    changes=$(lock_changes "$old" Cargo.lock | awk '{ printf "%s%s", (NR > 1 ? "; " : ""), $0 }')
    rm -f "$old"
    echo "Cargo.lock: $1's conflict resolved automatically (the lock it is built on, completed by cargo); crates changed from $1's lock: ${changes:-none}"
    return 0
  fi
  rm -f "$old"
  git checkout -q -m -- Cargo.lock
  echo "Cargo.lock: completing the lock for $1 failed; left to resolve by hand" >&2
  return 1
}

# Replay main..HEAD onto <onto>, folding the `fixup! …` commits that
# squash-merged pull requests leave into the branch's first commit, so each
# branch stays one commit. Given the base's subject, the base's commit and its
# fixups are dropped on the way. When rerere resolved every conflict, or the
# one left is in Cargo.lock alone (resolve_lock), carry on by itself.
rebase_onto() { # rebase_onto <branch> <onto> [<base subject>]
  FORK_SYNC_DROP="${3:-}" GIT_SEQUENCE_EDITOR="bash '$FORK_SYNC_COPY' --fold-fixups" \
    git rebase -q -i --onto "$2" main && return 0
  local tries=0
  while [ "$tries" -lt 100 ]; do
    tries=$((tries + 1))
    # A failure that left no rebase in progress never got going: report it,
    # rather than push the branch as it was.
    [ -d "$(git rev-parse --git-path rebase-merge)" ] ||
      [ -d "$(git rev-parse --git-path rebase-apply)" ] || return 1
    if unmerged; then
      resolve_lock "$1" || return 1
    else
      echo "rerere resolved the conflict; continuing"
    fi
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

# What the rebase and base stages do first: fetch, refuse a stale local
# copy of the branches given, load the rerere cache, take main from origin.
prepare_rebase() { # prepare_rebase <branch...>
  local branch tip seen at
  # The only fetch, and of origin alone: upstream's commits reach the fork
  # through origin's main, which only "Mirror main" moves. The push leases
  # against what this fetch saw.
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

  # -B names origin/main outright: a fresh clone has no local main, and an
  # older clone may hold one that is not GitHub's.
  git checkout -q -B main origin/main
  echo "main -> $(git log -1 --format='%h %s')"
}

# Rebase one branch onto <onto> and hold it to one commit over it.
rebase_branch() { # rebase_branch <branch> <onto> [<base subject>]
  local ahead first
  git checkout -q "$1"
  if ! rebase_onto "$1" "$2" "${3:-}"; then
    echo
    echo "rebasing $1 onto $2 ($(git rev-parse --short "$2")) stopped: a conflict, or git's error above." >&2
    if [ "$STAGE" = base ]; then
      echo "Resolve it, run 'git rebase --continue', then rerun this script with --stage base;" >&2
    else
      echo "Resolve it, run 'git rebase --continue', then rerun this script with --push;" >&2
    fi
    echo "the resolution is saved to $RERERE_BRANCH and replayed from then on." >&2
    exit 1
  fi
  # One commit per branch: a pull request squash-merged without its
  # `fixup! <subject>` title stays a commit of its own and stops here.
  ahead=$(git rev-list --count "$2..HEAD")
  if [ "$ahead" != 1 ]; then
    first=$(git rev-list --reverse "$2..HEAD" | head -n 1)
    echo "$1 is $ahead commits over $2, and each branch is one commit:" >&2
    git log --format='  %h %s' "$2..HEAD" >&2
    echo "squash-merge its pull requests as 'fixup! $(git log -1 --format=%s "$first")'." >&2
    exit 1
  fi
  echo "$1 rebased: 1 commit over $2"
}

# own_subject <branch> [<base subject>]: the subject of origin's <branch>'s
# own commit, the oldest over origin's main that is no fixup and, given the
# base's subject, not the base's commit or one of its fixups either.
own_subject() {
  git log --reverse --format=%s "origin/main..origin/$1" |
    FORK_SYNC_DROP="${2:-}" awk "$BASE_COMMIT_AWK"'
      BEGIN { drop = ENVIRON["FORK_SYNC_DROP"] }
      !found && !base_commit($0) && !/^fixup! / { print; found = 1 }'
}

# The date of the newest of the commits given, as GIT_*_DATE takes it.
newest_date() { echo "@$(git show -s --format=%ct "$@" | sort -n | tail -n 1) +0000"; }

# Whether origin has every branch given where it is here.
on_origin() {
  local ref
  for ref in "$@"; do
    [ "$(git rev-parse "refs/heads/$ref")" = "$(git rev-parse -q --verify "refs/remotes/origin/$ref" || true)" ] ||
      return 1
  done
}

if stage rebase; then
  prepare_rebase "${BRANCHES[@]}"
  rebase_branch "$BASE" main
  # Every feature is replayed from main, whatever it sat on: main itself, an
  # older base, or this one. The base's commit is told apart by its subject,
  # not found by SHA: a base that moved without the features is no ancestor
  # of theirs any more, and replaying its old commit would conflict.
  base_subject=$(git log -1 --format=%s "$BASE")
  for branch in "${FEATURES[@]}"; do
    rebase_branch "$branch" "$BASE" "$base_subject"
  done
  # Back to the branch this script lives on: the next stage is run from it.
  git checkout -q "$BASE"
fi

# Only when named: it moves the fork's own base onto a new main apart from
# the features, so a failure here is about the base alone. The features
# follow it in the next full run.
if [ "$STAGE" = base ]; then
  echo "== base"
  prepare_rebase "$BASE"
  rebase_branch "$BASE" main
  before=$(git rev-parse "origin/$BASE")
  if [ "$(git rev-parse "$BASE")" = "$before" ]; then
    echo "$BASE already on main: nothing to push"
  else
    git push --force-with-lease origin "$BASE"
    echo "pushed $BASE $(git rev-parse --short "$before") -> $(git rev-parse --short "$BASE")"
    save_rerere || echo "warning: the rerere cache was not uploaded to $RERERE_BRANCH" >&2
  fi
fi

# Only when named, and read-only past the fetch: BRANCHES is the one list of
# what release must hold, so "Rebase base" asks here whether to start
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

# Only when named, and read-only past the fetch: the subject the next sync
# folds every `fixup! …` into, the base's own commit, or a feature's when one
# is named. Only the subject goes to stdout.
if [ "$STAGE" = subject ]; then
  git fetch -q origin
  if [ -n "$OF" ] && [ "$OF" != "$BASE" ]; then
    git rev-parse -q --verify "refs/remotes/origin/$OF" >/dev/null ||
      { echo "origin has no branch $OF" >&2; exit 1; }
    case " ${FEATURES[*]} " in
      *" $OF "*) ;;
      *) echo "$OF is not a synced branch: it is not in FEATURES in scripts/fork-sync.sh, so the sync neither rebases it nor merges it into release" >&2; exit 1 ;;
    esac
  fi
  subject=$(own_subject "$BASE")
  if [ -n "$OF" ] && [ "$OF" != "$BASE" ]; then
    [ -n "$subject" ] || { echo "origin/$BASE has no commit over origin/main but fixups" >&2; exit 1; }
    subject=$(own_subject "$OF" "$subject")
  fi
  [ -n "$subject" ] || { echo "origin/${OF:-$BASE} has no commit of its own over origin/main" >&2; exit 1; }
  echo "$subject"
  exit 0
fi

if stage merge; then
  git checkout -q -B release "$BASE"
  for branch in "${FEATURES[@]}"; do
    # Dated as the newer of the commits it joins, not by the clock: a run
    # with nothing new rebuilds release SHA for SHA, and pushes nothing.
    when=$(newest_date HEAD "$branch")
    if ! GIT_AUTHOR_DATE=$when GIT_COMMITTER_DATE=$when \
      git merge --no-ff -q -m "Merge $branch into release" "$branch"; then
      if unmerged; then
        if ! resolve_lock "$branch"; then
          echo "conflict merging $branch into release; resolve, commit, rerun with --push." >&2
          exit 1
        fi
      else
        echo "rerere resolved the merge of $branch"
      fi
      GIT_AUTHOR_DATE=$when GIT_COMMITTER_DATE=$when git commit -q --no-edit
    fi
  done

  # Cargo.lock may need entries for crates that two features add together.
  refresh_lock
  if [ -n "$(git status --porcelain Cargo.lock)" ]; then
    when=$(newest_date HEAD)
    GIT_AUTHOR_DATE=$when GIT_COMMITTER_DATE=$when \
      git commit -q -m "Refresh Cargo.lock for the combined features" Cargo.lock
  fi
  echo "release -> $(git log -1 --format='%h') ($(git rev-list --count main..release) commits over main)"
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
  if on_origin release "${BRANCHES[@]}"; then
    echo "release and the branches are on origin already: nothing to push"
  else
    # main is not pushed: the ruleset rejects it, the workflow owns it.
    # The lease covers a push made since the rebase stage fetched; the
    # staleness check there covers one made before it. Not
    # --force-if-includes: a fresh clone has no reflog for origin's branches,
    # and git then refuses every rebased branch.
    # --atomic: one refused branch refuses them all, so release never lands
    # beside a branch it was not built from.
    git push --atomic --force-with-lease origin release "${BRANCHES[@]}"
    echo "pushed release $(git rev-parse --short release) and ${#BRANCHES[@]} branches"
  fi
  # release is out by now: a cache that did not upload is a warning, and the
  # next push uploads it.
  save_rerere || echo "warning: the rerere cache was not uploaded to $RERERE_BRANCH" >&2
fi
