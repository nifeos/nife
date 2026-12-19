#!/bin/sh
# shellcheck shell=sh
#
# helpers/fmt-selftest.sh: prove the boundary derivation, the excludes and the check flag, against a
# stand-in cargo, so no toolchain and no real source are needed.
#
#     helpers/fmt-selftest.sh

set -eu
here="$(cd "$(dirname "$0")" && pwd)"
fmt="$here/fmt.sh"
work="$(mktemp -d "${TMPDIR:-/tmp}/fmt-selftest.XXXXXX")"
trap 'rm -rf "$work"' EXIT
fail() { echo "fmt-selftest: $*" >&2; exit 1; }

tree="$work/tree"
mkdir -p "$tree/tools/a/src" "$tree/fuzz" "$tree/crates/b/src" "$tree/fixtures/wf" "$tree/vendor/dep" "$work/bin"
printf '[workspace]\nmembers = ["crates/b"]\n' >"$tree/Cargo.toml"
printf '[package]\nname = "a"\n' >"$tree/tools/a/Cargo.toml"
printf '[workspace]\nmembers = []\n' >"$tree/tools/a/Cargo.toml.workspace"
printf '[workspace]\n' >"$tree/fuzz/Cargo.toml"
printf '[package]\nname = "b"\n' >"$tree/crates/b/Cargo.toml"
printf '[workspace]\n' >"$tree/fixtures/wf/Cargo.toml"
printf '[workspace]\n' >"$tree/vendor/dep/Cargo.toml"
mv "$tree/tools/a/Cargo.toml.workspace" "$tree/tools/a/Cargo.toml"
git -C "$tree" init -q
git -C "$tree" add -A

# A stand-in cargo writes one line per call and exits 0 unless FAIL_CARGO is set.
cat >"$work/bin/cargo" <<'STUB'
#!/bin/sh
printf '%s\n' "$*" >>"$CARGO_LOG"
exit "${FAIL_CARGO:-0}"
STUB
chmod +x "$work/bin/cargo"

run() {
	CARGO_LOG="$work/log" PATH="$work/bin:$PATH" sh "$fmt" "$@"
}

# The root and every tracked [workspace]; a crate's own manifest is not a boundary, and vendor/ is
# never touched.
: >"$work/log"
run --root "$tree" --exclude fixtures/
grep -qx -- 'fmt --manifest-path Cargo.toml' "$work/log" || fail "the root workspace was not formatted"
grep -qx -- 'fmt --manifest-path fuzz/Cargo.toml' "$work/log" || fail "a nested workspace was not formatted"
grep -qx -- 'fmt --manifest-path tools/a/Cargo.toml' "$work/log" || fail "a tool workspace was not formatted"
grep -q 'crates/b/Cargo.toml' "$work/log" && fail "a plain crate was formatted as a boundary"
grep -q 'fixtures/' "$work/log" && fail "--exclude did not skip the fixture"
grep -q 'vendor/' "$work/log" && fail "a vendored workspace was formatted"

# --check adds cargo's own flag, and changes nothing about the list.
: >"$work/log"
run --root "$tree" --check --exclude fixtures/
grep -qx -- 'fmt --manifest-path Cargo.toml -- --check' "$work/log" || fail "--check did not reach cargo fmt"
[ "$(wc -l <"$work/log")" -eq 3 ] || fail "the check run formatted $(wc -l <"$work/log") boundaries, not 3"

# A failing cargo fmt fails the run.
: >"$work/log"
if FAIL_CARGO=1 run --root "$tree" --exclude fixtures/ >/dev/null 2>&1; then fail "a failing cargo fmt passed"; fi

# A tree with no workspace at all refuses rather than passing over nothing.
empty="$work/empty"
mkdir -p "$empty"
git -C "$empty" init -q
if run --root "$empty" >/dev/null 2>&1; then fail "an empty tree passed"; fi

# Usage errors.
if run --root "$tree" --nope >/dev/null 2>&1; then fail "an unknown option passed"; fi

echo "fmt-selftest: ok"
