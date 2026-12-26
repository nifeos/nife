#!/bin/sh
#
# helpers/kani-riscv64-bump-selftest.sh: prove script/kani-riscv64-bump merges upstream main into
# the fork, moves the pin, says `unchanged` when there is nothing to move, also covers a fork head
# that is the pin an open pull request already proposes, and on a rewritten fork branch or a
# conflicting upstream main fails without pushing or touching the pin. Local repositories stand in
# for model-checking/kani and calef/kani.
#
#     helpers/kani-riscv64-bump-selftest.sh

set -e
cd "$(dirname "$0")/.."
src="$(pwd)/script/kani-riscv64-bump"
dir="$(mktemp -d "${TMPDIR:-/tmp}/kani-riscv64-bump-selftest.XXXXXX")"
trap 'rm -rf "$dir"' EXIT
fail() { echo "kani-riscv64-bump-selftest: $1" >&2; exit 1; }

# Hermetic identity: the script reads user.name and user.email for its merge commit.
export GIT_CONFIG_NOSYSTEM=1
export GIT_CONFIG_GLOBAL="$dir/gitconfig"
git config --file "$GIT_CONFIG_GLOBAL" user.name t
git config --file "$GIT_CONFIG_GLOBAL" user.email t@t.invalid

# upstream: main has base -> release (tag kani-1.0.0). The fork branches from base and adds a file,
# so the first merge is clean. `a` is the pinned commit; it is behind the release.
git init -q -b main "$dir/up"
u() { git -C "$dir/up" "$@"; }
printf 'one\n' >"$dir/up/f"
u add f
u commit -q -m base
base="$(u rev-parse HEAD)"

git clone -q "$dir/up" "$dir/fork-work"
f() { git -C "$dir/fork-work" "$@"; }
f checkout -q -b riscv64-target
printf 'patch\n' >"$dir/fork-work/g"
f add g
f commit -q -m patch
a="$(f rev-parse HEAD)"
git init -q --bare "$dir/fork.git"
git -C "$dir/fork-work" push -q "$dir/fork.git" riscv64-target:refs/heads/riscv64-target

printf 'two\n' >>"$dir/up/f"
u commit -qam release
u tag kani-1.0.0

mkdir -p "$dir/t/script"
cp "$src" "$dir/t/script/"
echo 1.0.0 >"$dir/t/.kani-version"
pin() {
    { echo "# the riscv64 pin"; [ -z "${2:-}" ] || echo "$2"; echo "$1"; } >"$dir/t/.kani-riscv64"
}
run() {
    KANI_UPSTREAM_URL="$dir/up" KANI_FORK_URL="$dir/fork.git" KANI_STOCK_URL="$dir/up" \
        KANI_PROPOSED_PIN="${1:-}" \
        sh "$dir/t/script/kani-riscv64-bump" 2>"$dir/err"
}
fork_head() { git --git-dir="$dir/fork.git" rev-parse riscv64-target; }
parents() { git --git-dir="$dir/fork.git" rev-list --parents -n1 "$1" | wc -w; }
exc='# Behind stock since 2026-12-05 (UTC): the branch has not merged 1.0.0.'

# 1. A behind pin: merge upstream main, push it, drop the exception, move the pin onto the merge.
pin "$a" "$exc"
out="$(run)"
case "$out" in
"bumped $a "*) ;;
*) fail "a behind pin should bump from $a, got '$out'" ;;
esac
merged="${out#bumped $a }"
[ "$merged" = "$(fork_head)" ] || fail "the pin did not move to the fork head"
[ "$(parents "$merged")" -eq 3 ] || fail "the fork head is not a merge of two parents"
git --git-dir="$dir/fork.git" merge-base --is-ancestor "$(u rev-parse main)" "$merged" ||
    fail "upstream main is not an ancestor of the new head"
grep -qx "$merged" "$dir/t/.kani-riscv64" || fail "the pin was not moved"
grep -q '^# Behind stock since' "$dir/t/.kani-riscv64" && fail "a stale exception was kept"

# 2. Nothing newer: unchanged.
[ "$(run)" = unchanged ] || fail "a current fork and pin should be unchanged"

# 3. A patch pushed to the fork alone moves the pin without a merge.
f fetch -q "$dir/fork.git" riscv64-target
f reset -q --hard FETCH_HEAD
printf 'fork only\n' >"$dir/fork-work/h"
f add h
f commit -q -m "fork only"
d="$(f rev-parse HEAD)"
f push -q "$dir/fork.git" riscv64-target:refs/heads/riscv64-target
out="$(run)"
[ "$out" = "bumped $merged $d" ] || fail "a fork-only advance should bump $merged to $d, got '$out'"
[ "$(parents "$d")" -eq 2 ] || fail "a fork-only advance made a merge"

# 4. An open pull request whose fork head is its proposed pin: unchanged while upstream has nothing
# newer, then bumps from the pin on main once upstream moves.
pin "$merged"
out="$(run "$d")"
[ "$out" = unchanged ] ||
    fail "an open pull request at the fork head should be unchanged, got '$out'"
[ "$(fork_head)" = "$d" ] ||
    fail "an open pull request at the fork head moved the fork, got $(fork_head)"
grep -qx "$merged" "$dir/t/.kani-riscv64" ||
    fail "an open pull request at the fork head touched the pin"
printf 'new\n' >"$dir/up/new"
u add new
u commit -q -m "upstream newer"
out="$(run "$d")"
case "$out" in
"bumped $merged "*) ;;
*) fail "an open pull request with upstream moved should bump from merged, got '$out'" ;;
esac
new="${out#bumped $merged }"
[ "$new" = "$(fork_head)" ] ||
    fail "an open pull request with upstream moved did not move to the fork head, got '$new'"
[ "$(parents "$new")" -eq 3 ] ||
    fail "an open pull request with upstream moved made no merge"
git --git-dir="$dir/fork.git" merge-base --is-ancestor "$(u rev-parse main)" "$new" ||
    fail "an open pull request with upstream moved did not include the new upstream main"
grep -qx "$new" "$dir/t/.kani-riscv64" ||
    fail "an open pull request with upstream moved did not move the pin"

# 5. A rewritten fork branch: red, nothing pushed, the pin untouched.
f reset -q --hard "$base"
f push -q --force "$dir/fork.git" riscv64-target:refs/heads/riscv64-target
cp "$dir/t/.kani-riscv64" "$dir/before"
run >/dev/null && fail "a rewritten branch should fail"
grep -q "does not contain the pinned commit" "$dir/err" || fail "the failure does not say the branch was rewritten"
[ "$(fork_head)" = "$base" ] || fail "a rewritten branch was pushed to"
cmp -s "$dir/before" "$dir/t/.kani-riscv64" || fail "a rewritten branch touched the pin"

# 6. An upstream main that conflicts with the branch: red, nothing pushed, the pin untouched.
printf 'fork\n' >"$dir/fork-work/f"
f commit -qam "fork changes f"
e="$(f rev-parse HEAD)"
f push -q --force "$dir/fork.git" riscv64-target:refs/heads/riscv64-target
printf 'upstream\n' >"$dir/up/f"
u commit -qam "upstream changes f"
pin "$e"
cp "$dir/t/.kani-riscv64" "$dir/before"
run >/dev/null && fail "a conflicting upstream main should fail"
grep -q "does not merge" "$dir/err" || fail "the failure does not name the merge"
[ "$(fork_head)" = "$e" ] || fail "a conflict moved the fork"
cmp -s "$dir/before" "$dir/t/.kani-riscv64" || fail "a conflict touched the pin"
echo "kani-riscv64-bump-selftest: 6/6 passed"