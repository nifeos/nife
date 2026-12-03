#!/bin/sh
#
# helpers/under-each-sh.sh: run a selftest once with `sh` meaning dash and once with `sh` meaning
# bash, and stop at the first failure. script/lint-fleet calls it.
#
#     helpers/under-each-sh.sh <script> [argument...]
#
# /bin/sh is dash on CI's Ubuntu and bash 3.2 on macOS, so a script that only one of them runs as
# meant passes on one machine and fails on the other. Each shell is a symlink named `sh`, first on
# PATH, which is how bash is told to act as sh. A `#!/bin/sh` line ignores PATH, so a stub the
# selftest writes starts with `#!/usr/bin/env sh`.
#
# BUGS: the bash is the machine's /bin/bash. macOS's 3.2 keeps `VAR=x function` assignments after
# the call; bash 5 does not, so CI cannot catch that difference. A missing shell is skipped and
# named, and both missing is a failure.
#
# Name: provisional, minted 2026-12-03 (UTC) by lane/dead-groups-selftest-bash.

set -eu
me="$(basename "$0")"
script=$1
shift
tmp="$(mktemp -d "${TMPDIR:-/tmp}/under-each-sh.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

ran=0
for shell in dash bash; do
	if [ ! -x "/bin/$shell" ]; then
		echo "$me: no /bin/$shell here, so $script was not run under it" >&2
		continue
	fi
	mkdir "$tmp/$shell"
	ln -s "/bin/$shell" "$tmp/$shell/sh"
	if ! PATH="$tmp/$shell:$PATH" sh "$script" "$@"; then
		echo "$me: $script failed with sh being /bin/$shell" >&2
		exit 1
	fi
	ran=$((ran + 1))
done
[ "$ran" -gt 0 ] || { echo "$me: neither /bin/dash nor /bin/bash exists" >&2; exit 1; }
