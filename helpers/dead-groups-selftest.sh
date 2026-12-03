#!/bin/sh
#
# helpers/dead-groups-selftest.sh: the drain's cancel of a dead merge group's runs, against a stub gh.
# script/lint-fleet runs it under dash and bash. Each case names what it must and must not cancel:
#   100 unfinished, head not in the queue, ref gone                 -> cancelled
#   101 unfinished, head is a queue entry's headCommit              -> kept
#   102 unfinished, head not in the queue, ref still exists         -> kept
#   103 head not in the queue at the listing, in it at the re-read  -> kept
#   104 ref lookup fails with something other than 404              -> kept
#   106 dead and ref gone, but created a minute ago                 -> kept
#   107 dead, its ref name reused by a group at another commit      -> cancelled
#   108 dead, ref gone, head_branch null                            -> kept
#   109 dead-looking, ref gone, but its commit is in main (merged)  -> kept
#   a dry run cancels nothing and never prints the token.
#   an unreadable queue cancels nothing; a run of an event other than merge_group is never listed.

set -e
here="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
me="$(basename "$0")"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

mkdir "$tmp/bin"
cat >"$tmp/bin/gh" <<'STUB'
#!/usr/bin/env sh
# Stub gh. State in $STUB_DIR: queue-1 (heads, first read) queue-2 (later reads), refs, runs-<status>.json, cancelled.
# Trim a copy of the joined arguments: dash trims "${*##x}" as one string, bash trims each argument.
args="$*"
case "$args" in
*graphql*)
	n=$(cat "$STUB_DIR/reads" 2>/dev/null || echo 0)
	echo $((n + 1)) >"$STUB_DIR/reads"
	[ -e "$STUB_DIR/queue-broken" ] && exit 1
	if [ "$n" -ge 1 ] && [ -e "$STUB_DIR/queue-2" ]; then cat "$STUB_DIR/queue-2"; else cat "$STUB_DIR/queue-1"; fi
	;;
*"actions/runs?event=merge_group&status=queued"*) cat "$STUB_DIR/runs-queued.json" ;;
*"actions/runs?event=merge_group&status=in_progress"*) cat "$STUB_DIR/runs-in_progress.json" ;;
*compare/main...*)
	s="${args##*compare/main...}"; s="${s%% *}"
	[ "$s" = sha109 ] && echo behind || echo diverged ;;
*git/ref/heads/*)
	b="${args##*git/ref/heads/}"; b="${b%% *}"
	r=$(awk -v b="$b" '$1 == b { print $2 }' "$STUB_DIR/refs")
	if [ -n "$r" ]; then echo "$r"; exit 0; fi
	if [ "$b" = "gh-readonly-queue/main/pr-4-flaky" ]; then echo "gh: Bad Gateway (HTTP 502)" >&2; exit 1; fi
	echo "gh: Not Found (HTTP 404)" >&2; exit 1 ;;
*"-X POST"*"/cancel"*) echo "$*" | sed 's|.*runs/\([0-9]*\)/cancel.*|\1|' >>"$STUB_DIR/cancelled" ;;
*) echo "stub gh: unexpected $*" >&2; exit 1 ;;
esac
STUB
chmod +x "$tmp/bin/gh"

run() { # run <expected cancelled ids, space separated> <what>
	rm -f "$STUB_DIR/cancelled" "$STUB_DIR/reads"
	out="$(PATH="$tmp/bin:$PATH" DG_DRY="${DG_DRY:-}" sh -c '
		REPO=nifeos/nife ME=drain DEAD_GROUPS_JQ="$1/dead-groups.jq" dry="$DG_DRY"
		. "$1/${DG_SH:-dead-groups.sh}"
		cancel_dead_group_runs' sh "$here")"
	got="$(sort "$STUB_DIR/cancelled" 2>/dev/null | tr '\n' ' ' | sed 's/ $//')"
	if [ "$got" != "$1" ]; then
		echo "$me: $2" >&2
		echo "  expected cancelled: '$1'" >&2
		echo "  got:                '$got'" >&2
		echo "  output: $out" >&2
		exit 1
	fi
}
STUB_DIR="$tmp/state"
export STUB_DIR
mkdir "$STUB_DIR"
run_json() { # <id> <sha> <branch, JSON-quoted or null> <event> <status> [created_at]
	printf '{"id":%s,"head_sha":"%s","head_branch":%s,"event":"%s","status":"%s","created_at":"%s"}' "$1" "$2" "$3" "$4" "$5" "${6:-2026-01-01T00:00:00Z}"
}
{
	printf '{"workflow_runs":['
	run_json 100 sha100 '"gh-readonly-queue/main/pr-1-gone"' merge_group queued
	printf ','
	run_json 101 sha101 '"gh-readonly-queue/main/pr-2-live"' merge_group queued
	printf ']}'
} >"$STUB_DIR/runs-queued.json"
{
	printf '{"workflow_runs":['
	run_json 102 sha102 '"gh-readonly-queue/main/pr-3-ref"' merge_group in_progress
	printf ','
	run_json 103 sha103 '"gh-readonly-queue/main/pr-5-late"' merge_group in_progress
	printf ','
	run_json 104 sha104 '"gh-readonly-queue/main/pr-4-flaky"' merge_group in_progress
	printf ','
	run_json 105 sha105 '"refs/pull/9/merge"' pull_request in_progress
	printf ','
	run_json 106 sha106 '"gh-readonly-queue/main/pr-6-new"' merge_group in_progress "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
	printf ','
	run_json 107 sha107 '"gh-readonly-queue/main/pr-7-reused"' merge_group in_progress
	printf ','
	run_json 108 sha108 null merge_group in_progress
	printf ','
	run_json 109 sha109 '"gh-readonly-queue/main/pr-9-merged"' merge_group in_progress
	printf ']}'
} >"$STUB_DIR/runs-in_progress.json"
printf 'gh-readonly-queue/main/pr-3-ref sha102\ngh-readonly-queue/main/pr-7-reused shaNEWER\n' >"$STUB_DIR/refs"
printf 'sha101\n' >"$STUB_DIR/queue-1"
printf 'sha101\nsha103\n' >"$STUB_DIR/queue-2"

run "100 107" "a dead group's run was not cancelled, or a live one, a run with a ref, a late group, a failed ref lookup or a non-merge-group run was"

: >"$STUB_DIR/queue-1"
rm "$STUB_DIR/queue-2"
printf '' >"$STUB_DIR/queue-1"
touch "$STUB_DIR/queue-broken"
run "" "an unreadable queue still cancelled a run"
rm "$STUB_DIR/queue-broken"

# A dry run cancels nothing and prints no token.
# Set and cleared around the call: bash 3.2 as sh keeps `VAR=x function` assignments after it.
DG_DRY=1 MERGE_DRAIN_RERUN_TOKEN=secret-token-value
export MERGE_DRAIN_RERUN_TOKEN
run "" "a dry run cancelled a run"
unset DG_DRY MERGE_DRAIN_RERUN_TOKEN
case "$out" in *secret-token-value*) echo "$me: a dry run printed the token" >&2; exit 1 ;; esac
case "$out" in *"would cancel run 100"*) ;; *) echo "$me: a dry run did not say what it would cancel: $out" >&2; exit 1 ;; esac

# Falsification: each guard removed in turn must change the cancelled set of the first case.
mutate() { # <name> <file> <sed expression> <the set the mutant would cancel>
	cp "$here/dead-groups.sh" "$here/dead-groups.jq" "$tmp/"
	sed "$3" "$here/$2" >"$tmp/$2"
	if cmp -s "$tmp/$2" "$here/$2"; then
		echo "$me: the falsification for $1 no longer finds its line." >&2
		exit 1
	fi
	printf 'sha101\n' >"$STUB_DIR/queue-1"
	printf 'sha101\nsha103\n' >"$STUB_DIR/queue-2"
	if ! (here="$tmp" run "$4" "x") >/dev/null 2>&1; then
		echo "$me: removing $1 did not cancel exactly '$4', so the selftest does not test it." >&2
		exit 1
	fi
}
mutate "the live-ref test" dead-groups.sh 's#\[ "$dg_ref" = "$dg_sha" \] && continue#:#' "100 102 107"
mutate "the 404-only test" dead-groups.sh '/dg_ref" in/s#\*) continue ;;#*) ;;#' "100 104 107"
mutate "the re-read of the queue" dead-groups.sh 's#dg_now="$(queue_head_commits)" || continue#dg_now="$dg_heads"#' "100 103 107"
mutate "the age floor" dead-groups.jq 's# and ((.created_at | fromdateiso8601) < (now - 300))##' "100 106 107"
mutate "the merged-into-main test" dead-groups.sh 's#ahead | diverged) ;; \*) continue ;; esac#*) ;; esac#' "100 107 109"
mutate "the branch prefix test" dead-groups.jq 's#startswith("gh-readonly-queue/")#type == "string" or true#' "100 107 108"
echo "dead merge groups: cancelled only when no queue entry has the head and the ref is gone or elsewhere, with the queue read again first"
