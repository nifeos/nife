# shellcheck shell=sh
# helpers/dead-groups.sh: cancel the runs of merge groups the queue has dropped. Sourced by
# helpers/merge-drain.sh (and its selftest, helpers/dead-groups-selftest.sh). Provisional name.
#
# The rule (the coordinator, 2026-12-02 UTC): cancel a merge_group run only when ALL hold,
#   1. its head SHA is no queue entry's `headCommit`,
#   2. its `gh-readonly-queue/...` ref no longer exists (or names another commit), and
#   3. the run is more than five minutes old, and
#   4. its commit is not in `main` (a merged group's ref is gone too, and its non-required jobs may
#      still run),
# and the queue is read again just before each cancel, because a group can be made between the
# listing and the cancel. Anything unreadable (the queue, the ref) cancels nothing.
#
# Needs from the caller: REPO ("owner/name"), ME, `dry` (non-empty for a dry run), DEAD_GROUPS_JQ (the path of dead-groups.jq), `gh` and `jq`.
# Prints "<ME>: CANCELLED run <id> (<branch>, ...)" for each one.

# One head commit oid per line, for every entry of main's queue; nonzero when the queue is unreadable.
queue_head_commits() {
	gh api graphql -F owner="${REPO%%/*}" -F name="${REPO#*/}" -f query='query($owner:String!,$name:String!){repository(owner:$owner,name:$name){mergeQueue(branch:"main"){entries(first:100){nodes{headCommit{oid}}}}}}' \
		--jq '.data.repository | if . == null then error("no repository") else (.mergeQueue.entries.nodes // [])[] | .headCommit.oid // empty end' 2>/dev/null
}

# The App's token cannot cancel a run (it has no actions scope); the drain's own token can, the one
# rerun_run uses. Never echoes the token, and never sets an empty one.
dg_cancel() {
	if [ -n "$dry" ]; then
		echo "$ME: (dry run) would cancel run $1"
	elif [ -n "$MERGE_DRAIN_RERUN_TOKEN" ]; then
		GH_TOKEN="$MERGE_DRAIN_RERUN_TOKEN" gh api -X POST "repos/$REPO/actions/runs/$1/cancel" >/dev/null 2>&1 </dev/null
	else
		gh api -X POST "repos/$REPO/actions/runs/$1/cancel" >/dev/null 2>&1 </dev/null
	fi
}

cancel_dead_group_runs() {
	dg_heads="$(queue_head_commits)" || return 0
	dg_json="$(printf '%s\n' "$dg_heads" | jq -R -s -c 'split("\n") | map(select(. != ""))')" || return 0
	dg_list="$(
		for dg_status in queued in_progress; do
			gh api "repos/$REPO/actions/runs?event=merge_group&status=$dg_status&per_page=100" 2>/dev/null
		done | jq -s -r --argjson heads "$dg_json" -f "$DEAD_GROUPS_JQ"
	)" || return 0
	[ -n "$dg_list" ] || return 0
	printf '%s\n' "$dg_list" | while read -r dg_id dg_sha dg_branch; do
		# Re-read the queue: a group made since the listing is live.
		dg_now="$(queue_head_commits)" || continue
		printf '%s\n' "$dg_now" | grep -qx "$dg_sha" && continue
		# The ref: gone means the queue deleted it with the group; a ref at another commit is a later
		# group that reused the name. Any other failure cancels nothing.
		if dg_ref="$(gh api "repos/$REPO/git/ref/heads/$dg_branch" --jq .object.sha 2>&1 </dev/null)"; then
			[ "$dg_ref" = "$dg_sha" ] && continue
		else
			case "$dg_ref" in *"HTTP 404"*) ;; *) continue ;; esac
		fi
		# A group that merged is part of `main` now, its ref deleted and its head no entry's, yet a
		# non-required job of it may still run: only a commit that is not in `main` is a dropped group.
		dg_cmp="$(gh api "repos/$REPO/compare/main...$dg_sha" --jq .status 2>/dev/null </dev/null)" || continue
		case "$dg_cmp" in ahead | diverged) ;; *) continue ;; esac
		if dg_cancel "$dg_id"; then
			[ -z "$dry" ] || continue
			echo "$ME: CANCELLED run $dg_id ($dg_branch, head $dg_sha is no queue entry's group and its ref is gone, and it is not in main)"
		else
			echo "$ME: run $dg_id of a dead merge group ($dg_branch) could not be cancelled"
		fi
	done
}
