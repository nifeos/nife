#!/bin/sh
#
# helpers/arm.sh: the one way to arm a pull request. Provisional name (lane/push-requeue,
# 2026-11-04 UTC); COE action 7 (nifeos/record:notes/coes/2026-11-03-merge-queue-backlog.md).
#
#     helpers/arm.sh <pull request number>
#     helpers/arm.sh <pull request number> --despite-conflict "<why>"
#     helpers/arm.sh <pull request number> --despite-failed-checks "<why>"
#     helpers/arm.sh <pull request number> --despite-lint "<why>"
#     helpers/arm.sh <pull request number> -R <owner>/<repo>
#
# The pull request is in the repository of the current checkout, read from its `origin` remote, or
# in the one `-R <owner>/<repo>` names. Every lookup, the conflict check and the lint over the queue
# use that repository, so arming from a worktree of another repository (nifeos/record, say) reads that
# repository's pull request and queue and never nifeos/nife's pull request of the same number. A
# checkout whose `origin` is not a GitHub repository, with no `-R`, is refused.
#
# Refuses a draft, a pull request that is not open, and one wearing a hold label
# (helpers/hold-labels.sh: `needs-architect`, `held-by-lane`, `held-for-red-trunk`), naming the label,
# and one whose `Held on` line names a pull request in any repository that has not merged, naming it.
# Then it runs `script/queue-conflicts --pr <n>` (COE action 6, milestone 1054 (an entry that
# conflicts with the queue is caught before it)) and refuses a pull request that conflicts with
# `main` or an entry ahead of it, printing the check's report: each conflicting file and the entries
# ahead that changed it. Otherwise it runs `gh pr merge <n> --auto --merge` and then reads GitHub
# back: armed means a merge queue entry exists or `autoMergeRequest` is not null. Neither is exit 1
# and a line saying so.
#
# It also refuses a head whose newest `lint` check run is skipped or failed, whose newest is
# cancelled with no later run of the same workflow on the head, or that is still running beside a
# skipped one, since GitHub counts a draft run's skip as passed. A cancelled newest lint check whose
# workflow has a later run at the same head (issue #4982) arms and waits for that run's lint, naming
# the run it read. And it refuses a head that the merge queue has removed for failed checks, unless
# the failed steps of a failed merge-group job's log (read from the jobs API, in any run of the
# group that did not succeed) match a signature in helpers/known-flakes.tsv (ARM_KNOWN_FLAKES
# replaces the list, for the selftest only); `--despite-failed-checks "<why>"` overrides after
# posting the reason. After the conflict check it lints the pull request over the
# queue it joins (`script/preflight-queue --arm-check`) and refuses a red it adds, which
# `--despite-lint "<why>"` overrides the same way, and refuses when it could not tell (it never arms
# a pull request it could not lint). A lint a signal killed is also could-not-tell, but exit 4, not 1:
# the report names the signal and the pull request is not called red, so a watcher can run arm.sh
# again. A stack that is red without the pull request and gains no new
# red from it (exit 3) arms with a line saying so. Each rule and its cases are at its check,
# below.
#
# Arming is the only way into the queue, and a removal is expensive: it rebuilds the group of every
# entry behind it and throws away the builds in progress. So never dequeue an entry with another
# group building behind it unless it would fail (a failed check in its own group, a conflict, or a
# group with no check runs ten minutes after the merge drain first saw it empty, which the drain
# re-queues itself when the entry is at the head).
# Several removals are one sweep, farthest from the head first; a push to a queued branch is
# `script/push --requeue`. The maintainer skill (notes/skills/maintainer) has the rule.
#
# `--despite-conflict "<why>"` is the override: it arms over a reported conflict, after posting the
# reason as a comment on the pull request, since
# nifeos/record:notes/merge-queue/conflict-precheck.md asks a lane that arms over a conflict to say
# why there. It refuses an empty reason, and a comment that does not post leaves the pull request
# unarmed. When the check could not tell (its exit 2, or any exit
# other than 0 and 1: the queue could not be read, the head could not be fetched or merged, the
# repository is unknown) this refuses, says why and exits 1, and `--despite-conflict` does not
# override it: that flag covers a conflict the check found, never a check that could not tell.
# The conflict check fetches heads from the URL of the repository `-R` names (the checkout's
# `origin` URL with that repository in place of its own), so it works from a checkout of another
# repository. The lint over the queue, below, lints the current checkout's tree, so for a `-R`
# repository with a merge queue run arm.sh from a checkout of it; it is parallel: its exit 2 (or any exit other than 0, 1 and 3: the
# lint could not be run, or passed its bound) refuses as well, and `--despite-lint` does not
# override it. Provisional flag name.
#
# ARM_QUEUE_CHECK replaces the check's command, for helpers/push-requeue-selftest.sh only.
#
# # Why
#
# On 2026-11-03 the session account enqueued #3186 three times while it carried `needs-architect`,
# and the drain dequeued it each time, discarding three group builds. At 06:00 UTC on 11-04 two clean
# pull requests sat with auto-merge off after a push. A bare `gh pr merge --auto` checks no label and
# prints success whether or not anything was armed. This checks the label first and the result after.
#
# On a CLEAN pull request `gh pr merge --auto` enqueues directly, and `autoMergeRequest` reads null
# while queued; that is why the queue entry is read too (helpers/pr-queue-state.sh; `gh pr view
# --json` has no queue field). Arming a pull request by hand with
# `gh pr merge --auto` stays possible; it is only no longer what the briefs name.
#
# ARM_VERIFY_TRIES (default 5) and ARM_VERIFY_SLEEP (default 2 seconds) bound the read-back, because
# GitHub can take a moment to show an entry.

set -u
here="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
. "$here/hold-labels.sh"
. "$here/pr-queue-state.sh"

me="arm"
usage='usage: helpers/arm.sh <pull request number> [-R <owner>/<repo>] [--despite-conflict "<why>"] [--despite-failed-checks "<why>"] [--despite-lint "<why>"]'
pr=
repo=
despite=
despite_failed=
despite_lint=
over_conflict=
while [ "$#" -gt 0 ]; do
	case "$1" in
	-R | --repo)
		if [ "$#" -lt 2 ]; then
			echo "$usage" >&2
			exit 2
		fi
		if ! printf '%s' "$2" | grep -Eq '^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$'; then
			echo "$me: NOT ARMED. -R wants <owner>/<repo>, not '$2'." >&2
			exit 2
		fi
		repo="$2"
		shift 2
		;;
	--despite-conflict | --despite-failed-checks | --despite-lint)
		if [ "$#" -lt 2 ] || [ -z "$(printf '%s' "$2" | tr -d '[:space:]')" ]; then
			echo "$me: NOT ARMED. $1 needs the reason, which goes on the pull request." >&2
			exit 2
		fi
		case "$1" in
		--despite-conflict) despite="$2" ;;
		--despite-failed-checks) despite_failed="$2" ;;
		*) despite_lint="$2" ;;
		esac
		shift 2
		;;
	'' | *[!0-9]* | -*)
		echo "$usage" >&2
		exit 2
		;;
	*)
		if [ -n "$pr" ]; then
			echo "$usage" >&2
			exit 2
		fi
		pr="$1"
		shift
		;;
	esac
done
if [ -z "$pr" ]; then
	echo "$usage" >&2
	exit 2
fi

# The repository: `-R`, else the current checkout's `origin`. `gh` reads GH_REPO for its `{owner}` and
# `{repo}` placeholders and for every command below, and the conflict check is given the same name,
# so no step falls back to another repository.
if [ -z "$repo" ]; then
	origin="$(git remote get-url origin 2>/dev/null || true)"
	# One parser for the remote's URL, shared with the conflict check (helpers/queue_conflicts.py).
	# An exported GH_REPO is ignored here (as it always was): the checkout's origin is the answer.
	if ! command -v python3 >/dev/null 2>&1; then
		echo "$me: NOT ARMED. python3 is not on PATH, and it reads the remote's URL and runs the conflict check. Install it and arm again." >&2
		exit 2
	fi
	repo="$(unset GH_REPO; python3 "$here/queue_conflicts.py" repository 2>/dev/null || true)"
	if [ -z "$repo" ]; then
		echo "$me: NOT ARMED. could not tell which GitHub repository this checkout is (its origin is '${origin:-unset}'). Pass -R <owner>/<repo>." >&2
		exit 2
	fi
fi
GH_REPO="$repo"
export GH_REPO

if ! view="$(pr_state_by_number "$pr")" || [ -z "$view" ] || [ "$view" = null ]; then
	echo "$me: NOT ARMED. could not read #$pr from GitHub." >&2
	exit 1
fi

state="$(printf '%s' "$view" | jq -r '.state')"
if [ "$state" != OPEN ]; then
	echo "$me: NOT ARMED. #$pr is $state, not OPEN." >&2
	exit 1
fi
if [ "$(printf '%s' "$view" | jq -r '.isDraft')" = true ]; then
	echo "$me: NOT ARMED. #$pr is a draft; mark it ready first (gh pr ready $pr)." >&2
	exit 1
fi
if hold="$(printf '%s' "$view" | jq -r '.labels[]' | hold_label_of)"; then
	echo "$me: NOT ARMED. #$pr carries \`$hold\`, which holds it out of the queue; the drain would dequeue it. Clear the hold first (script/record-ruling for an architect hold)." >&2
	exit 1
fi
# The `Held on` line (nifeos/record:notes/held-on-line.md): the same check the required `architect
# hold` runs, from the vendored copy, so a target in any repository that has not merged refuses here
# before the queue would sit on a red check.
if ! held="$(HELD_ON_BODY="$(printf '%s' "$view" | jq -r '.body')" \
	"$here/../vendor/crate-workflows/helpers/held-on-check.sh" \
	"$(printf '%s' "$view" | jq -r '.repository')" "$pr" 2>&1)"; then
	echo "$me: NOT ARMED. #$pr carries a \`Held on\` line whose target has not merged:" >&2
	printf '%s\n' "$held" | grep -v ' merged$' | sed 's/^/  /' >&2
	exit 1
fi

armed() { # reads helpers/pr-queue-state.sh's JSON on stdin; exit 0 when queued or auto-merge is set
	jq -e '(.isInMergeQueue == true) or (.autoMergeRequest != null)' >/dev/null
}

if printf '%s' "$view" | armed; then
	echo "$me: #$pr already armed."
	exit 0
fi

head="$(printf '%s' "$view" | jq -r '.headRefOid // empty')"
if [ -z "$head" ]; then
	echo "$me: NOT ARMED. could not read #$pr's head commit from GitHub." >&2
	exit 1
fi

# **A skipped lint is not a passed lint.** A draft's CI run skips `lint`, and GitHub counts a
# skipped required check as passed, so a pull request armed the moment it is marked ready enters the
# queue on the draft's skip, before the ready run's `lint` has started (#3320 and #3427, 2026-11).
# The newest `lint` check run on the head decides: success arms; skipped or failed refuses (a
# draft's `lint` fails with "draft: lint not run", so right after `ready_for_review` the newest is
# that failure until the ready run's `lint` exists); unfinished refuses only when a skipped one also sits on this head, because then GitHub
# may already count the check as passed. A head with no `lint` yet (just pushed, not a draft) arms:
# GitHub waits for a required check that has not posted, and that is what lets `script/push
# --requeue` re-arm right after its push.
#
# A cancelled newest lint check is not a verdict when a later run of the same workflow exists at
# the same head (#4982): `ci.yml` cancels the run in progress on a new event for the same ref, so
# after a push and a ready the newest lint check on a green head is the cancelled one until the
# later run posts its own. Its `details_url` names the workflow run, whose `workflow_id` lists the
# workflow's runs at this head; a run with a greater id supersedes it, and that is the no-lint-yet
# path above (GitHub waits for the required check the new run posts), naming the run it read. With
# no later run the refusal stands, as the draft-guard case requires; a failed read refuses too,
# since a could-not-tell never arms.
if ! runs="$(gh api "repos/{owner}/{repo}/commits/$head/check-runs?check_name=lint&filter=all&per_page=100" \
	--jq '[.check_runs[] | {id, status, conclusion, details_url}]' 2>/dev/null)"; then
	echo "$me: NOT ARMED. could not read the lint check on #$pr's head $head." >&2
	exit 1
fi
lint_verdict="$(printf '%s' "$runs" | jq -r '
	(any(.[]; .conclusion == "skipped")) as $skip
	| (sort_by(.id) | last) as $new
	| if $new == null then "none"
	  elif $new.status != "completed" then (if $skip then "unfinished-after-skip" else "unfinished" end)
	  else $new.conclusion end')"
if [ "$lint_verdict" = cancelled ]; then
	details="$(printf '%s' "$runs" | jq -r 'sort_by(.id) | last | .details_url // ""')"
	run_id="$(printf '%s' "$details" | sed -n 's#.*/actions/runs/\([0-9][0-9]*\).*#\1#p')"
	if [ -z "$run_id" ]; then
		echo "$me: NOT ARMED. the newest lint check on #$pr's head $head is cancelled and its details URL names no workflow run (\"$details\"), so whether a later run supersedes it is unknown." >&2
		exit 1
	fi
	if ! workflow_id="$(gh api "repos/{owner}/{repo}/actions/runs/$run_id" --jq '.workflow_id' 2>/dev/null)"; then
		echo "$me: NOT ARMED. could not read the cancelled lint check's workflow run $run_id on #$pr's head $head." >&2
		exit 1
	fi
	case "$workflow_id" in
	'' | null | *[!0-9]*)
		echo "$me: NOT ARMED. the cancelled lint check's workflow run $run_id on #$pr's head $head names no workflow id ('$workflow_id')." >&2
		exit 1
		;;
	esac
	if ! workflow_runs="$(gh api "repos/{owner}/{repo}/actions/workflows/$workflow_id/runs?head_sha=$head&per_page=100" \
		--jq '.workflow_runs' 2>/dev/null)" || [ -z "$workflow_runs" ] || [ "$workflow_runs" = null ]; then
		echo "$me: NOT ARMED. could not read workflow $workflow_id's runs at #$pr's head $head, so whether a later run supersedes the cancelled lint check is unknown." >&2
		exit 1
	fi
	later="$(printf '%s' "$workflow_runs" | jq -r --argjson id "$run_id" '[.[] | select(.id > $id) | .id] | max // empty')"
	if [ -n "$later" ]; then
		echo "$me: the newest lint check on $head is cancelled; run $later at the same head supersedes it, so arming and waiting for its lint."
		lint_verdict=none
	fi
fi
case "$lint_verdict" in
success | none | unfinished) ;;
unfinished-after-skip)
	echo "$me: NOT ARMED. #$pr's lint is still running on $head, and a skipped lint from its draft run sits on the same head, which GitHub would count as passed. Arm it once lint has passed." >&2
	exit 1
	;;
*)
	echo "$me: NOT ARMED. the newest lint check on #$pr's head $head is $lint_verdict. Arm a head whose lint passed; a draft's lint fails on purpose (\"draft: lint not run\"), so a pull request marked ready a moment ago waits for its ready run's lint." >&2
	exit 1
	;;
esac

# **A failure does not clear by waiting.** The queue removes an entry for `failed_checks`, and an
# unchanged head usually fails the same way again: the entry ahead that it broke against has merged,
# and its pull-request checks, which never saw that entry, still read green. On 2026-11-07 and 08
# #3314 and #3336 went back three times each at one head and failed each time. Any such removal at
# this head decides, not only the last removal: an entry that reached the queue again by another
# path and was then dequeued by hand (`manual`) leaves the failure standing, as on #4184 on
# 2026-11-29. A removal event names no head; its merge-group commit (`beforeCommit`) does, as its
# last parent. The newest matching removal is the one whose group logs the flake check reads.
# `--despite-failed-checks "<why>"` arms anyway (a flake, say), after posting the reason on the
# pull request.
if ! removal="$(gh api graphql -F owner='{owner}' -F name='{repo}' -F n="$pr" \
	-f query="query(\$owner:String!,\$name:String!,\$n:Int!){repository(owner:\$owner,name:\$name){pullRequest(number:\$n){timelineItems(last:100,itemTypes:[REMOVED_FROM_MERGE_QUEUE_EVENT]){nodes{... on RemovedFromMergeQueueEvent{reason createdAt beforeCommit{oid parents(last:1){nodes{oid}}}}}}}}}" \
	--jq "[.data.repository.pullRequest.timelineItems.nodes[] | select((.reason // \"\" | ascii_downcase) == \"failed_checks\" and .beforeCommit.parents.nodes[0].oid == \"$head\")] | last // {} | \"\\(.reason // \"\") \\(.beforeCommit.oid // \"-\") \\(.beforeCommit.parents.nodes[0].oid // \"\") \\(.createdAt // \"\")\"" 2>/dev/null)"; then
	echo "$me: NOT ARMED. could not read #$pr's merge queue removals." >&2
	exit 1
fi
read -r reason group built ejected <<ENDREMOVAL
$removal
ENDREMOVAL
reason="$(printf '%s' "$reason" | tr '[:upper:]' '[:lower:]')"
if [ "$reason" = failed_checks ] && [ "$built" = "$head" ]; then
	# A known flake re-arms without the override: a failed job of the group's merge-group runs has a
	# log that matches a signature in the list. A removal with no group commit matches nothing. Every
	# run that did not succeed is read, `cancelled` and unfinished ones included: the queue cancels the
	# group when it removes the entry, often before the other jobs have run. Each failed job's log
	# comes from the jobs API, which serves a job of an unfinished run (`gh run view --log-failed`
	# refuses one). Only the lines inside the job's failed, cancelled or timed-out steps are kept, by
	# their timestamps, so a line from a step that passed matches nothing. Each kept line is led by the
	# job's name and a tab, so a signature can be scoped to one job. Terminal escape sequences are taken
	# out first, since gh refuses to print them without --allow-escape-sequences.
	flakes="${ARM_KNOWN_FLAKES:-$here/known-flakes.tsv}"
	matched=
	if [ "$group" != - ] && [ -z "$despite_failed" ] && grep -q '^[^#]' "$flakes" 2>/dev/null; then
		esc="$(printf '\033')"
		logs="$(gh api "repos/{owner}/{repo}/actions/runs?head_sha=$group&event=merge_group&per_page=100" 2>/dev/null |
			jq -r '.workflow_runs[] | select(.conclusion != "success" and .conclusion != "skipped") | .id' 2>/dev/null |
			while read -r run; do
				gh api "repos/{owner}/{repo}/actions/runs/$run/jobs?per_page=100" \
					--jq '.jobs[] | select(.conclusion == "failure" or .conclusion == "timed_out") | ([.steps[]? | select(.conclusion == "failure" or .conclusion == "cancelled" or .conclusion == "timed_out")]) as $s | [.id, .name, (([$s[].started_at // empty] | min) // "" | .[0:19]), (([$s[].completed_at // empty] | max) // "" | .[0:19])] | @tsv' 2>/dev/null |
					while IFS='	' read -r job jname from to; do
						{ gh api "repos/{owner}/{repo}/actions/jobs/$job/logs" --allow-escape-sequences 2>/dev/null ||
							gh api "repos/{owner}/{repo}/actions/jobs/$job/logs" 2>/dev/null; } |
							sed "s/$esc\[[0-9;]*[A-Za-z]//g" |
							awk -v n="$jname" -v from="$from" -v to="$to" '{ t = substr($0, 1, 19); if ((from == "" || t >= from) && (to == "" || t <= to)) print n "\t" $0 }'
					done
			done)"
		matched="$(grep '^[^#]' "$flakes" | while IFS='	' read -r name signature record; do
			[ -n "$signature" ] || continue
			if printf '%s\n' "$logs" | grep -qE -- "$signature"; then
				printf '%s (%s)\n' "$name" "$record"
				break
			fi
		done)"
	fi
	if [ -n "$matched" ]; then
		echo "$me: #$pr was removed for failed checks at this head, and the failure matches the known flake $matched; re-arming."
	else
		if [ -z "$despite_failed" ]; then
			echo "$me: NOT ARMED. the merge queue already removed #$pr for failed checks at this same head, $head${ejected:+ (at $ejected)}, so it would fail again. No failed merge-group job matches a known flake in helpers/known-flakes.tsv. Read the merge-group log, push a fix and arm again; or, for a flake, record it and add its signature there, or arm with --despite-failed-checks \"<why>\"." >&2
			exit 1
		fi
		if ! gh pr comment "$pr" --body "Armed again at \`$head\`, which the merge queue already removed for failed checks, with \`helpers/arm.sh --despite-failed-checks\`. Why: $despite_failed" >/dev/null 2>&1; then
			echo "$me: NOT ARMED. could not post the reason for arming over the failed checks on #$pr." >&2
			exit 1
		fi
		echo "$me: arming #$pr over its last failed checks; the reason is on the pull request."
	fi
fi

# The conflict check. Exit 0 clean, 1 conflict, 2 could not tell (script/queue-conflicts).
check="${ARM_QUEUE_CHECK:-$here/../script/queue-conflicts}"
report="$("$check" --pr "$pr" --repo "$repo" 2>&1)"
verdict=$?
case "$verdict" in
0) ;;
1)
	printf '%s\n' "$report" >&2
	if [ -z "$despite" ]; then
		echo "$me: NOT ARMED. #$pr conflicts with the merge queue (above), and the queue would remove it. Merge main in, resolve, push and arm again; or arm over it with --despite-conflict \"<why>\"." >&2
		exit 1
	fi
	if ! gh pr comment "$pr" --body "Armed over a conflict that \`script/queue-conflicts\` reported, with \`helpers/arm.sh --despite-conflict\`. Why: $despite

\`\`\`
$report
\`\`\`" >/dev/null 2>&1; then
		echo "$me: NOT ARMED. could not post the reason for arming over the conflict on #$pr." >&2
		exit 1
	fi
	echo "$me: arming #$pr over the conflict; the reason is on the pull request."
	over_conflict=1
	;;
*)
	printf '%s\n' "$report" >&2
	echo "$me: NOT ARMED. the queue conflict check could not tell (exit $verdict), so whether #$pr conflicts with the merge queue is unknown (see the report above), and arming it unchecked could put a conflict in the queue. Fix what the report names and arm again. --despite-conflict does not cover this: it overrides a conflict the check found, not a check that could not tell." >&2
	exit 1
	;;
esac

# **Lint over the queue it joins** (the architect's ruling of 2026-11-11 (UTC) on question A of the
# proposal "lint fails in the queue after passing on the pull request"). `script/preflight-queue
# --arm-check` lints the pull request on `main` plus every queued entry. Exit 0 green, 1 the pull
# request adds a failing section, 3 the stack is red without it too and it adds nothing (it arms,
# saying so), 2 (or anything else) could not tell and refuses. `--despite-lint
# "<why>"` arms over a 1 after posting the reason, never over a could-not-tell. Armed over a
# conflict (`--despite-conflict`), the lint still runs: the override covers the conflict refusal and
# nothing else. Its one could-not-tell that is then let through is "does not merge onto the stack",
# which is the conflict itself, already overridden and posted. ARM_STACK_LINT replaces the command,
# for helpers/push-requeue-selftest.sh only.
stack_lint="${ARM_STACK_LINT:-$here/../script/preflight-queue --arm-check}"
lint_report="$($stack_lint "$pr" 2>&1)"
lint_status=$?
# Armed over a conflict, the pull request may not merge onto the stack, and the lint says so with
# exit 2. That is the conflict already overridden above; any other could-not-tell still refuses.
if [ "$over_conflict" = 1 ] && [ "$lint_status" = 2 ]; then
	case "$lint_report" in
	*"does not merge onto the stack (conflict)"*)
		printf '%s\n' "$lint_report" >&2
		echo "$me: the lint over the queue has no stack to run on, since #$pr does not merge onto it (armed over the conflict)." >&2
		lint_status=0
		lint_report=""
		;;
	esac
fi
case "$lint_status" in
0)
	# Green says nothing; "does not apply" (no script/lint, or no merge queue) says so in one line.
	case "$lint_report" in *"does not apply"*) printf '%s\n' "$lint_report" | grep "arm-check: does not apply" >&2 ;; esac
	;;
1)
	printf '%s\n' "$lint_report" >&2
	if [ -z "$despite_lint" ]; then
		echo "$me: NOT ARMED. #$pr makes lint red on main plus the queue ahead of it (above), and the merge group would fail on it. Fix it and arm again; or arm over it with --despite-lint \"<why>\"." >&2
		exit 1
	fi
	if ! gh pr comment "$pr" --body "Armed over a lint failure that \`script/preflight-queue --arm-check\` found on \`main\` plus the queue, with \`helpers/arm.sh --despite-lint\`. Why: $despite_lint

\`\`\`
$lint_report
\`\`\`" >/dev/null 2>&1; then
		echo "$me: NOT ARMED. could not post the reason for arming over the lint failure on #$pr." >&2
		exit 1
	fi
	echo "$me: arming #$pr over the lint failure; the reason is on the pull request."
	;;
3)
	# The stack is red without this pull request too and it adds no failing section: the check could
	# tell, and the red is not this pull request's. It arms, saying so.
	printf '%s\n' "$lint_report" >&2
	echo "$me: the lint over the queue is red without #$pr too and #$pr adds no failing section (see above), so it is armed." >&2
	;;
4)
	# A signal ended the lint or a section of it (the report names it): the run says nothing about
	# this pull request, so it is neither red (1) nor armed. Its own status lets a watcher run it again.
	printf '%s\n' "$lint_report" >&2
	echo "$me: NOT ARMED. the lint over the queue was killed (exit 4): could not tell whether #$pr fails lint on main plus the queue (the report above names the signal). This is not a lint failure; arm again, and --despite-lint does not cover it." >&2
	exit 4
	;;
*)
	printf '%s\n' "$lint_report" >&2
	echo "$me: NOT ARMED. the lint over the queue could not tell (exit $lint_status), so whether #$pr makes lint red on main plus the queue is unknown (see the report above), and arming it unchecked could put a red entry in the queue. Fix what the report names and arm again. --despite-lint does not cover this: it overrides a red the check found, not a check that could not tell." >&2
	exit 1
	;;
esac

if ! out="$(gh pr merge "$pr" --auto --merge 2>&1)"; then
	echo "$me: NOT ARMED. gh pr merge $pr --auto --merge failed: $out" >&2
	exit 1
fi

tries="${ARM_VERIFY_TRIES:-5}"
while :; do
	if after="$(pr_state_by_number "$pr")" && [ "$(printf '%s' "$after" | jq -r '.state // empty')" = MERGED ]; then
		# GitHub merged it at once (nothing to wait for): a merged pull request has no queue entry.
		echo "$me: #$pr merged at $(printf '%s' "$after" | jq -r '.mergeCommit // "an unknown commit"')."
		exit 0
	fi
	if [ -n "${after:-}" ] && printf '%s' "$after" | armed; then
		echo "$me: #$pr armed ($(printf '%s' "$after" | jq -r 'if .isInMergeQueue then "in the merge queue" else "auto-merge enabled" end'))."
		exit 0
	fi
	tries=$((tries - 1))
	[ "$tries" -gt 0 ] || break
	sleep "${ARM_VERIFY_SLEEP:-2}"
done
echo "$me: NOT ARMED. gh pr merge $pr --auto said nothing was wrong, but GitHub shows #$pr neither in the merge queue nor with auto-merge on. Arm it by hand and read the page." >&2
exit 1
