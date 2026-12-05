#!/bin/sh
#
# helpers/kani-pin-check-selftest.sh: prove helpers/kani-pin-check.sh fails on a pin behind the stock
# tag, passes it with a dated exception, refuses a stale or malformed exception, and answers from its
# cache once the network is gone. Local fixture repositories stand in for nifeos/kani and
# model-checking/kani.
#
#     helpers/kani-pin-check-selftest.sh

set -e
cd "$(dirname "$0")/.."
check="$(pwd)/helpers/kani-pin-check.sh"
dir="$(mktemp -d "${TMPDIR:-/tmp}/kani-pin-check-selftest.XXXXXX")"
trap 'rm -rf "$dir"' EXIT
fail() { echo "kani-pin-check-selftest: $1" >&2; exit 1; }

# stock: old -> release (tagged kani-1.0.0). The mirror branches at old (behind) and also carries a
# commit on top of the release (ahead).
git init -q "$dir/stock"
s() { git -C "$dir/stock" -c user.name=t -c user.email=t@t.invalid "$@"; }
s commit -q --allow-empty -m old
old="$(s rev-parse HEAD)"
s commit -q --allow-empty -m release
s tag -a kani-1.0.0 -m kani-1.0.0
s checkout -q -b riscv64-target
s commit -q --allow-empty -m "add --target"
ahead="$(s rev-parse HEAD)"
s checkout -q -b behind "$old"
s commit -q --allow-empty -m "add --target, before the release"
behind="$(s rev-parse HEAD)"
s config uploadpack.allowFilter true
s config uploadpack.allowAnySHA1InWant true
url="file://$dir/stock"

# expect <pass|refuse> <label> <pin> [<extra line>]
expect() {
    mkdir -p "$dir/t"; echo 1.0.0 >"$dir/t/.kani-version"
    { echo "# the riscv64 pin"; [ -z "${4:-}" ] || echo "$4"; echo "$3"; } >"$dir/t/.kani-riscv64"
    KANI_PIN_MIRROR_URL="${mirror:-$url}" KANI_PIN_STOCK_URL="${mirror:-$url}" \
        KANI_PIN_CACHE="$dir/cache.git" sh "$check" "$dir/t" >"$dir/out" 2>&1 && got=pass || got=refuse
    [ "$got" = "$1" ] || { cat "$dir/out" >&2; fail "$2: wanted $1, got $got"; }
}

ok='# Behind stock since 2026-12-05 (UTC): the riscv64 branch has not merged 1.0.0 yet.'
expect pass "a pin that holds the tag" "$ahead"
expect refuse "a pin behind the tag, with no exception" "$behind"
grep -q "does not contain stock kani-1.0.0" "$dir/out" || fail "the refusal does not name the tag"
expect pass "a pin behind the tag, with a dated exception" "$behind" "$ok"
expect refuse "a stale exception on a pin that holds the tag" "$ahead" "$ok"
expect refuse "an exception with no date" "$behind" '# Behind stock since recently (UTC): no reason.'
expect refuse "an exception with no reason" "$behind" '# Behind stock since 2026-12-05 (UTC).'
expect refuse "a short pin" "$(printf %.10s "$ahead")"
mirror="file://$dir/gone"
expect pass "a cached answer with the network gone" "$ahead"
rm -rf "$dir/cache.git"
expect refuse "no cache and the network gone" "$ahead"
grep -q "cannot fetch the riscv64 pin" "$dir/out" || fail "the offline refusal does not say what it could not reach"
unset mirror
rm -f "$dir/t/.kani-riscv64"
KANI_PIN_CACHE="$dir/cache.git" sh "$check" "$dir/t" >/dev/null || fail "no pin file should pass"
echo "kani-pin-check-selftest: 11/11 passed"
