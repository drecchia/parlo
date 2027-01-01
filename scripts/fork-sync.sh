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
#        scripts/fork-sync.sh --stage trial <target> [<commit>]
#
# The stages, which the "Build release" workflow runs as one step each, in
# this order and in the same clone, so a failure names what failed:
#
#   rebase   fetch, then rebase the base onto origin's main and every
#            feature onto the base
#   merge    rebuild release from the base and the features
#   clippy   lint release
#   test     test release
#   plugins  test and package each plugin in release, and have the Parlo that
#            the test stage built say whether it can run it and play the
#            plugin's stories; nothing when release has no plugin
#   push     push release, the base and the features, and upload the rerere
#            cache; nothing when origin has them all already
#
# Four more stages, never part of a full run: base and outdated for the
# "Rebase base" workflow, subject and trial for "Fork checks":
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
#   trial    read-only past a fetch of origin: whether release still
#            assembles once <commit> (HEAD when not given: the merge commit
#            of a pull request in "Fork checks", a dev/ branch locally) is
#            squash-merged into <target>, the base or a feature. It runs the
#            rebase and merge stages in a scratch clone under the git
#            directory, removed on the way out, then has cargo read the
#            merged manifest. It also holds each feat/plugin-<name> branch to
#            its own folder, plugins/<name>/, which is what keeps any two of
#            them from conflicting; feat/plugin-host, the runtime, is no
#            plugin. No branch moves, here or on origin. Exit 0: release
#            assembles, or what is wrong is wrong without the commit too,
#            which is said. Exit 1: the commit adds a conflict, an invalid
#            manifest or a file outside a plugin's folder, and the branches
#            and files are named.
#
# Stops at the first conflict that neither rerere, nor resolve_lists (both
# sides added entries of their own at one place in a list), nor resolve_lock
# (a conflict left in Cargo.lock alone) resolves: resolve it,
# `git rebase --continue`, rerun with --push (which also uploads the
# resolution), or with --stage base when that stage stopped.
#
# FORK_SYNC_LOCK_CMD, when set, runs in place of the cargo commands that
# complete and check Cargo.lock (see refresh_lock); the self-test sets it.
# FORK_SYNC_MANIFEST_CMD, when set, runs in place of the cargo command that
# reads the merged manifest in a trial (see check_manifest), likewise.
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

# Resolves a file's conflicts when each is two sides adding
# entries of their own at the same place: git's markers, with the common
# version between them (diff3), in the file, the resolved one on stdout, the
# number of conflicts on stderr. Exit 1, for a person to resolve, when any
# conflict is anything else. Both sides are kept only when the common version
# is empty there and every line either side adds is a comment, an attribute or
# one entry whose order means nothing: a module, a named field with its type
# or value, a Cargo.toml key. The same name on both sides, an entry that spans
# lines, and one with a number for an index (`row.get(28)`) are refused.
list_entries() { # list_entries <file>
  awk -v toml="$([ "${1##*.}" = toml ] && echo 1)" '
  function name_of(line) { # the entry on this line; "#" a comment; "" neither
    sub(/^[ \t]+/, "", line); sub(/[ \t\r]+$/, "", line)
    if (line == "" || line ~ /^\/\// || line ~ /^#/) return "#"
    if (line ~ /^(pub(\([a-z]+\))? )?mod [a-z0-9_]+;$/) {
      sub(/;$/, "", line); sub(/^.*mod /, "", line); return "mod " line
    }
    if (line ~ /^(pub(\([a-z]+\))? )?[a-z_][a-z0-9_]*: [^;{}]*,$/ && line !~ /[(\[][0-9]+[)\]]/) {
      sub(/^pub(\([a-z]+\))? /, "", line); sub(/:.*/, "", line); return "field " line
    }
    if (toml && line ~ /^[A-Za-z0-9_-]+ = ("[^"]*"|\{.*\})$/) { sub(/ = .*/, "", line); return "key " line }
    return ""
  }
  function entries(text, names,   lines, n, i, name, last) {
    n = split(text, lines, "\n"); last = "#"
    for (i = 1; i < n; i++) {
      name = name_of(lines[i])
      if (name == "" || (name != "#" && name in names)) return 0
      if (name != "#") names[name] = 1
      if (lines[i] !~ /^[ \t\r]*$/) last = name
    }
    return last != "#" # a comment last would describe what is no longer below it
  }
  /^<<<<<<< / { side = 1; part[1] = part[2] = part[3] = ""; next }
  side && /^\|\|\|\|\|\|\| / { side = 2; next }
  side && /^=======\r?$/ { side = 3; next }
  side && /^>>>>>>> / {
    side = 0; split("", names)
    if (part[2] != "" || !entries(part[1], names) || !entries(part[3], names)) exit bad = 1
    printf "%s%s", part[1], part[3]; count++; next
  }
  side { part[side] = part[side] $0 "\n"; next }
  { print }
  END { if (bad || side || !count) exit 1; print count > "/dev/stderr" }' "$1"
}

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
TRIAL_DIR=
trap 'rm -f "$FORK_SYNC_COPY"; [ -z "$TRIAL_DIR" ] || rm -rf "$TRIAL_DIR"' EXIT

# The base of the fork's development: one commit over main, and the branch
# every feature sits on. Its name is set here and nowhere else.
BASE=fork-base
# One commit each over the base, merged into release in this order.
FEATURES=(feat/plugin-host feat/plugin-transcription feat/plugin-translation feat/plugin-tone-guard feat/plugin-message-history feat/plugin-cross-account-forward feat/plugin-external-tools feat/plugin-call-transcription feat/plugin-http-api feat/plugin-mcp feat/plugin-status-check feat/plugin-typo-fix feat/plugin-scam-shield feat/plugin-calc feat/plugin-tldr feat/plugin-explain-like-5 feat/plugin-time-zones)
BRANCHES=("$BASE" "${FEATURES[@]}")
RERERE_BRANCH=fork/rerere
PUSH=0
TEST=1
STAGE=
OF=
WITH=
while [ $# -gt 0 ]; do
  case "$1" in
    --push) PUSH=1 ;;
    --no-test) TEST=0 ;;
    --stage)
      STAGE=${2:-}
      shift
      ;;
    *)
      # `--stage subject <branch>` and `--stage trial <target> <commit>`:
      # the positional arguments.
      if { [ "$STAGE" = subject ] || [ "$STAGE" = trial ]; } && [ -z "$OF" ] && [ "${1#-}" = "$1" ]; then
        OF=$1
      elif [ "$STAGE" = trial ] && [ -z "$WITH" ] && [ "${1#-}" = "$1" ]; then
        WITH=$1
      else
        echo "unknown option: $1" >&2; exit 2
      fi
      ;;
  esac
  shift
done
case "$STAGE" in
  "" | rebase | merge | clippy | test | plugins | base | outdated | subject | trial) ;;
  push) PUSH=1 ;;
  *) echo "unknown stage: $STAGE (rebase, merge, clippy, test, plugins, push, base, outdated, subject, trial)" >&2; exit 2 ;;
esac

# Whether this run includes a stage: all of them without --stage.
stage() {
  [ -z "$STAGE" ] || [ "$STAGE" = "$1" ] || return 1
  echo "== $1"
}
# clippy, test, plugins and push work on the release that the merge stage left checked out.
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

# The trial stage runs the rebase and merge stages in a scratch clone with
# FORK_SYNC_TRIAL naming a file. Where a real run stops, at a branch that
# does not rebase or merge, a trial writes a line there for each file in
# conflict, `<stage>|<branch>|<file>|<what it met>`, and carries on without
# the branch: one run lists every such branch, and what is found is found by
# the code that builds release.
trial() { [ -n "${FORK_SYNC_TRIAL:-}" ]; }
trial_note() { echo "$1|$2|$3|${4:-}" >> "$FORK_SYNC_TRIAL"; } # trial_note <stage> <branch> <file> [<what it met>]
# Whether a trial left <branch> where it was, its rebase having stopped.
trial_left_out() {
  trial && awk -F'|' -v branch="$1" '$1 == "rebase" && $2 == branch { found = 1 } END { exit !found }' "$FORK_SYNC_TRIAL"
}

# The folder a feature must keep to: plugins/<name>/ for feat/plugin-<name>,
# nothing for any other.
plugin_folder() { # plugin_folder <branch>
  case "$1" in
    feat/plugin-host) ;;
    feat/plugin-*) echo "plugins/${1#feat/plugin-}/" ;;
  esac
}

# In a trial, note each file that a plugin's branch changes outside its
# folder. Without renames, or a file moved in from elsewhere would show only
# where it went.
trial_plugin_folder() { # trial_plugin_folder <branch>
  local folder file
  folder=$(plugin_folder "$1")
  [ -n "$folder" ] || return 0
  while IFS= read -r -d '' file; do
    trial_note outside "$1" "${file//[|$'\n']//}" "$folder"
  done < <(git diff --name-only --no-renames -z "$BASE" "$1" -- . ":(exclude,top)$folder")
}

# Of the features given, already merged, those that <branch> collides with in
# <file>: the ones whose own merge with it conflicts there, or, when none
# does by itself, the ones that change the file.
colliders() { # colliders <branch> <file> [<feature>...]
  local branch=$1 file=$2 other alone="" touching=""
  shift 2
  for other in "$@"; do
    git diff --quiet "$BASE" "$other" -- "$file" && continue
    touching="$touching $other"
    # merge-tree exits 1 on a conflict, which is the answer wanted here.
    if { git merge-tree --write-tree --name-only --no-messages "$other" "$branch" 2>/dev/null || true; } |
      grep -qxF "$file"; then
      alone="$alone $other"
    fi
  done
  alone=${alone:-$touching}
  echo "${alone# }"
}

# In a trial, the merge of <branch> that stopped: note each file in conflict
# with the features it collides with, show the conflict, then merge the
# branch again keeping release's side of each conflicting hunk, so that the
# features after it are still tried against the rest of it. Fails when even
# that does not merge, and the branch is left out.
trial_merge_conflict() { # trial_merge_conflict <branch> [<merged feature>...]
  local branch=$1 file
  shift
  while IFS= read -r file; do
    trial_note merge "$branch" "$file" "$(colliders "$branch" "$file" "$@")"
  done < <(git diff --name-only --diff-filter=U)
  git diff --diff-filter=U | sed -n '1,40p'
  git merge --abort
  git merge --no-ff -q -X ours -m "Merge $branch into release" "$branch" >/dev/null 2>&1 && return 0
  git merge --abort 2>/dev/null || git reset -q --hard
  return 1
}

# Whether cargo can read the manifests checked out. A key that two features
# both add merges without a conflict, twice, and the manifest is then
# invalid: `cargo metadata --no-deps` reads it without resolving or building
# anything. FORK_SYNC_MANIFEST_CMD, when set, runs in its place, as
# FORK_SYNC_LOCK_CMD does for the lock; the self-test sets it. Where there is
# neither, nothing is checked, and that is said.
check_manifest() {
  if [ -n "${FORK_SYNC_MANIFEST_CMD:-}" ]; then
    bash -c "$FORK_SYNC_MANIFEST_CMD"
  elif command -v cargo >/dev/null 2>&1; then
    cargo metadata --no-deps --format-version 1 >/dev/null
  else
    echo "trial: notice: no cargo here, so the merged manifest was not checked"
  fi
}

# Completes Cargo.lock for the manifests checked out: what they need and the
# lock lacks is added, nothing it holds is upgraded. Never --offline: a version
# the lock names but this computer has not cached would be replaced by an older
# one that is. FORK_SYNC_LOCK_CMD, when set, runs in its place,
# and stands for the check in resolve_lock as well: the self-test has neither
# a registry nor a network to give cargo.
refresh_lock() {
  if [ -n "${FORK_SYNC_LOCK_CMD:-}" ]; then
    bash -c "$FORK_SYNC_LOCK_CMD"
    return
  fi
  cargo update --workspace >/dev/null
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

# The conflicts that are only two sides adding entries at the same place in a
# list (list_entries), the commonest by far between upstream and a
# feature: both sides' entries are kept. Whole files only: one with any other
# conflict in it is left as it was. A wrong pick would have to compile and
# pass the tests of "Build release" to get further.
resolve_lists() { # resolve_lists <branch>
  local file kept count
  kept=$(mktemp)
  while IFS= read -r file; do
    case "$file" in *.rs | Cargo.toml | */Cargo.toml) ;; *) continue ;; esac
    # Both sides must have the file: a deletion is a decision.
    [ "$(git ls-files -u -- "$file" | wc -l)" = 3 ] || continue
    git checkout -q --conflict=diff3 -- "$file" || continue
    if count=$(list_entries "$file" 2>&1 >"$kept"); then
      cat "$kept" > "$file"
      git add -- "$file"
      echo "$file: $1 and the side it is built on both added entries at $count place(s); both kept"
    else
      git checkout -q -m -- "$file"
    fi
  done < <(git diff --name-only --diff-filter=U)
  rm -f "$kept"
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
    if trial && [ "${FORK_SYNC_LOCK_CMD:-}" = true ]; then
      echo "trial: notice: $1's conflict in Cargo.lock alone counts as resolved: no lock is completed here, as it is by cargo in \"Build release\""
    fi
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
# fixups are dropped on the way. When rerere resolved every conflict, or what
# it left is lists (resolve_lists) or Cargo.lock alone (resolve_lock), carry
# on by itself.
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
    if ! unmerged; then
      echo "rerere resolved the conflict; continuing"
    else
      resolve_lists "$1"
      ! unmerged || resolve_lock "$1" || return 1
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

# What the rebase and base stages do first: fetch, move a local copy that is
# only behind origin up to it, refuse a stale local copy of the branches given, load the rerere cache, take main from origin.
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
    # Behind origin with nothing of its own, as the workflows' checkout is
    # when a pull request is merged into the branch during the run: move it
    # up to origin, which loses nothing. Not when that changes this script
    # (FEATURES lives here): the copy running now is the old one, so stop,
    # and the run that merge starts builds it with the new script.
    if [ "$seen" = 0 ] && git merge-base --is-ancestor "refs/heads/$branch" "$tip"; then
      if ! git diff --quiet "refs/heads/$branch" "$tip" -- scripts/fork-sync.sh; then
        echo "origin/$branch ($(git rev-parse --short "$tip")) moved during this run and changes scripts/fork-sync.sh." >&2
        echo "Run the sync again from origin's $branch (the run its merge started does)." >&2
        exit 1
      fi
      if [ "$(git symbolic-ref -q HEAD)" = "refs/heads/$branch" ]; then
        git merge -q --ff-only "$tip" && seen=1
      else
        git update-ref "refs/heads/$branch" "$tip" && seen=1
      fi
      [ "$seen" = 0 ] || echo "local $branch was behind origin/$branch: moved up to $(git rev-parse --short "$tip")"
    fi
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
  local ahead first file noted=0
  git checkout -q "$1"
  if ! rebase_onto "$1" "$2" "${3:-}"; then
    if trial; then
      while IFS= read -r file; do
        trial_note rebase "$1" "$file" "$2"
        noted=1
      done < <(git diff --name-only --diff-filter=U)
      [ "$noted" = 1 ] || trial_note rebase "$1" - "$2"
      git diff --diff-filter=U | sed -n '1,40p'
      git rebase --abort 2>/dev/null || true
      echo "trial: $1 does not rebase onto $2: left where it was, and out of the merge"
      # Nothing to put the features on: the trial ends here.
      [ "$1" != "$BASE" ] || exit 0
      return 0
    fi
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
    # Its content is on the base all the same: a trial merges it.
    if trial; then
      trial_note commits "$1" - "$ahead commits over $2"
      return 0
    fi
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
    if trial && ! trial_left_out "$branch"; then trial_plugin_folder "$branch"; fi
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

# One assembly of release for the trial stage, in a scratch clone of this one
# that borrows its objects: the rebase and merge stages of this script, run
# there on origin's branches as this clone last fetched them. Given a target,
# a commit and a subject, the target first takes the commit as a squash merge
# titled `fixup! <subject>` would leave it. What does not rebase or merge is
# noted in <name>.notes, one line per branch and file.
trial_assemble() { # trial_assemble <name> [<target> <commit> <subject>]
  local dir=$TRIAL_DIR/$1 common name
  common=$(git rev-parse --path-format=absolute --git-common-dir)
  : > "$dir.notes"
  git init -q "$dir"
  echo "$common/objects" > "$dir/.git/objects/info/alternates"
  (
    cd "$dir"
    git config user.name "fork-sync trial"
    git config user.email "fork-sync-trial@invalid"
    # Its origin is this clone's picture of origin, and takes no push.
    git remote add origin "$common"
    git config remote.origin.fetch '+refs/remotes/origin/*:refs/remotes/origin/*'
    git config remote.origin.pushurl "a trial pushes nothing"
    git fetch -q origin
    # Every branch by name: with that refspec, git does not make a local
    # branch from origin's on its own at the first checkout.
    for name in "${BRANCHES[@]}"; do
      git branch -q --no-track "$name" "origin/$name"
    done
    git checkout -q "$BASE"
    if [ -n "${2:-}" ]; then
      git checkout -q "$2"
      if ! git merge -q --squash "$3" >/dev/null 2>&1; then
        echo "$(git rev-parse --short "$3") does not merge into origin/$2: rebase it onto origin/$2 first (FORK.md, \"Working on a branch\")." >&2
        exit 1
      fi
      git diff --cached --quiet || git commit -q -m "fixup! $4"
      git checkout -q "$BASE"
    fi
    for name in rebase merge; do
      env -u FORK_SYNC_COPY FORK_SYNC_TRIAL="$dir.notes" FORK_SYNC_LOCK_CMD="${FORK_SYNC_LOCK_CMD:-true}" \
        bash "$FORK_SYNC_COPY" --stage "$name"
    done
  )
}

# The notes of a trial on stdin, a line to read for each.
trial_describe() {
  awk -F'|' '
    $1 == "rebase" && $3 == "-" { print "  " $2 " does not rebase onto " $4; next }
    $1 == "rebase" { print "  " $2 " does not rebase onto " $4 ": conflict in " $3; next }
    $1 == "commits" { print "  " $2 " is " $4 ", and each branch is one commit"; next }
    $1 == "merge" { print "  " $2 " conflicts with " ($4 == "" ? "the features merged before it" : $4) " in " $3; next }
    $1 == "outside" { print "  " $2 " changes " $3 ", outside " $4; next }
    $1 == "manifest" { print "  the merged " $3 " is invalid: " $4 }'
}

# Only when named, and read-only past the fetch: whether release would still
# assemble with <commit> squash-merged into <target>. The assembly runs
# twice at most: with the commit, and, when that leaves notes, without it,
# since the commit is answerable only for the notes it adds. A note is the
# same note when its stage, branch and file are.
if [ "$STAGE" = trial ]; then
  echo "== trial"
  [ -n "$OF" ] || { echo "usage: scripts/fork-sync.sh --stage trial <target> [<commit>]" >&2; exit 2; }
  commit=$(git rev-parse -q --verify "${WITH:-HEAD}^{commit}") ||
    { echo "no commit ${WITH:-HEAD}" >&2; exit 1; }
  if [ "$(git rev-parse --is-shallow-repository)" != false ]; then
    echo "the trial needs the whole history: check out with fetch-depth: 0, or run git fetch --unshallow" >&2
    exit 1
  fi
  # What the assembly reads, named outright: a pull request's checkout, or a
  # clone of one branch, may not fetch them all by itself.
  refs=()
  for ref in main "${BRANCHES[@]}"; do
    refs+=("+refs/heads/$ref:refs/remotes/origin/$ref")
  done
  git fetch -q origin "${refs[@]}"
  git fetch -q origin "+refs/heads/$RERERE_BRANCH:refs/remotes/origin/$RERERE_BRANCH" 2>/dev/null || true
  # The subject stage names the title, and refuses a target that is not synced.
  subject=$(env -u FORK_SYNC_COPY bash "$FORK_SYNC_COPY" --stage subject "$OF")
  # Under the git directory, not the system's temporary one: it holds two
  # checkouts for a moment, and git never lists it.
  TRIAL_DIR=$(mktemp -d "$(git rev-parse --path-format=absolute --git-common-dir)/fork-sync-trial.XXXXXX")

  echo "-- origin's branches, with $(git rev-parse --short "$commit") merged into $OF"
  trial_assemble with "$OF" "$commit" "$subject"
  if [ ! -s "$TRIAL_DIR/with.notes" ]; then
    echo "trial: pass: with this change in $OF, release assembles from $BASE and ${#FEATURES[@]} features"
    exit 0
  fi
  echo "-- origin's branches as they are"
  trial_assemble without
  added=$(awk -F'|' -v known="$TRIAL_DIR/without.notes" '
    BEGIN { while ((getline line < known) > 0) { split(line, f, "|"); old[f[1] "|" f[2] "|" f[3]] = 1 } }
    !(($1 "|" $2 "|" $3) in old)' "$TRIAL_DIR/with.notes")
  there=$(awk -F'|' -v known="$TRIAL_DIR/without.notes" '
    BEGIN { while ((getline line < known) > 0) { split(line, f, "|"); old[f[1] "|" f[2] "|" f[3]] = 1 } }
    ($1 "|" $2 "|" $3) in old' "$TRIAL_DIR/with.notes")
  if [ -n "$there" ]; then
    echo "trial: origin's branches as they are, with or without this change:"
    echo "$there" | trial_describe
  fi
  if [ -z "$added" ]; then
    echo "trial: pass with a notice: origin's branches do not pass as they are, and this change in $OF adds nothing to that"
    exit 0
  fi
  echo "trial: this change in $OF adds:"
  echo "$added" | trial_describe
  what="release no longer assembles"
  # Nothing but files outside a plugin's folder: release does assemble.
  grep -qv '^outside|' <<< "$added" || what="a plugin's branch leaves its folder"
  echo "trial: FAIL: with this change in $OF, $what:$(echo "$added" | trial_describe | awk '{ sub(/^  /, ""); printf "%s %s", (NR > 1 ? ";" : ""), $0 }')"
  if grep -q '^outside|' <<< "$added"; then
    echo "What several plugins need goes to $BASE, and what Parlo itself needs to feat/plugin-host, each in a pull request of its own."
  fi
  if grep -qv '^outside|' <<< "$added"; then
    echo "Move the change away from the other feature's lines, or declare a shared dependency in both with the same lines at the same place (FORK.md, \"Rules that keep the rebase cheap\")."
  fi
  exit 1
fi

if stage merge; then
  if trial_left_out "$BASE"; then
    echo "trial: $BASE did not rebase: nothing to merge"
    exit 0
  fi
  git checkout -q -B release "$BASE"
  merged=()
  for branch in "${FEATURES[@]}"; do
    trial_left_out "$branch" && continue
    # Dated as the newer of the commits it joins, not by the clock: a run
    # with nothing new rebuilds release SHA for SHA, and pushes nothing.
    when=$(newest_date HEAD "$branch")
    if ! GIT_AUTHOR_DATE=$when GIT_COMMITTER_DATE=$when \
      git merge --no-ff -q -m "Merge $branch into release" "$branch"; then
      if unmerged; then
        resolve_lists "$branch"
        if unmerged && ! resolve_lock "$branch"; then
          if trial; then
            ! trial_merge_conflict "$branch" ${merged[@]+"${merged[@]}"} || merged+=("$branch")
            continue
          fi
          echo "conflict merging $branch into release; resolve, commit, rerun with --push." >&2
          exit 1
        fi
      else
        echo "rerere resolved the merge of $branch"
      fi
      GIT_AUTHOR_DATE=$when GIT_COMMITTER_DATE=$when git commit -q --no-edit
    fi
    merged+=("$branch")
  done

  # Cargo.lock may need entries for crates that two features add together.
  refresh_lock
  if [ -n "$(git status --porcelain Cargo.lock)" ]; then
    when=$(newest_date HEAD)
    GIT_AUTHOR_DATE=$when GIT_COMMITTER_DATE=$when \
      git commit -q -m "Refresh Cargo.lock for the combined features" Cargo.lock
  fi
  echo "release -> $(git log -1 --format='%h') ($(git rev-list --count main..release) commits over main)"

  # A real run has had cargo read the merged manifest by now, to complete
  # the lock; a trial completes no lock, and asks for that reading alone.
  if trial; then
    if problem=$(check_manifest 2>&1); then
      [ -z "$problem" ] || echo "$problem"
    else
      echo "$problem" | sed -n '1,12p'
      trial_note manifest release Cargo.toml \
        "$(echo "$problem" | awk 'NF { printf "%s%s", (n++ ? " " : ""), $0 } n == 2 { exit }' | tr -s ' ' | tr '|' '/')"
    fi
  fi
fi

# Our egui_glow replaces crmne/egui's whole crate (FORK.md), so a change of
# theirs to it would be lost without a conflict. EGUI_GLOW_TREE is their crate
# as our branch has it.
EGUI_GLOW_TREE=999aed854e2b9218cb97b71079d70b4ed4108600
check_egui_glow() {
  local rev tree
  grep -q '^egui_glow = .*github.com/drecchia/egui"' Cargo.toml || return 0
  rev=$(sed -n 's|^egui_glow = .*github.com/crmne/egui", rev = "\([0-9a-f]*\)".*|\1|p' Cargo.toml)
  git fetch -q --depth 1 --filter=blob:none https://github.com/crmne/egui "$rev" || return 1
  tree=$(git rev-parse "FETCH_HEAD:crates/egui_glow") || return 1
  [ "$tree" = "$EGUI_GLOW_TREE" ] && return 0
  echo "crmne/egui changed crates/egui_glow at $rev, and Parlo's copy hides it." >&2
  echo "Has it the fix of emilk/egui#9286? Then remove Parlo's copy. If not, renew it. Both: FORK.md, egui_glow." >&2
  return 1
}

if [ "$TEST" = 1 ] && stage clippy; then
  on_release clippy
  check_egui_glow
  cargo clippy --locked --all-targets -- -D warnings
fi

if [ "$TEST" = 1 ] && stage test; then
  on_release test
  cargo test --locked --all-targets
fi

# Each plugin is a workspace of its own, which Parlo's tests never see. All of
# them are tried, so one run names every one that fails.
test_plugins() {
  local parlo=${CARGO_TARGET_DIR:-target}/debug/zapfast out=target/bundled
  local python toml folder package id story stories locks failed="" played=target/stories.log
  if ! compgen -G 'plugins/*/parlo-plugin.toml' >/dev/null; then
    echo "no plugin in release: nothing to do"
    return 0
  fi
  # Windows has a python3 that only opens its store.
  for python in python3 python; do
    ! "$python" -c "" 2>/dev/null || break
  done
  export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/plugins}"
  rm -rf "$out"
  mkdir -p "$out"
  for toml in plugins/*/parlo-plugin.toml; do
    folder=${toml%/*}
    echo "-- $folder"
    (cd "$folder" && cargo test) || failed="$failed; the tests of $folder"
  done
  # As the Windows and Linux builds make them.
  "$python" plugins/sdk/scripts/package.py --all --out "$out" || failed="$failed; package.py --all"
  if [ ! -d src/plugins ]; then
    echo "no plugin host in release: no package was read"
  elif [ ! -x "$parlo" ]; then
    failed="$failed; no $parlo to read the packages with: run the test stage first"
  elif ! grep -q "parlo plugin" <<< "$("$parlo" plugin --help 2>&1 || true)"; then
    # Without the command, Parlo answers with its own help or an error.
    echo "this Parlo has no plugin command: no package was read and no story played"
  else
    for package in "$out"/*.parlo-plugin; do
      [ -e "$package" ] || continue
      # Without a line for each text that is not translated yet.
      "$parlo" plugin validate "$package" | sed '/^note: i18n\//d' || failed="$failed; Parlo refuses ${package##*/}"
    done
    # The stories are only in the unpacked package.
    for toml in plugins/*/parlo-plugin.toml; do
      id=$(sed -n 's/^id = "\(.*\)".*/\1/p' "$toml" | sed -n 1p)
      # Not packaged, which is named above. What is there may be of an older run.
      compgen -G "$out/$id-[0-9]*.parlo-plugin" >/dev/null || continue
      folder=$CARGO_TARGET_DIR/packages/$id
      if ! compgen -G "$folder/tests/*.toml" >/dev/null; then
        echo "$id has no stories"
        continue
      fi
      "$parlo" plugin test "$folder" 2>&1 | tee "$played" && continue
      # A line for each, `<path of the story>: FAILED: <what it is about>`.
      stories=$(sed -nE 's/^(.*[/\])?([^/\]+\.toml): (FAILED|unreadable): .*/\2/p' "$played")
      [ -n "$stories" ] || failed="$failed; the stories of $id, which did not run to their end"
      while IFS= read -r story; do
        [ -z "$story" ] || failed="$failed; story $story of $id"
      done <<< "$stories"
    done
  fi
  # An SDK that came to need another crate has cargo add it to the plugins'
  # locks. That is no failure, and the push stage wants a clean tree.
  locks=$(git diff --name-only -- 'plugins/*/Cargo.lock')
  if [ -n "$locks" ]; then
    echo "completed for this run, for each plugin's branch to follow: ${locks//$'\n'/ }"
    git checkout -q -- 'plugins/*/Cargo.lock'
  fi
  [ -n "$failed" ] || return 0
  echo "plugins: FAIL: ${failed#; }" >&2
  return 1
}

if [ "$TEST" = 1 ] && stage plugins; then
  on_release plugins
  test_plugins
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
