#!/bin/sh
# helpers/apt-packages-selftest.sh: prove the package-list reader prints each group once, in order,
# without repeats, and refuses an unknown group and a missing list.
#
#     helpers/apt-packages-selftest.sh

set -eu
cd "$(dirname "$0")/.."
helper="$(pwd)/helpers/apt-packages.sh"
dir="$(mktemp -d "${TMPDIR:-/tmp}/apt-packages-selftest.XXXXXX")"
trap 'rm -rf "$dir"' EXIT
fail() { echo "apt-packages-selftest: $1" >&2; exit 1; }

cat >"$dir/packages.txt" <<'LIST'
# a comment line
runtime libslirp0
build build-essential ninja-build pkg-config
# a repeated package across groups
tools pkg-config shellcheck
LIST

# Every group, no repeats, in file order of first sighting.
got=$(sh "$helper" --list "$dir/packages.txt")
want='libslirp0
build-essential
ninja-build
pkg-config
shellcheck'
[ "$got" = "$want" ] || fail "the whole list printed '$got'"

# One group, and the group's leading word is not a package.
[ "$(sh "$helper" --list "$dir/packages.txt" runtime)" = "libslirp0" ] || fail "one group"
[ "$(sh "$helper" --list "$dir/packages.txt" tools)" = "pkg-config
shellcheck" ] || fail "a group that repeats another group's package"

# A group the file does not name, and a list that is not there, each refuse.
if sh "$helper" --list "$dir/packages.txt" absent >/dev/null 2>&1; then fail "an absent group passed"; fi
if sh "$helper" --list "$dir/absent.txt" >/dev/null 2>&1; then fail "a missing list passed"; fi
if sh "$helper" runtime >/dev/null 2>&1; then fail "no --list passed"; fi

echo "apt-packages-selftest: ok"
