# helpers/dead-groups.jq: which unfinished merge-group runs belong to a group the queue no longer
# has? Sourced by helpers/dead-groups.sh; the name is provisional.
#
# Input: the bodies of `GET /repos/{repo}/actions/runs?event=merge_group&status=queued` and
# `...&status=in_progress`, slurped (`jq -s`). `--argjson heads` is the head commit of every entry
# now in the queue. Output, one line per candidate: "<run id> <head sha> <head branch>".
#
# A candidate is a merge_group run that has not finished and whose head SHA is no queue entry's
# `headCommit`. That is necessary and not sufficient: the shell then checks that the group's
# `gh-readonly-queue/...` ref is gone (or names another commit), and re-reads the queue, before it
# cancels anything. A run younger than five minutes, or on a branch that is not a queue group's,
# is never a candidate.
#
# Why: when an entry leaves the queue or the queue is rebuilt, GitHub abandons the old groups but
# leaves their CI, verify and mutation gate runs queued or running, holding runners. On 2026-12-02
# sixteen such runs (pr-4321, 4341, 4306, 4401) were cancelled by hand from 20:51 to 20:59 UTC while
# the drain itself waited 28 minutes for a runner behind them.

.[] | .workflow_runs[]
| select(.event == "merge_group" and (.status == "queued" or .status == "in_progress")
        and (.head_sha as $s | $heads | index($s) | not)
        and ((.head_branch // "") | startswith("gh-readonly-queue/"))
        and ((.created_at | fromdateiso8601) < (now - 300)))
| "\(.id) \(.head_sha) \(.head_branch)"
