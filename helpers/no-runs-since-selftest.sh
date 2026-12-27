#!/bin/sh
#
# helpers/no-runs-since-selftest.sh: the drain's clock for a merge group with no runs (no_runs_since in
# helpers/merge-drain.sh) and the scan of the queue that uses it (stuck_heads_scan), against a stub gh
# and a fixed clock. script/lint-fleet runs it under dash and bash.
#
# The clock, each case with its own stub state:
#   a group with runs, or with check runs, or a failing API   -> returns 1, posts nothing
#   empty, no marker comment yet                              -> returns 1, posts one marker
#   the posted marker, fed back as a bot's comment            -> read back: young returns 1, 600 s old returns 0
#   a marker 599 s old -> 1; 600 s old -> 0 and prints its time; two markers -> the first counts
#   a marker by a person, or for another group                -> does not count
#   a dry run                                                 -> prints the comment it would post on stderr
# The scan: frontmost no-run entry only, in position order, an unreadable listing skipped, a finished
# group still summarized.
# Falsification: each guard removed in turn must change a result.
set -e
here="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
me="$(basename "$0")"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
NOW=1800000000

extract() { # <function name> <script> <out>
	awk -v f="$1" '$0 ~ "^" f "\\(\\) \\{" { p = 1 } p { print } p && /^\}/ { exit }' "$2" >"$3"
	[ -s "$3" ] || { echo "$me: $1 not found in $2" >&2; exit 1; }
}

mkdir "$tmp/bin" "$tmp/state"
REAL_DATE="$(command -v date)"
cat >"$tmp/bin/date" <<STUB
#!/usr/bin/env sh
[ "\$1" = "+%s" ] && { echo $NOW; exit 0; }
exec "$REAL_DATE" "\$@"
STUB
cat >"$tmp/bin/gh" <<'STUB'
#!/usr/bin/env sh
# Stub gh: answers from $STUB_DIR; --jq is run with the real jq over the stored body.
S="$STUB_DIR"
expr=""
prev=""
for a in "$@"; do
	[ "$prev" = "--jq" ] && expr="$a"
	prev="$a"
done
answer() { # <file>
	[ -e "$S/fail" ] && { echo "gh: boom (HTTP 502)" >&2; exit 1; }
	if [ -n "$expr" ]; then jq -r "$expr" "$1"; else cat "$1"; fi
}
case "$*" in
*"actions/runs?head_sha=EMPTYA"*|*"actions/runs?head_sha=EMPTYB"*) answer "$S/runs-empty.json" ;;
*"actions/runs?head_sha=FULL"*) answer "$S/runs-full.json" ;;
*"actions/runs?head_sha="*) answer "$S/runs-${STUB_RUNS:-empty}.json" ;;
*check-runs*) answer "$S/checks-${STUB_CHECKS:-0}.json" ;;
*graphql*) answer "$S/queue-now.json" ;;
*issues/*/comments*) answer "$S/comments.json" ;;
*) echo "stub gh: unexpected $*" >&2; exit 1 ;;
esac
STUB
chmod +x "$tmp/bin/gh" "$tmp/bin/date"
S="$tmp/state"
echo '{"total_count":0,"workflow_runs":[]}' >"$S/runs-empty.json"
echo '{"total_count":1,"workflow_runs":[{"id":1,"name":"CI","status":"completed","conclusion":"success","updated_at":"2026-12-02T10:00:00Z","run_attempt":1,"html_url":"u"}]}' >"$S/runs-full.json"
echo '{"total_count":0,"check_runs":[]}' >"$S/checks-0.json"
echo '{"total_count":2,"check_runs":[{},{}]}' >"$S/checks-1.json"
export STUB_DIR="$S"

# The function under test, run in a subshell with a stub `w` that records what it would post.
call() { # <function script> <extra setup> -- runs no_runs_since GROUP 7; prints its stdout; status in $st
	PATH="$tmp/bin:$PATH" TMP="$tmp" REPO=nifeos/nife ME=drain dry="${DRY:-}" sh -c '
		w() { if [ -n "$dry" ]; then echo "(dry run) would run: $*"; else printf "%s\n" "$*" >"$TMP/posted-body"; echo post >>"$TMP/posted"; fi; }
		. "$1"
		no_runs_since "$2" 7' sh "$1" "${2:-GROUPA}"
}
check() { # <expected status> <expected posts> <what>  (runs call, sets out)
	rm -f "$tmp/posted" "$tmp/posted-body"
	out=$(call "$tmp/fn.sh" "${GROUP:-GROUPA}" 2>"$tmp/err") && st=0 || st=$?
	posts=0
	[ -e "$tmp/posted" ] && posts=$(wc -l <"$tmp/posted" | tr -d ' ')
	if [ "$st" != "$1" ] || [ "$posts" != "$2" ]; then
		echo "$me: $3 (status $st, posts $posts, wanted $1 and $2)" >&2
		exit 1
	fi
}
comments() { # <epoch> <group> <user type> -> one comment
	printf '{"body":"x\\n<!-- needs-orchestrator:no-runs-seen %s %s -->","user":{"type":"%s"}}' "$2" "$1" "$3"
}
extract no_runs_since "$here/merge-drain.sh" "$tmp/fn.sh"

echo '[]' >"$S/comments.json"
# Set and cleared around the call: bash 3.2 as sh keeps `VAR=x function` assignments after it.
STUB_RUNS="" STUB_CHECKS="" DRY=""
export STUB_RUNS STUB_CHECKS
STUB_RUNS=full; check 1 0 "a group with a workflow run was called empty"; STUB_RUNS=""
STUB_CHECKS=1; check 1 0 "a group with a check run was called empty"; STUB_CHECKS=""
touch "$S/fail"; check 1 0 "a failing API was read as an empty group"; rm "$S/fail"
check 1 1 "the first sighting did not post a marker"
# Round trip: the body it posted, as a bot's comment, is what a later pass reads.
body=$(cat "$tmp/posted-body")
posted_epoch=$(printf '%s' "$body" | sed -n 's/.*no-runs-seen GROUPA \([0-9]*\) .*/\1/p')
[ "$posted_epoch" = "$NOW" ] || { echo "$me: the posted marker does not carry the group and the time: $body" >&2; exit 1; }
printf '[{"body":%s,"user":{"type":"Bot"}}]\n' "$(printf '%s' "$body" | jq -Rs .)" >"$S/comments.json"
check 1 0 "a marker posted this second counted"
printf '[{"body":%s,"user":{"type":"Bot"}}]\n' "$(printf '%s' "$body" | sed "s/GROUPA $NOW/GROUPA $((NOW - 600))/" | jq -Rs .)" >"$S/comments.json"
check 0 0 "the marker the drain posts was not read back after ten minutes"
want=$(jq -n -r --argjson e $((NOW - 600)) '$e | todate')
[ "$out" = "$want" ] || { echo "$me: printed '$out', wanted '$want'" >&2; exit 1; }
printf '[%s]' "$(comments $((NOW - 599)) GROUPA Bot)" >"$S/comments.json"
check 1 0 "a marker 599 seconds old counted"
printf '[%s,%s]' "$(comments $((NOW - 700)) GROUPA Bot)" "$(comments $((NOW - 5)) GROUPA Bot)" >"$S/comments.json"
check 0 0 "with two markers the first did not count"
printf '[%s]' "$(comments $((NOW - 700)) GROUPA User)" >"$S/comments.json"
check 1 1 "a person's marker set the clock"
printf '[%s]' "$(comments $((NOW - 700)) GROUPB Bot)" >"$S/comments.json"
check 1 1 "another group's marker counted"
printf '[%s]' "$(comments 08 GROUPA Bot)" >"$S/comments.json"
check 1 1 "a garbled marker counted"
echo '[]' >"$S/comments.json"
rm -f "$tmp/posted"
DRY=1
call "$tmp/fn.sh" GROUPA >"$tmp/out" 2>"$tmp/err" || true
DRY=""
grep -q "would run: gh pr comment 7" "$tmp/err" && [ ! -e "$tmp/posted" ] ||
	{ echo "$me: a dry run did not print the marker comment on stderr, or posted it" >&2; exit 1; }

# The scan of the queue.
extract stuck_heads_scan "$here/merge-drain.sh" "$tmp/scan.sh"
queue='{"data":{"repository":{"mergeQueue":{"entries":{"nodes":[
 {"position":3,"state":"AWAITING_CHECKS","headCommit":{"oid":"FULLC"},"pullRequest":{"number":30}},
 {"position":2,"state":"AWAITING_CHECKS","headCommit":{"oid":"EMPTYB"},"pullRequest":{"number":20}},
 {"position":1,"state":"AWAITING_CHECKS","headCommit":{"oid":"EMPTYA"},"pullRequest":{"number":10}},
 {"position":0,"state":"QUEUED","headCommit":{"oid":"EMPTYB"},"pullRequest":{"number":50}},
 {"position":4,"state":"QUEUED","headCommit":null,"pullRequest":{"number":40}}]}}}}}'
scan() { # <scan script> <no_runs_since stub body> -> stdout of the scan, calls in $tmp/calls
	: >"$tmp/calls"
	PATH="$tmp/bin:$PATH" TMP="$tmp" REPO=nifeos/nife STUCK_JQ="$here/stuck-head.jq" sh -c '
		no_runs_since() { echo "$1:$2" >>"$TMP/calls"; echo 2026-12-02T10:00:00Z; }
		. "$1"
		stuck_heads_scan "$2"' sh "$1" "$queue"
}
scan_checks() { # <scan script>
	got=$(scan "$1")
	calls=$(cat "$tmp/calls")
	[ "$calls" = "EMPTYA:10" ] || { echo "$me: the scan asked for the clock of '$calls', wanted only the frontmost, EMPTYA:10" >&2; return 1; }
	[ "$(printf '%s' "$got" | jq -c '[keys[], .["1"].noRuns, .["3"].noRuns]')" = '["1","3",true,null]' ] ||
		{ echo "$me: the scan answered $got" >&2; return 1; }
	touch "$S/fail"
	[ "$(scan "$1")" = '{}' ] || { rm "$S/fail"; echo "$me: an unreadable listing was not skipped" >&2; return 1; }
	rm "$S/fail"
}
scan_checks "$tmp/scan.sh" || exit 1

# The re-read just before a re-queue (entry_still_empty_head): head of the queue, same group, still empty.
extract entry_still_empty_head "$here/merge-drain.sh" "$tmp/reread.sh"
qnow() { # <position> <state> <group> <pr>
	printf '{"data":{"repository":{"mergeQueue":{"entries":{"nodes":[{"position":%s,"state":"%s","headCommit":{"oid":"%s"},"pullRequest":{"number":%s}}]}}}}}' "$1" "$2" "$3" "$4" >"$S/queue-now.json"
}
reread() { # <script> -> status
	PATH="$tmp/bin:$PATH" REPO=nifeos/nife sh -c '. "$1"; entry_still_empty_head 7 EMPTYA' sh "$1" >/dev/null 2>&1 && echo 0 || echo 1
}
reread_checks() {
	qnow 1 AWAITING_CHECKS EMPTYA 7; [ "$(reread "$1")" = 0 ] || { echo "$me: the re-read refused an empty group at the head" >&2; return 1; }
	qnow 2 AWAITING_CHECKS EMPTYA 7; [ "$(reread "$1")" = 1 ] || { echo "$me: the re-read allowed an entry that is not at the head" >&2; return 1; }
	qnow 1 AWAITING_CHECKS OTHER 7; [ "$(reread "$1")" = 1 ] || { echo "$me: the re-read allowed a different group" >&2; return 1; }
	qnow 1 AWAITING_CHECKS EMPTYA 8; [ "$(reread "$1")" = 1 ] || { echo "$me: the re-read allowed another pull request" >&2; return 1; }
	qnow 1 QUEUED EMPTYA 7; [ "$(reread "$1")" = 1 ] || { echo "$me: the re-read allowed a queued entry" >&2; return 1; }
	qnow 1 AWAITING_CHECKS EMPTYA 7; STUB_CHECKS=1 reread_one "$1" || return 1
	touch "$S/fail"; [ "$(reread "$1")" = 1 ] || { rm "$S/fail"; echo "$me: the re-read allowed an unreadable queue" >&2; return 1; }; rm "$S/fail"
}
reread_one() { [ "$(STUB_CHECKS=1 reread "$1")" = 1 ] || { echo "$me: the re-read allowed a group with a check run" >&2; return 1; }; }
reread_checks "$tmp/reread.sh" || exit 1
for m in 's/\.position == 1 and //' 's/ and \.headCommit\.oid == \$g//' 's/ and \.pullRequest\.number == \$n//' 's/ and \.state == "AWAITING_CHECKS"//' 's/check-runs?per_page=1" --jq \.total_count 2>\/dev\/null)" = 0 \]/check-runs?per_page=1" --jq .total_count 2>\/dev\/null)" != 7 ]/'; do
	sed "$m" "$tmp/reread.sh" >"$tmp/reread-mut.sh"
	! cmp -s "$tmp/reread.sh" "$tmp/reread-mut.sh" || { echo "$me: the re-read falsification '$m' finds no line" >&2; exit 1; }
	if ( reread_checks "$tmp/reread-mut.sh" ) >/dev/null 2>&1; then
		echo "$me: the re-read falsification '$m' changed no result" >&2
		exit 1
	fi
done

# Falsification: each guard, removed in turn, must change a result. A mutant that does not differ
# from the original, or that the checks still pass, fails the selftest.
mutant() { # <name> <function> <file for the mutant> <sed expression>
	extract "$2" "$here/merge-drain.sh" "$tmp/orig.sh"
	sed "$4" "$tmp/orig.sh" >"$3"
	if cmp -s "$tmp/orig.sh" "$3"; then
		echo "$me: the falsification for $1 no longer finds its line." >&2
		exit 1
	fi
}
check_with() { # <function script> <status> <posts>
	cp "$1" "$tmp/fn.sh"
	check "$2" "$3" "a clock check"
}
clock_checks() { # <function script>
	set -e
	echo '[]' >"$S/comments.json"
	STUB_RUNS=full; check_with "$1" 1 0; STUB_RUNS=""
	STUB_CHECKS=1; check_with "$1" 1 0; STUB_CHECKS=""
	touch "$S/fail"; check_with "$1" 1 0; rm -f "$S/fail"
	check_with "$1" 1 1
	grep -q "no-runs-seen GROUPA $NOW " "$tmp/posted-body" || exit 1 # the posted marker carries the group
	printf '[%s]' "$(comments $((NOW - 599)) GROUPA Bot)" >"$S/comments.json"; check_with "$1" 1 0
	printf '[%s]' "$(comments $((NOW - 600)) GROUPA Bot)" >"$S/comments.json"; check_with "$1" 0 0
	printf '[%s,%s]' "$(comments $((NOW - 700)) GROUPA Bot)" "$(comments $((NOW - 5)) GROUPA Bot)" >"$S/comments.json"; check_with "$1" 0 0
	printf '[%s]' "$(comments $((NOW - 700)) GROUPA User)" >"$S/comments.json"; check_with "$1" 1 1
	printf '[%s]' "$(comments $((NOW - 700)) GROUPB Bot)" >"$S/comments.json"; check_with "$1" 1 1
	printf '[%s]' "$(comments 08 GROUPA Bot)" >"$S/comments.json"; check_with "$1" 1 1
	printf '[%s]' "$(comments 0123456789 GROUPA Bot)" >"$S/comments.json"; check_with "$1" 1 1
}
cp "$tmp/fn.sh" "$tmp/fn-real.sh"
( clock_checks "$tmp/fn-real.sh" ) >/dev/null 2>&1 || { echo "$me: the clock checks fail against the real function" >&2; ( clock_checks "$tmp/fn-real.sh" ) 2>&1 | tail -3 >&2; exit 1; }
for m in 's/-ge 600/-gt 600/' 's/-ge 600/-ge 700/' '/actions\/runs/s/|| return 1/|| true/' '/check-runs/s/|| return 1/|| true/' \
	's/head -1/tail -1/' 's/no-runs-seen \$nr_group \$(date/no-runs-seen $(date/' 's/select(.user.type == "Bot") | //' \
	's/\[1-9\]\[0-9\]\\{9\\}/[0-9]\\{2,10\\}/'; do
	mutant "the clock mutation '$m'" no_runs_since "$tmp/fn-mut.sh" "$m"
	if ( clock_checks "$tmp/fn-mut.sh" ) >/dev/null 2>&1; then
		echo "$me: the clock mutation '$m' changed no result, so the selftest does not test it." >&2
		exit 1
	fi
done
for m in 's/.state == "AWAITING_CHECKS" and //' 's/ | sort_by(.position)\[\]/[]/' 's/ && \[ -z "$sh_noruns_seen" \]//'; do
	mutant "the scan mutation '$m'" stuck_heads_scan "$tmp/scan-mut.sh" "$m"
	if ( scan_checks "$tmp/scan-mut.sh" ) >/dev/null 2>&1; then
		echo "$me: the scan mutation '$m' changed no result, so the selftest does not test it." >&2
		exit 1
	fi
done
echo "no-runs clock: a group counts as stuck only when empty at two sightings ten minutes apart, by a bot's marker comment; the scan asks for the frontmost one only"
