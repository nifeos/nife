#!/bin/sh
#
# helpers/lane-owner-selftest.sh HOOKS_DIR: prove the lane-owner git hooks in a scratch repository.
#
# HOOKS_DIR holds `lane-owner`, `pre-commit`, `pre-merge-commit` and `pre-push`. Every case runs
# against a repository this script makes, with a `gh` stub first on PATH that answers from files,
# so nothing here touches the network or the caller's repository. The table covers when the hook
# allows and when it refuses (the first line of a pull request body naming another owner), one case
# per place `lane.owner` can sit (the worktree, the clone's shared `.git/config`, the global
# config), the 300-second cache and its expiry; the last cases run the hooks through git itself: a
# commit, a push and a merge commit.
#
# Exit 0 and `lane-owner-selftest: ok` when every case holds, 1 on the first that does not, 2 on
# bad usage.

set -eu

[ $# -eq 1 ] && [ -d "$1" ] || { echo "usage: lane-owner-selftest.sh HOOKS_DIR" >&2; exit 2; }
hooks="$(cd "$1" && pwd)"
for name in lane-owner pre-commit pre-merge-commit pre-push; do
    [ -x "$hooks/$name" ] || { echo "lane-owner-selftest: $hooks/$name is missing or not executable" >&2; exit 2; }
done

work="$(mktemp -d)"
work="$(cd "$work" && pwd -P)"
trap 'rm -rf "$work"' EXIT
export XDG_CACHE_HOME="$work/cache"
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX GIT_COMMON_DIR GIT_OBJECT_DIRECTORY

mkdir "$work/bin"
cat >"$work/bin/gh" <<STUB
#!/bin/sh
printf "%s\\n" "\$*" >> "$work/gh-calls"
[ ! -e "$work/gh-line" ] || cat "$work/gh-line"
exit "\$(cat "$work/gh-status" 2>/dev/null || echo 0)"
STUB
chmod +x "$work/bin/gh"
PATH="$work/bin:$PATH"

fail() { echo "lane-owner-selftest: $*" >&2; exit 1; }

OWN=claude-code@example-host/a1
OTHER=claude-code@example-host/a2

git init -q "$work/repo"
cd "$work/repo"
git checkout -q -b lane/x
git config extensions.worktreeConfig true
git config user.name selftest
git config user.email selftest@example.com
git config commit.gpgsign false
# Only the four hooks under test run: a commit-msg hook beside them would ask every scratch commit
# for a trailer.
mkdir "$work/hooks"
for name in lane-owner pre-commit pre-merge-commit pre-push; do cp -p "$hooks/$name" "$work/hooks/$name"; done
git config core.hooksPath "$work/hooks"
git remote add origin https://github.com/example/repo.git
git init -q --bare "$work/remote.git"
git remote add local "$work/remote.git"
git commit -q --allow-empty -m one

reset() { rm -rf "$XDG_CACHE_HOME"; : >"$work/gh-calls"; rm -f "$work/gh-line" "$work/gh-status"; }
calls() { wc -l <"$work/gh-calls" | tr -d ' '; }
set_line() { printf '%s\n' "$1" >"$work/gh-line"; }
lane_line() { printf '**Lane:** `lane/x` · **Owner:** `%s` since 2026-12-13T18:00Z' "$1"; }

# run NAME WANT_EXIT WANT_CALLS: run the hook as pre-commit; stderr lands in $work/err.
run() {
    set +e
    "$hooks/lane-owner" pre-commit 2>"$work/err"
    got=$?
    set -e
    [ "$got" -eq "$2" ] || fail "$1: exit $got, wanted $2 ($(cat "$work/err"))"
    [ "$(calls)" -eq "$3" ] || fail "$1: $(calls) gh calls, wanted $3"
}

reset
run "unset" 0 0

# A lane.owner in the clone's shared .git/config is read by every worktree of the clone, so it
# names no lane: with no worktree value the hook runs nothing, whatever it says, and the reported
# stray `none` cannot refuse a worktree that has no owner of its own (nifeos/agent_workflow#59).
git config --local lane.owner none
reset; set_line "$(lane_line "$OTHER")"
run "shared config, the stray none" 0 0
git config --local lane.owner "$OTHER"
reset; set_line "$(lane_line "$OWN")"
run "shared config, another owner's string" 0 0
git config --local --unset lane.owner

git config --worktree lane.owner "$OWN"

reset
git remote set-url origin "$work/elsewhere.git"
run "not GitHub" 0 0
git remote set-url origin https://github.com/example/repo.git

reset
run "no pull request" 0 1
grep -q -- '--repo example/repo' "$work/gh-calls" || fail "no pull request: the call lacks --repo example/repo"
grep -q -- '--head lane/x' "$work/gh-calls" || fail "no pull request: the call lacks --head lane/x"

reset; set_line '**Lane:** `lane/x`'
run "no owner part" 0 1

reset; set_line '**Lane:** `lane/x` · **Owner:** `none` since 2026-12-13T18:00Z'
run "none" 0 1

reset; set_line "$(lane_line "$OWN")"
run "own" 0 1

reset; set_line "$(lane_line "$OTHER")"
run "other" 1 1
for want in "$OTHER" "$OWN" "config.worktree" "The owner line"; do
    grep -qF -- "$want" "$work/err" || fail "other: stderr lacks '$want' ($(cat "$work/err"))"
done

# The worktree's value wins over the clone's shared one, and a refusal names both: the config it
# read, and the shared value it ignored with the command that removes it (agent_workflow#59).
git config --local lane.owner "$OTHER"
reset; set_line "$(lane_line "$OWN")"
run "worktree value wins over a shared one" 0 1
reset; set_line "$(lane_line "$OTHER")"
run "worktree value refuses a shared owner's line" 1 1
for want in "config.worktree" "$OWN" ".git/config" "$OTHER" "git config --local --unset lane.owner"; do
    grep -qF -- "$want" "$work/err" \
        || fail "worktree value refuses: stderr lacks '$want' ($(cat "$work/err"))"
done
git config --local --unset lane.owner

reset; echo 1 >"$work/gh-status"
run "offline" 0 1

reset
git checkout -q --detach
run "detached" 0 0
git checkout -q lane/x

# A lane.owner in the global config names no lane either.
printf '[lane]\n\towner = %s\n' "$OTHER" >"$work/global.cfg"
git config --worktree --unset lane.owner
reset; set_line "$(lane_line "$OTHER")"
GIT_CONFIG_GLOBAL="$work/global.cfg"
export GIT_CONFIG_GLOBAL
run "global config only" 0 0
GIT_CONFIG_GLOBAL=/dev/null
export GIT_CONFIG_GLOBAL
git config --worktree lane.owner "$OWN"

reset; set_line "$(lane_line "$OWN")"
run "cached allow" 0 1
set_line "$(lane_line "$OTHER")"
run "cached allow, again" 0 1

cache_file="$(find "$XDG_CACHE_HOME/git-lane-owner" -type f | sed -n 1p)"
[ -n "$cache_file" ] || fail "cache expiry: no cache file was written"
read -r _ field <"$cache_file"
printf '%s %s\n' "$(($(date +%s) - 301))" "$field" >"$cache_file"
run "cache expiry" 1 2

set_line "$(lane_line "$OWN")"
run "cached refusal is not trusted" 0 3

# End to end, through git itself: the hooks refuse under another owner and allow with none set.
git branch side
git checkout -q side
git commit -q --allow-empty -m side
git checkout -q lane/x

reset; set_line "$(lane_line "$OTHER")"
if git commit -q --allow-empty -m x 2>"$work/err"; then fail "commit: git committed under another owner"; fi
reset; set_line "$(lane_line "$OTHER")"
if git push -q local HEAD:lane/x 2>"$work/err"; then fail "push: git pushed under another owner"; fi
reset; set_line "$(lane_line "$OTHER")"
if git merge --no-ff side -m m >/dev/null 2>"$work/err"; then fail "merge: git merged under another owner"; fi
git merge --abort 2>/dev/null || true

git config --worktree --unset lane.owner
reset; set_line "$(lane_line "$OTHER")"
git commit -q --allow-empty -m x || fail "commit: refused with no lane.owner"
git push -q local HEAD:lane/x 2>/dev/null || fail "push: refused with no lane.owner"
git merge --no-ff side -m m >/dev/null 2>&1 || fail "merge: refused with no lane.owner"

# The reported shape end to end: only the clone's shared .git/config names an owner, and the
# commit, the push and the merge all pass (nifeos/agent_workflow#59).
git branch side2
git checkout -q side2
git commit -q --allow-empty -m side2
git checkout -q lane/x
git config --local lane.owner none
reset; set_line "$(lane_line "$OTHER")"
git commit -q --allow-empty -m y || fail "commit: refused with only a shared lane.owner"
git push -q local HEAD:lane/x 2>/dev/null || fail "push: refused with only a shared lane.owner"
git merge --no-ff side2 -m m2 >/dev/null 2>&1 || fail "merge: refused with only a shared lane.owner"
git config --local --unset lane.owner

echo "lane-owner-selftest: ok"
