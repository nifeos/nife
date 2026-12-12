#!/bin/sh
#
# helpers/blocked-by-selftest.sh: the Blocked-by: parser, checked against fixtures.
#
# Companion to helpers/queue-eligible-selftest.sh in shape and reason: a change to
# helpers/blocked-by.sh's parsing is a gate rather than a habit (AGENTS.md's ladder, rung two).
# Every case here is a body string in, a number list out; nothing calls `gh`.

set -e
here="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
me="$(basename "$0")"

# Loaded once in a child first: a parser file that exits while being sourced would end this
# selftest with its own status, green, before any case ran. Milestone 889 (the tree's gates stop
# depending on the fleet tooling)'s mutation sweep found that hole on 2026-10-12 (UTC).
if [ "$(sh -c '. "$1" && command -v nife_blocked_by >/dev/null && echo loaded' _ "$here/blocked-by.sh")" != loaded ]; then
	echo "$me: helpers/blocked-by.sh did not load or does not define nife_blocked_by" >&2
	exit 1
fi
. "$here/blocked-by.sh"

check() {
	desc="$1"
	body="$2"
	expected="$3"
	got=$(nife_blocked_by "$body" | tr '\n' ' ' | sed 's/ *$//')
	if [ "$got" != "$expected" ]; then
		echo "$me: $desc: expected [$expected], got [$got]" >&2
		exit 1
	fi
}

# The lane line opens the body. The old form carried more words after the branch; open pull requests
# keep it, so both forms must read the same.
check "one number, plain lane line" \
	"**Lane:** x

Blocked-by: #1352" \
	"1352"

check "one number" \
	"**Lane:** x, an legacy lane line with trailing words.

Blocked-by: #1352

Stacked on #1352; retarget to main when that lands." \
	"1352"

check "several numbers, comma separated" \
	"Blocked-by: #1347, #1354

Stacked on #1347 and on #1354." \
	"1347 1354"

check "several numbers, space separated" \
	"Blocked-by: #1342 #1373" \
	"1342 1373"

check "no Blocked-by line" \
	"Stacked on #1352, mentioned in prose but not marked." \
	""

check "case-insensitive key" \
	"blocked-BY: #42" \
	"42"

check "only the first Blocked-by line is read" \
	"Blocked-by: #1

unrelated paragraph

Blocked-by: #2" \
	"1"

check "cross-repository reference is not nife's number" \
	"Blocked-by: partsfoundry/static_elf#16" \
	"partsfoundry/static_elf#16"

check "bare, cross-repository and URL forms mixed, in order" \
	"Blocked-by: #5, nifeos/basalt#7 https://github.com/partsfoundry/static_elf/pull/16, https://github.com/nifeos/nife/issues/9" \
	"5 nifeos/basalt#7 partsfoundry/static_elf#16 nifeos/nife#9"

check "URL alone" \
	"Blocked-by: https://github.com/partsfoundry/dwms/pull/73" \
	"partsfoundry/dwms#73"

check "repository name with dot, dash and underscore" \
	"Blocked-by: nifeos/nifeos.org#3, partsfoundry/crate-workflows#1" \
	"nifeos/nifeos.org#3 partsfoundry/crate-workflows#1"

checkrepo() {
	got=$(nife_blocker_repo "$1" nifeos/nife)
	[ "$got" = "$2" ] || { echo "$me: repo of $1: expected [$2], got [$got]" >&2; exit 1; }
	got=$(nife_blocker_number "$1")
	[ "$got" = "$3" ] || { echo "$me: number of $1: expected [$3], got [$got]" >&2; exit 1; }
}
checkrepo 1352 nifeos/nife 1352
checkrepo partsfoundry/static_elf#16 partsfoundry/static_elf 16

echo "blocked-by parsing: bare, cross-repository and URL forms, one number, several (comma or space separated), none, case-insensitivity, first-line-only"
