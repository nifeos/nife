#!/bin/sh
# shellcheck shell=sh
#
# helpers/held-on-rerun.sh: rerun the failed hold run of each open pull request whose `Held on`
# targets have all merged since. Provisional name.
#
#     helpers/held-on-rerun.sh <owner>/<repo> [workflow-file]
#
# The scheduled job in hold.yml runs this every 15 minutes: nothing else reruns the check once a
# target merges, because the merge queue runs only after every required check passes, so an armed
# pull request would wait forever behind its own old red run. helpers/hold-rerun.sh does the
# rerun, and declines a pull request still wearing a hold label. Exit 0 unless the open pull
# requests could not be listed.

set -u
here="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
repo="$1"
workflow="${2:-hold.yml}"

if ! prs="$(gh api --paginate "repos/$repo/pulls?state=open&per_page=100" --jq '.[] | .number')"; then
	echo "held-on-rerun: could not list the open pull requests of $repo" >&2
	exit 2
fi
for pr in $prs; do
	body="$(gh api "repos/$repo/pulls/$pr" --jq '.body // ""' 2>/dev/null)" || continue
	targets="$(printf '%s' "$body" | jq -Rrs --arg repo "$repo" -f "$here/held-on.jq")" || continue
	[ -n "$targets" ] || continue
	if HELD_ON_BODY="$body" "$here/held-on-check.sh" "$repo" "$pr" >/dev/null; then
		HOLD_RERUN_WAIT=1 "$here/hold-rerun.sh" "$pr" "$repo" "$workflow" || true
	else
		echo "held-on-rerun: #$pr still holds; nothing rerun"
	fi
done
exit 0
