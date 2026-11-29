#!/bin/sh
# shellcheck shell=sh
#
# helpers/held-on-check.sh: fail while a pull request's `Held on` lines name a target that has not
# merged. Provisional name.
#
#     helpers/held-on-check.sh <owner>/<repo> <pull request number>
#
# Prints one line per target, `<target> merged` or `<target> HOLDS: <why>`. Exit 0 when the body
# has no `Held on` line or every target merged; 1 when any target holds; 2 when the pull request's
# own body could not be read. Only a merge releases a target: an open, closed-unmerged, issue or
# unreadable target holds (nifeos/record:notes/held-on-line.md), so an API failure fails closed.
#
# HELD_ON_BODY, when set, is the body to read instead of fetching it, and HELD_ON_GH replaces `gh`;
# both are for helpers/held-on-selftest.sh only.

set -u
here="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
gh="${HELD_ON_GH:-gh}"
repo="$1"
pr="$2"

if [ -n "${HELD_ON_BODY+set}" ]; then
	body="$HELD_ON_BODY"
elif ! body="$("$gh" api "repos/$repo/pulls/$pr" --jq '.body // ""')"; then
	echo "held-on: could not read the body of $repo#$pr" >&2
	exit 2
fi

targets="$(printf '%s' "$body" | jq -Rrs --arg repo "$repo" -f "$here/held-on.jq")" || {
	echo "held-on: could not parse the body of $repo#$pr" >&2
	exit 2
}
[ -n "$targets" ] || exit 0

held=0
for t in $targets; do
	# An issue number serves both kinds; `pull_request` is present only on a pull request.
	if ! row="$("$gh" api "repos/${t%#*}/issues/${t##*#}" \
		--jq '"\(has("pull_request")) \(.state) \(.pull_request.merged_at // "-")"' 2>/dev/null)"; then
		echo "$t HOLDS: could not read it (no such number, or a repository this token cannot read)"
		held=1
		continue
	fi
	read -r is_pr state merged <<EOF
$row
EOF
	if [ "$is_pr" != true ]; then
		echo "$t HOLDS: it is an issue, which never merges; name the pull request"
		held=1
	elif [ "$merged" != - ]; then
		echo "$t merged"
	elif [ "$state" = closed ]; then
		echo "$t HOLDS: closed without merging; delete the line or name the replacement"
		held=1
	else
		echo "$t HOLDS: still open"
		held=1
	fi
done
exit "$held"
