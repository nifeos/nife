#!/bin/sh
# shellcheck shell=sh
#
# helpers/coverage-floor-selftest.sh: run the pinned coverage-floor selftest with a stable TMPDIR.
#
#     helpers/coverage-floor-selftest.sh              the pinned selftest, as script/lint runs it
#     helpers/coverage-floor-selftest.sh --selftest   prove the strip and the end-to-end run
#     helpers/coverage-floor-selftest.sh <args>...    pass the arguments to the pinned selftest
#
# The pinned selftest creates a scratch directory under TMPDIR and writes its paths into the lcov
# `SF:` lines its fixtures build, while the engine computes the repository root from `pwd` and
# strips that root from them. macOS's default TMPDIR ends in a slash, so the fixture paths carry a
# doubled slash and the stripped root does not match them, which fails the relative-exemption case
# (partsfoundry/crate-workflows#431). This wrapper strips every trailing slash from TMPDIR before
# it runs the pinned selftest, so nife's call does not depend on the slash.
#
# BSD and GNU mktemp keep the doubled slash in the path they return, while uutils mktemp collapses
# it, so a host with uutils cannot see the failure. --selftest writes a stub mktemp that keeps the
# slashes as BSD and GNU mktemp do and runs this wrapper end to end under it, so the strip is held
# on every host.
#
# Remove this wrapper when the pin carries the fix for partsfoundry/crate-workflows#431.

set -eu
fail() { echo "coverage-floor-selftest: $*" >&2; exit 1; }

# Print TMPDIR with every trailing slash removed, so `//` and `///` become nothing and a lone `/`
# stays `/`; an unset or empty TMPDIR prints `/tmp`, the pinned selftest's own default.
stripped_tmpdir() {
	case ${TMPDIR:-/tmp} in
	/) printf '/\n' ;;
	*)
		v=${TMPDIR:-/tmp}
		while [ "$v" != / ] && [ "$v" != "${v%/}" ]; do
			v=${v%/}
		done
		printf '%s\n' "$v"
		;;
	esac
}

TMPDIR=$(stripped_tmpdir)
export TMPDIR

root="$(CDPATH='' cd -- "$(dirname "$0")/.." && pwd)"
self="$root/helpers/coverage-floor-selftest.sh"
pinned="$root/vendor/crate-workflows/helpers/coverage-floor-selftest.sh"

if [ "${1:-}" = --selftest ]; then
	work=$(mktemp -d "$TMPDIR/coverage-floor-selftest.XXXXXX")
	trap 'rm -rf "$work"' EXIT

	# A stub mktemp that keeps the slashes in its template, as BSD and GNU mktemp do. It takes the
	# optional -d and one template, and replaces the trailing XXXXXX with a random suffix.
	stub="$work/mktemp"
	cat >"$stub" <<'STUB'
#!/bin/sh
set -eu
d=
if [ "${1:-}" = -d ]; then
	d=1
	shift
fi
template=$1
suffix=$(od -An -N4 -tx1 /dev/urandom | tr -d ' \n')
path=${template%XXXXXX}$suffix
if [ -n "$d" ]; then mkdir "$path"; else : >"$path"; fi
printf '%s\n' "$path"
STUB
	chmod +x "$stub"

	# The stub is what makes the Linux check mean something: a stub that collapsed the slash, as
	# uutils mktemp does, would pass the end-to-end run with a broken wrapper.
	case $("$stub" "$work//stub.XXXXXX") in
	*//*) ;;
	*) fail "the stub mktemp did not keep the doubled slash" ;;
	esac

	# The strip helper, on the three forms script/lint and the pinned selftest see.
	[ "$(unset TMPDIR; stripped_tmpdir)" = /tmp ] || fail "a trailing slash was kept"
	[ "$(TMPDIR=/; stripped_tmpdir)" = / ] || fail "a trailing slash was kept"
	[ "$(TMPDIR=/a//; stripped_tmpdir)" = /a ] || fail "a trailing slash was kept"

	# The wrapper end to end, under the stub, with the slash and without it. Only the nested runs'
	# standard output is discarded; a nested failure still prints its reason on standard error.
	mkdir "$work/slash" "$work/plain"
	PATH="$work:$PATH" TMPDIR="$work/slash/" sh "$self" >/dev/null ||
		fail "it failed with a trailing slash in TMPDIR"
	PATH="$work:$PATH" TMPDIR="$work/plain" sh "$self" >/dev/null ||
		fail "it failed with a TMPDIR without a trailing slash"

	echo "coverage-floor-selftest: ok"
	exit 0
fi

exec sh "$pinned" "$@"
