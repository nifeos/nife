#!/bin/sh
# shellcheck shell=sh
#
# helpers/hold-rerun.sh: once a hold is released, make sure that the newest `architect-hold.yml`
# run on a pull request's current head has passed, and rerun that one run when it has not.
#
#     helpers/hold-rerun.sh <pr-number> <owner/repo>
#
# Exit 0: the newest hold run passed. 1: a hold label is still on, or the run that this process
# reran read the released labels and failed. 2: the bound was reached and the last pass could not
# read the API. 3: the bound was reached and the newest run has not passed. Caller:
# architect-ruled-clears-hold.yml, on `architect-ruled` added or `needs-architect` / `held-by-lane`
# removed.
#
# Why the newest: GitHub decides from the newest hold run on the head. A run cancelled before its
# job started leaves an empty check suite, which shows no failing check and hides every older green
# one (nifeos/record, #1203:
# https://github.com/nifeos/record/blob/main/notes/merge-queue/limitations.md). Older runs count for
# nothing.
#
# Why one rerun at a time: all hold runs of a pull request share one concurrency group, where
# GitHub keeps one running and one pending run, and a newer arrival cancels the pending one. So
# this never reruns two runs at once, and never reruns while any run is in flight.
#
# The bound: HOLD_RERUN_WAIT passes (default 16), HOLD_RERUN_SLEEP seconds apart (default 15).
# Each pass reads the head and the labels again, because a push starts its own runs. A read that
# fails costs one pass.
#
# "Released" is architect-hold.yml's own test, copied because that required check runs with no
# checkout: `held-by-lane` holds; else `architect-ruled` releases; else `needs-architect` holds;
# else released. Change one and you must change the other; hold-rerun-selftest.sh pins this copy.
#
# Same-second duplicates (nifeos/record:notes/merge-queue.md BUGS, #1203): the drain reruns a cancelled
# duplicate once. This rerun can race it on the same run id; the loser's `gh run rerun` errors,
# is logged, and costs one pass. Selftest: helpers/hold-rerun-selftest.sh. Name: provisional,
# 2026-10-06.

set -u
pr="$1"
repo="$2"
passes="${HOLD_RERUN_WAIT:-16}"
nap="${HOLD_RERUN_SLEEP:-15}"

pass=0
sha=""
newest="" # the newest run's id and state, for the bound message
reran_id=""
reran_attempt=0

# One pass. It exits when the answer is known, else returns with `why` and `code` set.
look() {
	code=2
	why="could not read PR"
	answer="$(gh api "repos/$repo/pulls/$pr" --jq '(.head.sha // ""), .labels[].name' 2>/dev/null)" || return
	head="$(printf '%s\n' "$answer" | head -n 1)"
	[ -n "$head" ] || return
	[ "$head" = "$sha" ] || newest=""
	sha="$head"
	labels="$(printf '%s\n' "$answer" | sed 1d)"
	if has held-by-lane; then
		echo "hold-rerun: PR #$pr still carries held-by-lane; nothing rerun"
		exit 1
	fi
	if ! has architect-ruled && has needs-architect; then
		echo "hold-rerun: PR #$pr still carries needs-architect; nothing rerun"
		exit 1
	fi

	why="could not list hold runs"
	json="$(gh api "repos/$repo/actions/workflows/architect-hold.yml/runs?head_sha=$sha&event=pull_request&per_page=100" 2>/dev/null)" || return
	summary="$(printf '%s' "$json" | jq -r '.workflow_runs
	  | if length == 0 then "none" else
	      ([.[] | select(.status != "completed")] | length) as $busy
	      | max_by(.id)
	      | "\($busy) \(.id) \(.run_attempt) \(.status) \(.conclusion)"
	    end')" || return
	[ -n "$summary" ] || return

	code=3
	why="no hold run is listed yet"
	[ "$summary" != none ] || return
	read -r busy id attempt status conclusion <<-END
		$summary
	END
	state="$status"
	[ "$status" != completed ] || state="$conclusion"
	newest="; newest run $id is $state"

	why="a hold run is in flight"
	[ "$busy" = 0 ] || return
	# The list can lag behind the rerun.
	[ "$id" != "$reran_id" ] || [ "$attempt" -gt "$reran_attempt" ] || return
	if [ "$conclusion" = success ]; then
		echo "hold-rerun: the newest hold run $id on $sha passed"
		exit 0
	fi
	if [ "$conclusion" = failure ] && [ "$id" = "$reran_id" ]; then
		echo "hold-rerun: run $id on $sha failed again with the hold released; the check itself holds"
		exit 1
	fi
	why="the newest hold run has not passed"
	# A rerun on the last pass would end unseen.
	[ "$pass" -lt "$passes" ] || return
	if gh run rerun "$id" --repo "$repo" 2>&1; then
		reran_id="$id"
		reran_attempt="$attempt"
		echo "RERAN #$pr run $id"
	else
		echo "hold-rerun: could not rerun run $id (another rerun may have started it); trying again" >&2
	fi
}
has() { printf '%s\n' "$labels" | grep -qx "$1"; }

while :; do
	pass=$((pass + 1))
	look
	[ "$pass" -lt "$passes" ] || break
	sleep "$nap"
done
echo "hold-rerun: gave up after $pass passes on PR #$pr, head ${sha:-unknown}: $why$newest; run helpers/hold-rerun.sh $pr $repo" >&2
exit "$code"
