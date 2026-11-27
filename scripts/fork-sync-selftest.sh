#!/usr/bin/env bash
# Self-test of scripts/fork-sync.sh against scratch repositories: nothing here
# touches the real fork. It takes a minute or two and needs git alone: the
# command that completes Cargo.lock is a stub (FORK_SYNC_LOCK_CMD), and so is
# the one that reads the merged manifest in a trial (FORK_SYNC_MANIFEST_CMD),
# so cargo and a network are not needed.
#
# The workflow runs it before every sync, and it is the check to run after
# changing fork-sync.sh. The cases are the ways the sync has broken, or could:
#
#   1. the old layout, features on main, as a fresh clone has it: the
#      features move onto the base, and release grows from the base
#   2. a second run with nothing new changes no SHA and pushes nothing
#   3. upstream moved and the mirror followed: the base and the features are
#      rebased, one commit each
#   4. a second machine with a stale branch must stop before it pushes
#   5. a commit amended on an up-to-date clone must go through
#   6. the stages one by one, as the "Build release" workflow runs them
#   7. pull requests squash-merged into a feature as `fixup! <subject>`, with
#      and without the ` (#N)` GitHub adds, fold into its one commit
#   8. one squash-merged under another title stops the sync, pushing nothing
#   9. the base stage rebases and pushes the base alone, past a broken
#      feature, and a rerun with nothing new pushes nothing
#  10. after the base moved alone, a full run moves the features onto it:
#      no conflict, and the base's commit is not duplicated
#  11. a fixup folded into the base changes its content; the features follow
#      with nothing left of the old base's commit. The subject stage names the
#      base's commit, or a feature's, while the fixup is pending
#  12. whether release is out of date: current right after a sync, a feature
#      with a pending fixup, main moved; asking pushes nothing
#  13. the subject stage on a feature with its own fixup pending, and its
#      errors: a branch origin lacks, a feat/* branch not in FEATURES
#  14. run from a checkout of another branch, as the workflows do while the
#      base is renamed: the base stage, the outdated stage, a full run
#  15. upstream moves but the mirror does not: the sync takes nothing of it,
#      and subject and outdated answer from origin's main; once the mirror
#      follows, the next run rebases everything
#  16. a conflict in Cargo.lock alone that the lock command cannot complete
#      stops the rebase as before, with the conflict markers back
#  17. a conflict in Cargo.lock and in another file stops the rebase as
#      before, without running the lock command
#  18. a conflict in Cargo.lock alone is resolved: the base's lock,
#      completed by the lock command; the feature stays one commit, and the
#      log names the branch and the crates that changed
#  19. the same conflict again: rerere replays it, the lock command is not run
#  20. two features that add crates at the same place in Cargo.lock: the
#      merge stage resolves the lock the same way
#  21. a conflict names the way back in: --stage base after the base
#      stage, --push after a full run
#  22. the trial stage on a pull request that collides with nothing: it
#      passes, from a commit named or from the merge commit checked out,
#      and moves no branch, on origin or in the clone; with no lock
#      command, a conflict in Cargo.lock alone counts as resolved, and
#      that is said; a target the sync does not hold is refused
#  23. a pull request that collides with another feature fails the trial,
#      which names the two features and the file
#  24. one that leaves the merged manifest invalid, a key that another
#      feature adds too, with no conflict: it fails, and says so
#  25. with a conflict already on origin, a pull request that adds none
#      passes with a notice naming it; one that adds a second conflict
#      fails on that one alone; one that removes the conflict passes
#  26. the conflict resolved by hand at the merge stage, once: the rerun
#      pushes release and the resolution, and the trial passes from then on
#  27. with the merged manifest already invalid on origin, a pull request
#      that adds nothing passes with a notice
#  28. a pull request merged into the base while a run is under way: the
#      rebase stage moves the run's checkout, only behind origin, up to it;
#      one whose merge changed fork-sync.sh still stops, saying why
#  29. upstream and a feature each add a module and a dependency at the same
#      place: both entries are kept, and the log says so; two features that
#      do it meet the same way in the merge stage
#  30. the same place, but a function, one line that both sides edited, or an
#      entry of the same name: the rebase stops, with the conflict markers
#  31. a pull request into a plugin's branch, feat/plugin-<name>, that changes
#      a file outside plugins/<name>/, or moves one in, fails the trial, which
#      names it; one inside the folder passes, and so does one of
#      feat/plugin-host anywhere; one already on origin is a notice
#  32. the plugins stage: nothing to do without a plugin in release; with
#      some, it tests and packages each and has Parlo read the package and
#      play its stories, names every one that fails, the stories too, and
#      leaves the tree clean for the push stage; a Parlo without the plugin
#      command is a note. cargo, Python and Parlo are stubs
#
# The features here are this file's own, not the script's: two plain ones, the
# plugin host and a plugin, whatever the fork has today.
#
# The lock command is a stub, through FORK_SYNC_LOCK_CMD, so these cases need
# neither a registry nor a network.
#
# The scratch upstream reaches the script only through the mirror, origin's
# main, as on GitHub, where only "Mirror main" talks to upstream.
#
# Usage: scripts/fork-sync-selftest.sh
set -euo pipefail

script=$(cd "$(dirname "$0")" && pwd)/fork-sync.sh
base=$(sed -n 's/^BASE=//p' "$script")
features="feat/first feat/second feat/plugin-host feat/plugin-demo"
rerere=$(sed -n 's/^RERERE_BRANCH=//p' "$script")
if [ -z "$base" ] || ! grep -q '^FEATURES=(.*)$' "$script"; then
  echo "selftest: no BASE= or FEATURES=(...) line in fork-sync.sh" >&2
  exit 1
fi

root=$(mktemp -d)
cd "$root"
export GIT_AUTHOR_NAME=selftest GIT_AUTHOR_EMAIL=selftest@invalid
export GIT_COMMITTER_NAME=selftest GIT_COMMITTER_EMAIL=selftest@invalid
failed=0
check() { # check <what> <command...>
  local what=$1
  shift
  if "$@" >/dev/null 2>&1; then echo "ok    $what"; else echo "FAIL  $what"; failed=1; fi
}
origin() { git --git-dir="$root/origin.git" "$@"; }
up_main() { git --git-dir="$root/up.git" rev-parse main; }
mirror() { git --git-dir="$root/up.git" push -q "$root/origin.git" main; } # as "Mirror main" does

# The lock command, standing for cargo: Cargo.lock gains an entry for each
# crate named in deps/, and every call is counted. Every run of the script
# here uses it.
cat > "$root/lockstub.sh" <<EOF
echo called >> '$root/lockstub.calls'
for need in deps/*; do
  [ -e "\$need" ] || continue
  name=\$(basename "\$need")
  grep -qx "name = \"\$name\"" Cargo.lock ||
    printf '\n[[package]]\nname = "%s"\nversion = "1.0.0"\n' "\$name" >> Cargo.lock
done
EOF
stub="bash '$root/lockstub.sh'"
export FORK_SYNC_LOCK_CMD=$stub

# "Upstream": a crate with nothing in it, and the lock cargo writes for it.
git init -q -b main seed
(
  cd seed
  printf '[package]\nname = "selftest"\nversion = "0.1.0"\nedition = "2021"\n' > Cargo.toml
  mkdir src && : > src/lib.rs
  printf '# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 4\n\n[[package]]\nname = "selftest"\nversion = "0.1.0"\n' > Cargo.lock
  git add -A && git commit -q -m base
)
git clone -q --bare seed up.git
git clone -q --bare seed origin.git

# The fork in its old layout: the script on the base, and one commit on each
# feature, straight on main.
git clone -q origin.git setup
# The one file each feature starts with, where its branch may have it.
own_file() { # own_file <branch>
  case "$1" in
    feat/plugin-demo) echo plugins/demo/demo.txt ;;
    *) echo "$(basename "$1").txt" ;;
  esac
}
(
  cd setup
  git checkout -q -b "$base" main
  mkdir scripts && sed "s|^FEATURES=(.*)\$|FEATURES=($features)|" "$script" > scripts/fork-sync.sh
  git add -A && git commit -q -m "$base"
  for branch in $features; do
    git checkout -q -b "$branch" main
    mkdir -p "$(dirname "$(own_file "$branch")")"
    echo "$branch" > "$(own_file "$branch")"
    git add -A && git commit -q -m "$branch"
  done
  git checkout -q -b release main
  # shellcheck disable=SC2086
  git push -q origin release "$base" $features
)
feature=$(for branch in $features; do echo "$branch"; break; done)
file=$(own_file "$feature")

clone() { # as actions/checkout leaves it: on the base, with no local main
  git clone -q origin.git "$1"
  git -C "$1" checkout -q "$base"
  git -C "$1" branch -q -D main
}
sync() { (cd "$1" && bash scripts/fork-sync.sh --push --no-test) > "$root/$1.log" 2>&1; }
one_over() { test "$(origin rev-list --count "$2..$1")" = 1; } # one_over <branch> <below>
# The layout: the base one commit over origin's main, each feature one over the base.
layered() {
  one_over "$base" "$(origin rev-parse main)" || return 1
  for branch in $features; do one_over "$branch" "$base" || return 1; done
}
all_in_release() {
  for branch in $base $features; do origin merge-base --is-ancestor "$branch" release || return 1; done
}
from_base() { origin rev-list --first-parent release | grep -qx "$(origin rev-parse "$base")"; }
# Nothing of an older base: each feature differs from the base by its own file alone.
own_files_only() {
  for branch in $features; do
    [ "$(origin diff --name-only "$base" "$branch")" = "$(own_file "$branch")" ] || return 1
  done
}
# The base's commit appears once below each feature, never twice.
no_duplicate() {
  for branch in $features; do
    [ "$(origin log --format=%s "$(origin rev-parse main)..$branch" | grep -cx "$base")" = 1 ] || return 1
  done
}
heads() { origin for-each-ref --format='%(refname) %(objectname)' refs/heads; }
amend() { # amend <clone>: change the feature's commit, as a fixup would
  git -C "$1" checkout -q "$feature"
  echo "$1" >> "$1/$file"
  git -C "$1" commit -q -a --amend -m "$feature"
  git -C "$1" checkout -q "$base"
}

clone one
check "1. the old layout syncs and pushes" sync one
check "1. the features moved onto the base, one commit each" layered
check "1. release grows from the base" from_base
check "1. release holds the base and every feature" all_in_release

before=$(heads)
clone again
check "2. a second run with nothing new syncs" sync again
check "2. and changes no SHA on origin" test "$before" = "$(heads)"
check "2. and says it had nothing to push" grep -q "nothing to push" again.log

clone two # a second machine, level with origin for now
git -C two checkout -q "$feature" && git -C two checkout -q "$base"

(cd seed && echo moved > moved.txt && git add -A && git commit -q -m "upstream moves" && git push -q ../up.git main)
mirror
clone three
check "3. upstream moved and the mirror followed: a fresh clone syncs and pushes" sync three
check "3. the base and the features are rebased, one commit each" layered
check "3. release holds the base and every feature" all_in_release

before=$(origin rev-parse "$feature")
amend two
check "4. a stale clone is refused" sh -c "! (cd two && bash scripts/fork-sync.sh --push --no-test) > '$root/two.log' 2>&1"
check "4. and is told why" grep -q "is stale" two.log
check "4. origin keeps its branch" test "$before" = "$(origin rev-parse "$feature")"

amend three
check "5. an amended commit on a current clone is pushed" sync three
check "5. origin has the amended commit" test "$before" != "$(origin rev-parse "$feature")"

(cd seed && echo again > again.txt && git add -A && git commit -q -m "upstream moves again" && git push -q ../up.git main)
mirror
clone four
staged() { (cd four && for name in "$@"; do bash scripts/fork-sync.sh --stage "$name"; done) >> "$root/four.log" 2>&1; }
check "6. the push stage refuses to run before the merge stage" sh -c "! (cd four && bash scripts/fork-sync.sh --stage push) > '$root/four.log' 2>&1"
check "6. rebase, merge and push run as separate stages" staged rebase merge push
check "6. the base and the features sit on the newest main" layered
check "6. release holds the base and every feature" all_in_release

# Two pull requests squash-merged into the feature under fixup titles: one as
# GitHub writes it, with the pull request's number, one without.
git clone -q origin.git pr
(
  cd pr
  git checkout -q "$feature"
  echo "from a pull request" >> "$file"
  git commit -q -a -m "fixup! $feature (#12)"
  echo "from another pull request" >> "$file"
  git commit -q -a -m "fixup! $feature"
  git push -q origin "$feature"
)
clone five
check "7. a feature with squash-merged fixups syncs and pushes" sync five
check "7. the fixups folded: the feature is one commit over the base again" one_over "$feature" "$base"
check "7. that one commit keeps the feature's subject" test "$(origin log -1 --format=%s "$feature")" = "$feature"
check "7. and holds the pull requests' change" sh -c "git --git-dir='$root/origin.git' show '$feature:$file' | grep -q 'from a pull request'"

# A pull request squash-merged under its own title, not a fixup.
(
  cd pr
  git fetch -q origin
  git checkout -q -B "$feature" "origin/$feature"
  echo "a plain title" >> "$file"
  git commit -q -a -m "Add something"
  git push -q origin "$feature"
)
before=$(origin rev-parse release)
clone six
check "8. a feature of two commits stops the sync" sh -c "! (cd six && bash scripts/fork-sync.sh --push --no-test) > '$root/six.log' 2>&1"
check "8. and says which title to use" grep -q "squash-merge its pull requests as 'fixup! $feature'" six.log
check "8. release is not pushed" test "$before" = "$(origin rev-parse release)"

# The base alone, as the "Rebase base" workflow runs it, while the feature
# is still the two commits case 8 left: the features do not hold it up.
(cd seed && echo third > third.txt && git add -A && git commit -q -m "upstream moves a third time" && git push -q ../up.git main)
mirror
before=$(origin rev-parse release)
feature_before=$(origin rev-parse "$feature")
base_before=$(origin rev-parse "$base")
clone seven
base_stage() { (cd seven && bash scripts/fork-sync.sh --stage base) >> "$root/seven.log" 2>&1; }
check "9. the base stage rebases and pushes the base alone" base_stage
base_moved() { test "$base_before" != "$(origin rev-parse "$base")" && one_over "$base" "$(origin rev-parse main)"; }
check "9. the base has a new SHA, one commit over the newest main" base_moved
check "9. the feature is left as it was" test "$feature_before" = "$(origin rev-parse "$feature")"
check "9. release is left as it was" test "$before" = "$(origin rev-parse release)"
base_before=$(origin rev-parse "$base")
check "9. run again, it has nothing to push" base_stage
check "9. and says so" grep -q "nothing to push" seven.log
check "9. origin keeps the base" test "$base_before" = "$(origin rev-parse "$base")"

# The features still sit on the base's old commit, which the new base does
# not hold. Without case 8's extra commit, a full run moves them over.
origin update-ref "refs/heads/$feature" "$(origin rev-parse "$feature~1")"
clone eight
check "10. after the base moved alone, a full run syncs and pushes" sync eight
check "10. the features sit on the new base, one commit each" layered
check "10. the base's commit is not duplicated below a feature" no_duplicate
check "10. release holds the base and every feature" all_in_release

# A pull request squash-merged into the base: its content changes, so the
# base's old commit below the features no longer matches it.
(
  cd pr
  git fetch -q origin
  git checkout -q -B "$base" "origin/$base"
  echo note > NOTE.md
  git add NOTE.md
  git commit -q -m "fixup! $base (#14)"
  git push -q origin "$base"
)
# The mirror is level since case 9; the subject stage counts from it.
clone nine
subject_is() { # subject_is <expected> [<branch>]
  [ "$(cd "$root/nine" && bash scripts/fork-sync.sh --stage subject ${2:+"$2"} 2>/dev/null)" = "$1" ]
}
check "11. with a fixup pending, the subject stage names the base's commit" subject_is "$base"
check "11. and, given a feature, the feature's own commit" subject_is "$feature" "$feature"
check "11. a fixup folded into the base syncs and pushes" sync nine
base_has_fixup() { one_over "$base" "$(origin rev-parse main)" && origin cat-file -e "$base:NOTE.md"; }
check "11. the base is one commit over main again, with the fixup's change" base_has_fixup
check "11. the features follow it, one commit each" layered
check "11. nothing is left of the base's old commit" own_files_only
check "11. nor is the base's commit duplicated" no_duplicate

# Whether release is out of date, the question "Rebase base" asks.
outdated() { # outdated <clone> <expected exit status>
  local rc=0
  (cd "$1" && bash scripts/fork-sync.sh --stage outdated) > "$root/$1.out" 2>&1 || rc=$?
  [ "$rc" = "$2" ]
}
before=$(origin rev-parse release)
check "12. right after a sync, release is not out of date" outdated nine 0
check "12. and says so" grep -q "nothing to rebuild" nine.out
(
  cd pr
  git fetch -q origin
  git checkout -q -B "$feature" "origin/$feature"
  echo "pending" >> "$file"
  git commit -q -a -m "fixup! $feature (#13)"
  git push -q origin "$feature"
)
feature_before=$(origin rev-parse "$feature")
check "12. a feature with a pending fixup makes release out of date" outdated nine 3
check "12. and is named, alone" grep -qx "release lacks: $feature" nine.out
(cd seed && echo fourth > fourth.txt && git add -A && git commit -q -m "upstream moves a fourth time" && git push -q ../up.git main)
mirror
check "12. main moving makes release out of date" outdated nine 3
check "12. and is named" grep -qx "release lacks: main $feature" nine.out
check "12. asking pushed nothing" test "$before $feature_before" = "$(origin rev-parse release) $(origin rev-parse "$feature")"

# The subject a pull request into a feature is titled after, as the "Fork
# checks" workflow asks it. The feature has case 12's fixup pending.
git -C pr checkout -q -b feat/unsynced "origin/$base" && git -C pr push -q origin feat/unsynced
clone twelve
subject_in_twelve() { (cd "$root/twelve" && bash scripts/fork-sync.sh --stage subject "$@") 2> "$root/twelve.err"; }
subject_fails() { ! subject_in_twelve "$1" > /dev/null && grep -q "$2" "$root/twelve.err"; } # subject_fails <branch> <message>
check "13. a feature with its own fixup pending: the subject is its own commit's" test "$(subject_in_twelve "$feature")" = "$feature"
check "13. a branch origin lacks is an error" subject_fails feat/missing "origin has no branch feat/missing"
check "13. a feat/* branch not in FEATURES is an error" subject_fails feat/unsynced "feat/unsynced is not a synced branch"

# Run from a checkout of a branch that is not the base, as the workflows run
# it while the base is renamed: they still check out the old name. No local
# base, and the base has work to do: main moved in case 12.
origin update-ref refs/heads/old-base "$(origin rev-parse "$base")"
clone_other() { # clone_other <clone>: on old-base, with no local base and no main
  git clone -q origin.git "$1"
  git -C "$1" checkout -q old-base
  git -C "$1" branch -q -D main
}
old_before=$(origin rev-parse old-base)
base_before=$(origin rev-parse "$base")
clone_other thirteen
check "14. from another branch, the base stage rebases and pushes the base" sh -c "cd '$root/thirteen' && bash scripts/fork-sync.sh --stage base > '$root/thirteen.log' 2>&1"
check "14. the base has a new SHA, one commit over the newest main" base_moved
check "14. from another branch, the outdated stage finds release out of date" outdated thirteen 3
check "14. and names main, the base and the feature" grep -qx "release lacks: main $base $feature" thirteen.out
clone_other fourteen
check "14. from another branch, a full run syncs and pushes" sync fourteen
check "14. the base and the features sit on the newest main, one commit each" layered
check "14. release holds the base and every feature" all_in_release
check "14. release is current again" outdated fourteen 0
check "14. the branch checked out is left as it was" test "$old_before" = "$(origin rev-parse old-base)"

# Upstream moves while the mirror stays behind, as when "Rebase base" or
# "Build release" runs without "Mirror main": the sync takes main from origin
# alone, so upstream's new commit reaches no branch.
(cd seed && echo fifth > fifth.txt && git add -A && git commit -q -m "upstream moves a fifth time" && git push -q ../up.git main)
before=$(heads)
clone fifteen
check "15. upstream moved, the mirror did not: a full run syncs" sync fifteen
check "15. and changes no SHA on origin" test "$before" = "$(heads)"
check "15. upstream's new commit reaches no branch" sh -c "! git --git-dir='$root/origin.git' cat-file -e '$(up_main)^{commit}' 2>/dev/null"
check "15. the base is still one commit over origin's main" one_over "$base" "$(origin rev-parse main)"
check "15. the subject stage names the base's commit" test "$(cd fifteen && bash scripts/fork-sync.sh --stage subject 2>/dev/null)" = "$base"
check "15. release is not out of date" outdated fifteen 0
mirror
clone fifteen_after
check "15. once the mirror follows, the next run syncs and pushes" sync fifteen_after
check "15. the base and the features sit on the mirrored main, one commit each" layered
check "15. release holds upstream's commit, the base and every feature" sh -c "git --git-dir='$root/origin.git' merge-base --is-ancestor '$(up_main)' release"
check "15. and is current" outdated fifteen_after 0
plain=$(heads) # each feature its own file alone: where the trial's cases start from

locked() { # locked <clone> <lock command> <script options...>: one run, its calls counted afresh
  local dir=$1 command=$2
  shift 2
  rm -f "$root/lockstub.calls"
  (cd "$dir" && FORK_SYNC_LOCK_CMD="$command" bash scripts/fork-sync.sh "$@") > "$root/$dir.log" 2>&1
}
fails() { ! "$@"; }
stub_unused() { [ ! -e "$root/lockstub.calls" ]; }
set_heads() { # set_heads <heads>: origin's branches as listed; the rerere cache keeps what it learned
  local ref sha
  while read -r ref sha; do
    [ "$ref" = "refs/heads/$rerere" ] || origin update-ref "$ref" "$sha"
  done <<< "$1"
}

# A pull request into the feature adds a crate (an entry at the end of the
# lock, its name in deps/), while upstream adds another at the same place.
(
  cd pr
  git fetch -q origin
  git checkout -q -B "$feature" "origin/$feature"
  mkdir -p deps && echo "$feature" > deps/featdep
  printf '\n[[package]]\nname = "featdep"\nversion = "1.0.0"\n' >> Cargo.lock
  git add -A && git commit -q -m "fixup! $feature (#15)"
  git push -q origin "$feature"
)
(cd seed && printf '\n[[package]]\nname = "updep"\nversion = "2.0.0"\n' >> Cargo.lock && git add -A && git commit -q -m "upstream adds a crate" && git push -q ../up.git main)
mirror
pending=$(heads)

clone sixteen
check "16. a Cargo.lock conflict the lock command cannot complete stops the rebase" fails locked sixteen "echo called >> '$root/lockstub.calls'; exit 1" --stage rebase
check "16. after trying the lock command" test -e "$root/lockstub.calls"
check "16. which says to rerun with --push" grep -q "rerun this script with --push;" sixteen.log
check "16. and leaves Cargo.lock in conflict, markers and all" sh -c "cd '$root/sixteen' && git diff --name-only --diff-filter=U | grep -qx Cargo.lock && grep -q '^<<<<<<<' Cargo.lock"

# Upstream adds deps/featdep too, its own way: a second file in conflict.
(
  cd pr
  git fetch -q origin
  git checkout -q -B clash origin/main
  mkdir -p deps && echo upstream > deps/featdep
  git add -A && git commit -q -m "upstream adds deps/featdep"
  git push -q origin clash:main
)
clone seventeen
check "17. a conflict in Cargo.lock and another file stops the rebase" fails locked seventeen "$stub" --stage rebase
check "17. without running the lock command" stub_unused
check "17. and says to rerun with --push" grep -q "rerun this script with --push;" seventeen.log
set_heads "$pending"

clone eighteen
check "18. a conflict in Cargo.lock alone is resolved, and the sync pushes" locked eighteen "$stub" --push --no-test
check "18. through the lock command" test -e "$root/lockstub.calls"
check "18. the log names the branch and the crates that changed" grep -q "Cargo.lock: $feature's conflict resolved automatically.*updep - -> 2.0.0" eighteen.log
check "18. the base and the features sit on the newest main, one commit each" layered
check "18. the feature's lock holds both crates" sh -c "git --git-dir='$root/origin.git' show '$feature:Cargo.lock' > '$root/lock18' && grep -q 'name = \"updep\"' '$root/lock18' && grep -q 'name = \"featdep\"' '$root/lock18'"
check "18. release holds the base and every feature" all_in_release
synced=$(heads)

# The same conflict once more, now in the rerere cache.
set_heads "$pending"
clone nineteen
check "19. the same conflict again rebases" locked nineteen "$stub" --stage rebase
check "19. rerere resolved it, not the lock command" stub_unused
check "19. and says so" grep -q "rerere resolved the conflict; continuing" nineteen.log
set_heads "$synced"

# A second feature adds its own crate at the end of the lock: each feature
# rebases cleanly onto the base, and the two meet in the merge stage.
feature2=$(for branch in $features; do echo "$branch"; done | sed -n 2p)
(
  cd pr
  git fetch -q origin
  git checkout -q -B "$feature2" "origin/$feature2"
  mkdir -p deps && echo "$feature2" > deps/feat2dep
  printf '\n[[package]]\nname = "feat2dep"\nversion = "1.0.0"\n' >> Cargo.lock
  git add -A && git commit -q -m "fixup! $feature2 (#16)"
  git push -q origin "$feature2"
)
clone twenty
check "20. a Cargo.lock conflict between two features is resolved in the merge stage" locked twenty "$stub" --push --no-test
check "20. the log names the second feature" grep -q "Cargo.lock: $feature2's conflict resolved automatically" twenty.log
check "20. release's lock holds both features' crates" sh -c "git --git-dir='$root/origin.git' show release:Cargo.lock > '$root/lock20' && grep -q 'name = \"featdep\"' '$root/lock20' && grep -q 'name = \"feat2dep\"' '$root/lock20'"
check "20. release holds the base and every feature" all_in_release
check "20. each feature is one commit over the base" layered
synced=$(heads)

# A conflict while rebasing the base: upstream adds a file of the same name.
(cd seed && mkdir -p scripts && echo upstream > scripts/fork-sync.sh && git add -A && git commit -q -m "upstream adds a clashing file" && git push -q ../up.git main)
mirror
clone ten
check "21. a conflict stops the base stage" sh -c "! (cd ten && bash scripts/fork-sync.sh --stage base) > '$root/ten.log' 2>&1"
check "21. which says to rerun the base stage" grep -q "rerun this script with --stage base;" ten.log
clone eleven
check "21. the same conflict stops a full run" sh -c "! (cd eleven && bash scripts/fork-sync.sh --push --no-test) > '$root/eleven.log' 2>&1"
check "21. which still says to rerun with --push" grep -q "rerun this script with --push;" eleven.log

# The trial stage, as "Fork checks" runs it on a pull request: whether
# release would still assemble with the pull request merged. The command
# that reads the merged manifest stands for cargo: a key written twice in
# Cargo.toml is its one error.
cat > "$root/manifeststub.sh" <<'EOF'
dup=$(sed -n 's/^\([A-Za-z0-9_-]*\) *=.*/\1/p' Cargo.toml | sort | uniq -d | head -n 1)
[ -n "$dup" ] || exit 0
echo "error: duplicate key"
echo "  --> Cargo.toml: $dup"
exit 1
EOF
export FORK_SYNC_MANIFEST_CMD="bash '$root/manifeststub.sh'"
propose() { # propose <dev branch> <target> <commands>: a pull request's branch on origin, one commit over its target
  (
    cd "$root/pr"
    git fetch -q origin
    git checkout -q -B "$1" "origin/$2"
    eval "$3"
    git add -A && git commit -q -m "a title of its own"
    git push -q -f origin "$1"
  )
}
land() { # land <target> <number> <commands>: a pull request squash-merged into its target
  (
    cd "$root/pr"
    git fetch -q origin
    git checkout -q -B "$1" "origin/$1"
    eval "$3"
    git add -A && git commit -q -m "fixup! $1 (#$2)"
    git push -q origin "$1"
  )
}
try() { # try <clone> <expected exit status> <target> [<commit>]: the trial stage, its output in <clone>.trial
  local dir=$1 want=$2 rc=0
  shift 2
  (cd "$root/$dir" && bash scripts/fork-sync.sh --stage trial "$@") > "$root/$dir.trial" 2>&1 || rc=$?
  [ "$rc" = "$want" ]
}
state() { # state <clone>: its branches, what it has checked out, and what differs in its work tree
  git -C "$root/$1" for-each-ref --format='%(refname) %(objectname)' refs/heads
  git -C "$root/$1" rev-parse HEAD
  git -C "$root/$1" status --porcelain
}

# Origin as case 20 left it: the first two features meet in Cargo.lock at
# every merge, a conflict the rerere cache has held since. A pull request
# that adds one more crate there makes it a conflict rerere has not seen.
set_heads "$synced"
propose dev/clean "$feature" "echo 'a change of its own' >> '$file'"
propose dev/crate "$feature" "printf '\n[[package]]\nname = \"newdep\"\nversion = \"1.0.0\"\n' >> Cargo.lock"
clone twentytwo
before=$(heads)
mine=$(state twentytwo)
check "22. a pull request that collides with nothing passes the trial" try twentytwo 0 "$feature" origin/dev/clean
check "22. which says that release assembles" grep -q "^trial: pass: " twentytwo.trial
check "22. origin's branches are as they were" test "$before" = "$(heads)"
check "22. so are the clone's, its checkout and its work tree" test "$mine" = "$(state twentytwo)"
check "22. the scratch clone is removed" sh -c "! ls -d '$root'/twentytwo/.git/fork-sync-trial.* > /dev/null 2>&1"
check "22. a target the sync does not hold is refused" try twentytwo 1 feat/unsynced
check "22. and named" grep -q "feat/unsynced is not a synced branch" twentytwo.trial
git -C twentytwo checkout -q --detach "origin/$feature"
git -C twentytwo merge -q --no-ff -m "the pull request's merge commit" origin/dev/clean
check "22. from the pull request's merge commit, checked out as \"Fork checks\" has it, it passes too" try twentytwo 0 "$feature"
check "22. with no lock command, a conflict in Cargo.lock alone counts as resolved" sh -c "cd '$root/twentytwo' && env -u FORK_SYNC_LOCK_CMD bash scripts/fork-sync.sh --stage trial '$feature' origin/dev/crate > '$root/nolock.trial' 2>&1"
check "22. and the trial says so" grep -q "^trial: notice: $feature2's conflict in Cargo.lock alone counts as resolved" nolock.trial

# From here each feature is its own file alone again, and the second gains a
# file and a key in the manifest, for the first to collide with.
set_heads "$plain"
land "$feature2" 17 "echo '$feature2' > shared.txt; echo 'dup = \"1\"' >> Cargo.toml"
clone prepared
check "23. a feature with a file and a manifest key of its own syncs and pushes" sync prepared
propose dev/clash "$feature" "echo '$feature' > shared.txt"
propose dev/dup "$feature" "{ head -n 1 Cargo.toml; echo 'dup = \"1\"'; tail -n +2 Cargo.toml; } > Cargo.new && mv Cargo.new Cargo.toml"
clone twentythree
before=$(heads)
check "23. a pull request that collides with another feature fails the trial" try twentythree 1 "$feature" origin/dev/clash
check "23. which names the two features and the file" grep -qx "  $feature2 conflicts with $feature in shared.txt" twentythree.trial
check "23. and ends on its verdict" grep -qx "trial: FAIL: with this change in $feature, release no longer assembles: $feature2 conflicts with $feature in shared.txt" twentythree.trial
check "23. origin's branches are as they were" test "$before" = "$(heads)"

check "24. a pull request that leaves the merged manifest invalid fails the trial" try twentythree 1 "$feature" origin/dev/dup
check "24. which says what is invalid" grep -qx "  the merged Cargo.toml is invalid: error: duplicate key --> Cargo.toml: dup" twentythree.trial
check "24. with no conflict to name" sh -c "! grep -q 'conflicts with' '$root/twentythree.trial'"

# The colliding pull request is merged all the same: origin's branches no
# longer assemble, whatever the next pull request holds.
land "$feature" 18 "echo '$feature' > shared.txt; echo '$feature' > other.txt"
propose dev/note "$base" "echo note > NOTE2.md"
propose dev/more "$feature2" "echo '$feature2' > other.txt"
propose dev/mend "$feature" "git rm -q shared.txt"
clone twentyfive
check "25. with a conflict already on origin, a pull request that adds none passes the trial" try twentyfive 0 "$base" origin/dev/note
check "25. with a notice" grep -q "^trial: pass with a notice: " twentyfive.trial
check "25. that names the conflict already there" grep -qx "  $feature2 conflicts with $feature in shared.txt" twentyfive.trial
check "25. one that adds a second conflict fails" try twentyfive 1 "$feature2" origin/dev/more
check "25. on the conflict it adds, not on the one already there" grep -qx "trial: FAIL: with this change in $feature2, release no longer assembles: $feature2 conflicts with $feature in other.txt" twentyfive.trial
check "25. one that removes the conflict passes" try twentyfive 0 "$feature" origin/dev/mend
check "25. with nothing to notice" grep -q "^trial: pass: " twentyfive.trial

# The conflict resolved by hand, once, at the merge stage: the rerere cache
# holds the resolution from then on, for the sync and for the trial.
clone byhand
check "26. the conflict on origin stops a full run at its merge stage" sh -c "! (cd byhand && bash scripts/fork-sync.sh --no-test) > '$root/byhand.log' 2>&1"
check "26. which says to resolve, commit and rerun" grep -q "conflict merging $feature2 into release; resolve, commit, rerun with --push." byhand.log
(cd byhand && echo both > shared.txt && git add shared.txt && git commit -q --no-edit)
check "26. resolved by hand, the rerun pushes release and the resolution" sync byhand
check "26. release holds the base and every feature" all_in_release
clone twentysix
check "26. a conflict the rerere cache resolves passes the trial" try twentysix 0 "$base" origin/dev/note
check "26. with nothing to notice" grep -q "^trial: pass: " twentysix.trial
check "26. rerere having resolved it there too" grep -q "rerere resolved the merge of $feature2" twentysix.trial

# The key the second feature has, merged into the first as well: no
# conflict, and a manifest that cargo refuses once the two are in release.
land "$feature" 19 "{ head -n 1 Cargo.toml; echo 'dup = \"1\"'; tail -n +2 Cargo.toml; } > Cargo.new && mv Cargo.new Cargo.toml"
clone twentyseven
check "27. with the merged manifest already invalid on origin, a pull request that adds nothing passes the trial" try twentyseven 0 "$base" origin/dev/note
check "27. with a notice" grep -q "^trial: pass with a notice: " twentyseven.trial
check "27. that says what is invalid" grep -qx "  the merged Cargo.toml is invalid: error: duplicate key --> Cargo.toml: dup" twentyseven.trial

# A pull request merged into the base while a run is under way: the run's
# checkout is behind origin with nothing of its own. The rebase stage moves it
# up and goes on, unless the merge changed the script that is running.
clone twentyeight
land "$base" 20 "echo late > late.txt"
check "28. a checkout only behind origin passes the rebase stage" sh -c "cd twentyeight && bash scripts/fork-sync.sh --stage rebase > '$root/twentyeight.log' 2>&1"
check "28. and says it moved the branch up" grep -q "local $base was behind origin/$base: moved up to" twentyeight.log
check "28. the rebased base holds what was merged" sh -c "git -C twentyeight show $base:late.txt | grep -qx late"
check "28. still one commit over main" test "$(git -C twentyeight rev-list --count "main..$base")" = 1
clone late
land "$base" 21 "echo '# changed' >> scripts/fork-sync.sh"
check "28. one whose merge changed the script stops" sh -c "! (cd late && bash scripts/fork-sync.sh --stage rebase) > '$root/late.log' 2>&1"
check "28. and says why" grep -q "moved during this run and changes scripts/fork-sync.sh" late.log
check "28. leaving the local base where it was" test "$(git -C late rev-parse "$base")" != "$(origin rev-parse "$base")"

# Upstream's main one commit over where the trial's cases start, as mirrored.
ahead() { # ahead <commands>
  set_heads "$plain"
  (
    cd "$root/seed"
    git checkout -q -B lists "$(origin rev-parse main)"
    eval "$1"
    git add -A && git commit -q -m "upstream's own"
    git push -q -f "$root/origin.git" lists:main
  )
}
holds() { # holds <branch> <file> <line...>: the file on origin has each line once
  local branch=$1 file=$2 line
  shift 2
  for line in "$@"; do [ "$(origin show "$branch:$file" | grep -cxF "$line")" = 1 ] || return 1; done
}
ahead "echo 'pub mod upstreams;' > src/lib.rs; echo 'upkey = \"1\"' >> Cargo.toml"
land "$feature" 22 "echo 'pub mod first;' > src/lib.rs; echo 'firstkey = \"1\"' >> Cargo.toml"
land "$feature2" 23 "echo 'pub mod second;' > src/lib.rs"
clone twentynine
check "29. entries added at one place by both sides stop nothing" sync twentynine
check "29. the feature's log line names the file" grep -q "src/lib.rs: $feature and the side it is built on both added entries at 1 place(s); both kept" twentynine.log
check "29. release holds every module once" holds release src/lib.rs "pub mod upstreams;" "pub mod first;" "pub mod second;"
check "29. and every key" holds release Cargo.toml 'upkey = "1"' 'firstkey = "1"'
check "29. each feature is one commit over the base" layered
check "29. release holds the base and every feature" all_in_release
for case in "a function|fn upstreams() {}|fn first() {}" "an entry of one name|pub mod both;|mod both;"; do
  IFS='|' read -r what theirs ours <<< "$case"
  ahead "echo '$theirs' > src/lib.rs"
  land "$feature" 24 "echo '$ours' > src/lib.rs"
  dir="thirty-${what##* }"
  clone "$dir"
  check "30. $what stops the rebase" sh -c "! (cd '$dir' && bash scripts/fork-sync.sh --stage rebase) > '$root/$dir.log' 2>&1"
  check "30. with the conflict markers in the file" grep -q '^<<<<<<< ' "$dir/src/lib.rs"
done
ahead "sed -i 's/^version = .*/version = \"0.2.0\"/' Cargo.toml"
land "$feature" 25 "sed -i 's/^version = .*/version = \"0.1.1\"/' Cargo.toml"
clone thirty-line
check "30. a line both sides edited stops the rebase" sh -c "! (cd thirty-line && bash scripts/fork-sync.sh --stage rebase) > '$root/thirty-line.log' 2>&1"
check "30. with the conflict markers in the file" grep -q '^<<<<<<< ' thirty-line/Cargo.toml

# A plugin's branch holds its own folder alone.
set_heads "$plain"
propose dev/inside feat/plugin-demo "echo more > plugins/demo/more.txt"
propose dev/outside feat/plugin-demo "echo more > plugins/demo/more.txt; mkdir plugins/demos; echo more > plugins/demos/more.txt; echo more > README.md"
propose dev/moved feat/plugin-demo "git mv src/lib.rs plugins/demo/lib.rs"
propose dev/host feat/plugin-host "mkdir src/plugins; echo more > src/plugins/more.rs"
clone thirtyone
check "31. a pull request inside a plugin's folder passes the trial" try thirtyone 0 feat/plugin-demo origin/dev/inside
check "31. with nothing to notice" grep -q "^trial: pass: " thirtyone.trial
check "31. one of the plugin host passes, wherever its files are" try thirtyone 0 feat/plugin-host origin/dev/host
check "31. with nothing to notice" grep -q "^trial: pass: " thirtyone.trial
check "31. one with files outside the plugin's folder fails" try thirtyone 1 feat/plugin-demo origin/dev/outside
check "31. and ends on its verdict, which names them alone" grep -qx "trial: FAIL: with this change in feat/plugin-demo, a plugin's branch leaves its folder: feat/plugin-demo changes README.md, outside plugins/demo/; feat/plugin-demo changes plugins/demos/more.txt, outside plugins/demo/" thirtyone.trial
check "31. one that moves a file into the plugin's folder fails" try thirtyone 1 feat/plugin-demo origin/dev/moved
check "31. and names where the file was" grep -qx "  feat/plugin-demo changes src/lib.rs, outside plugins/demo/" thirtyone.trial
land feat/plugin-demo 26 "echo more > README.md"
check "31. with such a file already on origin, a pull request that adds none passes" try thirtyone 0 feat/plugin-demo origin/dev/inside
check "31. with a notice that names it" sh -c "grep -q '^trial: pass with a notice: ' thirtyone.trial && grep -qx '  feat/plugin-demo changes README.md, outside plugins/demo/' thirtyone.trial"

# Stubs for what the plugins stage runs: cargo adds a line to the plugin's lock
# and fails for one with a file `broken`, package.py packages the manifests,
# with their stories in the unpacked one, and Parlo refuses one that says
# `refused` and fails each story that says `fails`, as the real one words it.
mkdir -p stubs
cat > stubs/cargo <<'EOF'
#!/usr/bin/env bash
echo "added" >> Cargo.lock
[ ! -e broken ]
EOF
cat > stubs/python3 <<'EOF'
#!/usr/bin/env bash
[ "$1" != -c ] || exit 0
[ "$1 $2 $3" = "plugins/sdk/scripts/package.py --all --out" ] || exit 1
for toml in plugins/*/parlo-plugin.toml; do
  name=${toml%/*}
  id=parlo.${name#*/}
  cp "$toml" "$4/$id-1.0.0.parlo-plugin"
  rm -rf "$CARGO_TARGET_DIR/packages/$id"
  mkdir -p "$CARGO_TARGET_DIR/packages/$id"
  [ ! -d "$name/tests" ] || cp -r "$name/tests" "$CARGO_TARGET_DIR/packages/$id/"
done
EOF
cat > stubs/zapfast <<'EOF'
#!/usr/bin/env bash
case "$1 $2" in
  "plugin --help") echo "Usage: parlo plugin <COMMAND>" ;;
  "plugin validate") ! grep -q refused "$3" ;;
  "plugin test")
    rc=0
    for story in "$3"/tests/*.toml; do
      if grep -q crashes "$story"; then exit 101; fi
      if grep -q fails "$story"; then
        printf '%s: FAILED: a story\n    why\n' "$story"
        rc=1
      else
        echo "$story: ok: a story"
      fi
    done
    exit "$rc"
    ;;
  *) exit 2 ;;
esac
EOF
chmod +x stubs/*
add_plugin() { # add_plugin <name> <manifest>: on the clone's release, as a merge leaves it
  mkdir -p "thirtytwo/plugins/$1"
  printf 'id = "parlo.%s"\nname = "%s"\n' "$1" "$2" > "thirtytwo/plugins/$1/parlo-plugin.toml"
  echo "a lock" > "thirtytwo/plugins/$1/Cargo.lock"
  git -C thirtytwo add -A && git -C thirtytwo commit -q -m "$1"
}
add_story() { # add_story <plugin> <story> <what it does>
  mkdir -p "thirtytwo/plugins/$1/tests"
  echo "$3" > "thirtytwo/plugins/$1/tests/$2.toml"
  git -C thirtytwo add -A && git -C thirtytwo commit -q -m "$2"
}
plugins_stage() { # plugins_stage <expected exit status>
  local rc=0
  (cd "$root/thirtytwo" && env -u CARGO_TARGET_DIR PATH="$root/stubs:$PATH" bash scripts/fork-sync.sh --stage plugins) > "$root/thirtytwo.log" 2>&1 || rc=$?
  [ "$rc" = "$1" ]
}
clone thirtytwo
check "32. the plugins stage refuses to run before the merge stage" plugins_stage 1
git -C thirtytwo checkout -q -B release
echo target >> thirtytwo/.git/info/exclude
check "32. without a plugin it passes" plugins_stage 0
check "32. and says there is nothing to do" grep -qx "no plugin in release: nothing to do" thirtytwo.log
add_plugin good fine
check "32. a plugin without a host in release passes" plugins_stage 0
check "32. and says that no package was read" grep -qx "no plugin host in release: no package was read" thirtytwo.log
check "32. the tree is clean, for the push stage" test -z "$(git -C thirtytwo status --porcelain)"
mkdir -p thirtytwo/src/plugins && echo host > thirtytwo/src/plugins/host.rs
git -C thirtytwo add -A && git -C thirtytwo commit -q -m host
check "32. with a host, and no Parlo built, it fails" plugins_stage 1
check "32. and says to run the test stage" grep -q "run the test stage first" thirtytwo.log
mkdir -p thirtytwo/target/debug
cat > thirtytwo/target/debug/zapfast <<'EOF'
#!/usr/bin/env bash
echo "A WhatsApp client"
[ "$2" = --help ]
EOF
chmod +x thirtytwo/target/debug/zapfast
check "32. a Parlo without the plugin command passes" plugins_stage 0
check "32. and says that nothing was read or played" grep -qx "this Parlo has no plugin command: no package was read and no story played" thirtytwo.log
cp stubs/zapfast thirtytwo/target/debug/
check "32. a plugin that Parlo can run passes" plugins_stage 0
check "32. and one without stories is said to have none" grep -qx "parlo.good has no stories" thirtytwo.log
add_story good asked passes
check "32. a story that passes passes" plugins_stage 0
check "32. and was played" grep -q "asked.toml: ok: a story" thirtytwo.log
add_story good held fails
add_story good sent fails
check "32. a story that fails fails the stage" plugins_stage 1
check "32. which names the plugin and each story, and them alone" grep -qx "plugins: FAIL: story held.toml of parlo.good; story sent.toml of parlo.good" thirtytwo.log
add_story good held crashes
check "32. so does a Parlo that ends in the middle" plugins_stage 1
check "32. which names the plugin" grep -qx "plugins: FAIL: the stories of parlo.good, which did not run to their end" thirtytwo.log
git -C thirtytwo rm -q -r plugins/good/tests && git -C thirtytwo commit -q -m "no stories"
add_plugin old refused
add_plugin torn fine
echo > thirtytwo/plugins/torn/broken
git -C thirtytwo add -A && git -C thirtytwo commit -q -m broken
check "32. failing tests and a refused package fail the stage" plugins_stage 1
check "32. which names both, and them alone" grep -qx "plugins: FAIL: the tests of plugins/torn; Parlo refuses parlo.old-1.0.0.parlo-plugin" thirtytwo.log
check "32. and leaves the tree clean" test -z "$(git -C thirtytwo status --porcelain)"

if [ "$failed" = 1 ]; then
  echo "selftest: FAILED; clones and logs are in $root" >&2
  exit 1
fi
cd / && rm -rf "$root"
echo "selftest: fork-sync.sh passed"
