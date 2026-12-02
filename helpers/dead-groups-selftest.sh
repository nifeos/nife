#!/bin/sh
#
# helpers/dead-groups-selftest.sh: the drain's cancel of a dead merge group's runs, against a stub gh.
# script/lint-fleet runs it. Each case names what it must and must not cancel:
#   100 unfinished, head not in the queue, ref gone                 -> cancelled
#   101 unfinished, head is a queue entry's headCommit              -> kept
#   102 unfinished, head not in the queue, ref still exists         -> kept
#   103 head not in the queue at the listing, in it at the re-read  -> kept
#   104 ref lookup fails with something other than 404              -> kept
#   an unreadable queue cancels nothing; a run of an event other than merge_group is never listed.

set -e
here="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
me="$(basename "$0")"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT HUP INT TERM

mkdir "$tmp/bin"
cat >"$tmp/bin/gh" <<'STUB'
#!/bin/sh
# Stub gh. State in $STUB_DIR: queue-1 (heads, first read) queue-2 (later reads), refs, runs-<status>.json, cancelled.
case "$*" in
*graphql*)
	n=$(cat "$STUB_DIR/reads" 2>/dev/null || echo 0)
	echo $((n + 1)) >"$STUB_DIR/reads"
	[ -e "$STUB_DIR/queue-broken" ] && exit 1
	if [ "$n" -ge 1 ] && [ -e "$STUB_DIR/queue-2" ]; then cat "$STUB_DIR/queue-2"; else cat "$STUB_DIR/queue-1"; fi
	;;
*"actions/runs?event=merge_group&status=queued"*) cat "$STUB_DIR/runs-queued.json" ;;
*"actions/runs?event=merge_group&status=in_progress"*) cat "$STUB_DIR/runs-in_progress.json" ;;
*git/ref/heads/*)
	b="${*##*git/ref/heads/}"
	if grep -qx "$b" "$STUB_DIR/refs"; then echo '{}'; exit 0; fi
	if [ "$b" = "gh-readonly-queue/main/pr-4-flaky" ]; then echo "gh: Bad Gateway (HTTP 502)" >&2; exit 1; fi
	echo "gh: Not Found (HTTP 404)" >&2; exit 1 ;;
*"-X POST"*"/cancel"*) echo "$*" | sed 's|.*runs/\([0-9]*\)/cancel.*|\1|' >>"$STUB_DIR/cancelled" ;;
*) echo "stub gh: unexpected $*" >&2; exit 1 ;;
esac
STUB
chmod +x "$tmp/bin/gh"

run() { # run <expected cancelled ids, space separated> <what>
	rm -f "$STUB_DIR/cancelled" "$STUB_DIR/reads"
	out="$(PATH="$tmp/bin:$PATH" sh -c '
		REPO=nifeos/nife ME=drain DEAD_GROUPS_JQ="$1/dead-groups.jq" dry=
		w() { "$@" >/dev/null 2>&1; }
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
run_json() { # <id> <sha> <branch> <event> <status>
	printf '{"id":%s,"head_sha":"%s","head_branch":"%s","event":"%s","status":"%s"}' "$1" "$2" "$3" "$4" "$5"
}
{
	printf '{"workflow_runs":['
	run_json 100 sha100 gh-readonly-queue/main/pr-1-gone merge_group queued
	printf ','
	run_json 101 sha101 gh-readonly-queue/main/pr-2-live merge_group queued
	printf ']}'
} >"$STUB_DIR/runs-queued.json"
{
	printf '{"workflow_runs":['
	run_json 102 sha102 gh-readonly-queue/main/pr-3-ref merge_group in_progress
	printf ','
	run_json 103 sha103 gh-readonly-queue/main/pr-5-late merge_group in_progress
	printf ','
	run_json 104 sha104 gh-readonly-queue/main/pr-4-flaky merge_group in_progress
	printf ','
	run_json 105 sha105 refs/pull/9/merge pull_request in_progress
	printf ']}'
} >"$STUB_DIR/runs-in_progress.json"
printf 'gh-readonly-queue/main/pr-3-ref\n' >"$STUB_DIR/refs"
printf 'sha101\n' >"$STUB_DIR/queue-1"
printf 'sha101\nsha103\n' >"$STUB_DIR/queue-2"

run "100" "a dead group's run was not cancelled, or a live one, a run with a ref, a late group, a failed ref lookup or a non-merge-group run was"

: >"$STUB_DIR/queue-1"
rm "$STUB_DIR/queue-2"
printf '' >"$STUB_DIR/queue-1"
touch "$STUB_DIR/queue-broken"
run "" "an unreadable queue still cancelled a run"
rm "$STUB_DIR/queue-broken"

# Falsification: without the ref test, or without the second read, the first case must differ.
mutate() { # <name> <sed expression>
	sed "$2" "$here/dead-groups.sh" >"$tmp/dead-groups.sh"
	if cmp -s "$tmp/dead-groups.sh" "$here/dead-groups.sh"; then
		echo "$me: the falsification for $1 no longer finds its line." >&2
		exit 1
	fi
	cp "$here/dead-groups.jq" "$tmp/"
	printf 'sha101\n' >"$STUB_DIR/queue-1"
	printf 'sha101\nsha103\n' >"$STUB_DIR/queue-2"
	if (here="$tmp" run "100" "x") >/dev/null 2>&1; then
		echo "$me: removing $1 left the cancelled set unchanged, so the selftest does not test it." >&2
		exit 1
	fi
}
mutate "the ref test" 's#if dg_out="$(gh api "repos/$REPO/git/ref/heads/$dg_branch" 2>&1)"; then#if false; then#'
mutate "the re-read of the queue" 's#dg_now="$(queue_head_commits)" || continue#dg_now="$dg_heads"#'
echo "dead merge groups: cancelled only when no queue entry has the head and the ref is gone, with the queue read again first"
