#!/bin/sh
#
# helpers/kani-riscv64-bump-selftest.sh: prove script/kani-riscv64-bump fast-forwards the mirror and
# moves the pin, says `unchanged` when there is nothing to move, and on a rewritten upstream branch
# fails without pushing or touching the pin. Local repositories stand in for calef/kani, nifeos/kani
# and model-checking/kani.
#
#     helpers/kani-riscv64-bump-selftest.sh

set -e
cd "$(dirname "$0")/.."
src="$(pwd)/script/kani-riscv64-bump"
dir="$(mktemp -d "${TMPDIR:-/tmp}/kani-riscv64-bump-selftest.XXXXXX")"
trap 'rm -rf "$dir"' EXIT
fail() { echo "kani-riscv64-bump-selftest: $1" >&2; exit 1; }

# upstream: base -> a (riscv64-target, behind the release) ; base -> release (tag kani-1.0.0).
git init -q -b main "$dir/up"
u() { git -C "$dir/up" -c user.name=t -c user.email=t@t.invalid "$@"; }
u commit -q --allow-empty -m base
u checkout -q -b riscv64-target
u commit -q --allow-empty -m a
a="$(u rev-parse HEAD)"
u checkout -q main
u commit -q --allow-empty -m release
u tag kani-1.0.0
u checkout -q riscv64-target
git clone -q --bare "$dir/up" "$dir/mirror.git"

mkdir -p "$dir/t/script"
cp "$src" "$dir/t/script/"
echo 1.0.0 >"$dir/t/.kani-version"
pin() {
    { echo "# the riscv64 pin"; [ -z "${2:-}" ] || echo "$2"; echo "$1"; } >"$dir/t/.kani-riscv64"
}
run() {
    KANI_UPSTREAM_URL="$dir/up" KANI_MIRROR_URL="$dir/mirror.git" KANI_STOCK_URL="$dir/up" \
        sh "$dir/t/script/kani-riscv64-bump" 2>"$dir/err"
}
mirror_head() { git --git-dir="$dir/mirror.git" rev-parse riscv64-target; }
exc='# Behind stock since 2026-12-05 (UTC): the branch has not merged 1.0.0.'

pin "$a"
[ "$(run)" = unchanged ] || fail "an equal mirror, upstream and pin should be unchanged"

# A fast-forward that still lacks the release keeps the exception.
u commit -q --allow-empty -m b
b="$(u rev-parse HEAD)"
pin "$a" "$exc"
[ "$(run)" = "bumped $a $b" ] || fail "a fast-forward should bump $a to $b"
[ "$(mirror_head)" = "$b" ] || fail "the mirror was not fast-forwarded"
grep -qx "$b" "$dir/t/.kani-riscv64" || fail "the pin was not moved"
grep -q '^# Behind stock since' "$dir/t/.kani-riscv64" || fail "an exception still needed was dropped"

# One that merges the release drops it.
u merge -q --no-edit main
c="$(u rev-parse HEAD)"
[ "$(run)" = "bumped $b $c" ] || fail "a fast-forward through the release should bump $b to $c"
grep -q '^# Behind stock since' "$dir/t/.kani-riscv64" && fail "a stale exception was kept"
grep -qx "$c" "$dir/t/.kani-riscv64" || fail "the pin was not moved to $c"

# A rewritten upstream branch: red, nothing pushed, the pin untouched.
u reset -q --hard "$a"
u commit -q --allow-empty -m rewritten
cp "$dir/t/.kani-riscv64" "$dir/before"
run >/dev/null && fail "a non-fast-forward should fail"
grep -q "non-fast-forward" "$dir/err" || fail "the failure does not say non-fast-forward"
[ "$(mirror_head)" = "$c" ] || fail "a non-fast-forward moved the mirror"
cmp -s "$dir/before" "$dir/t/.kani-riscv64" || fail "a non-fast-forward touched the pin"
echo "kani-riscv64-bump-selftest: 4/4 passed"
