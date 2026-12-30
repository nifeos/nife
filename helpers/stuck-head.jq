# helpers/stuck-head.jq: have a merge group's workflow runs all finished? lane/drain-stuck-queue-head,
# 2026-10-07 UTC; the name is provisional.
#
# Input: the body of `GET /repos/{repo}/actions/runs?head_sha=<group head>&event=merge_group`.
# Output: nothing while any run is unfinished, else
#   { completedAt: <latest updated_at>, runs: [{ id, name, conclusion, attempt, url }...] }
# A group with no runs at all is stuck only once it is old: the caller passes `--arg since <when the
# drain first saw the group empty>` and the output is { completedAt: <since>, runs: [], noRuns: true }, so the
# same ten-minute test applies. Without `--arg since` there is nothing to say (a group whose
# workflows have not been created yet is not stuck). 2026-12-02 UTC: nife's queue stood still from
# 16:20 to 22:00 UTC because two group commits had no check runs at all (lost in a GitHub incident), and
# nothing was failing or pending, so nothing noticed. The group commit's date is the entry's
# `enqueuedAt`, not when the group was built, so the caller's `since` is the time of its own marker
# comment (`no_runs_since` in helpers/merge-drain.sh).
# The age test and the cause are helpers/needs-orchestrator.jq's (`nm_stuck_head`); this file must not
# call `gh`, so the selftest can feed it the recorded response for #1824's group.
#
# The latest `updated_at` of a completed run is when it completed, to the second, which is the
# clock the threshold runs from. The group's start is the wrong clock: a healthy group takes 5 to
# 29 minutes to finish, but GitHub merges or ejects it within 0.2 to 0.6 minutes of the last run
# completing (four merges measured 2026-10-07, see nifeos/record:notes/queue-ejection.md).

# An error body ({"message": ...}) has no `workflow_runs` array and says nothing about the group.
(.total_count == 0) as $none
| (.workflow_runs | if type == "array" then . else null end) as $r
| if $r == null then empty
  elif ($r | length) == 0 then
    (if $none then ($ARGS.named.since // "" | select(. != "")) | { completedAt: ., runs: [], noRuns: true } else empty end)
  elif ($r | all(.status == "completed")) then
    { completedAt: ($r | map(.updated_at) | max),
      runs: ($r | map({ id, name, conclusion, attempt: .run_attempt, url: .html_url })) }
  else empty end
