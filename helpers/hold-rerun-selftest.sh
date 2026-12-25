#!/bin/sh
# helpers/hold-rerun-selftest.sh: prove helpers/hold-rerun.sh reruns only the newest hold run, one
# at a time, and only when the hold is released, with a stub `gh` that models GitHub's runs and
# concurrency group, and no network. Then run the exit handling of architect-ruled-clears-hold.yml,
# and check structurally that it listens for the three release events and calls the helper with
# `actions: write`, since a helper nothing calls proves nothing.
set -u
here="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
wf="$here/../.github/workflows/architect-ruled-clears-hold.yml"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# The model: one running and one pending run per group, a newer arrival cancels the pending one.
# A run's `then` scripts how each of its next completions ends (default success, or `never`).
cat >"$tmp/model.jq" <<'MODEL'
def set($id; f): .runs |= map(if .id == $id then f else . end);
def queue($id):
  if any(.runs[]; .status == "in_progress") then
    ([.runs[] | select(.status == "pending") | .id] as $out
     | reduce $out[] as $o (.; set($o; .status = "completed" | .conclusion = "cancelled"))
     | .displaced += $out | set($id; .status = "pending" | .conclusion = null))
  else set($id; .status = "in_progress" | .conclusion = null) end;
def advance:
  [.runs[] | select(.status == "in_progress" and .then[0] != "never")][0] as $r
  | if $r == null then . else
      set($r.id; .status = "completed" | .conclusion = (.then[0] // "success") | .then = .then[1:])
      | .runs |= map(if .status == "pending" then .status = "in_progress" else . end)
    end;
MODEL
cat >"$tmp/gh" <<'STUB'
#!/bin/sh
dir="$(dirname -- "$0")"
m="$dir/model.json"
change() {
	jq -L "$dir" "$@" "$m" >"$m.new" && mv "$m.new" "$m"
}
answer() { # json, then the caller's arguments after the URL
	json="$1"
	shift
	if [ "${1:-}" = --jq ]; then printf '%s' "$json" | jq -r "$2"; else printf '%s\n' "$json"; fi
}
if [ "$1" = api ]; then
	url="$2"
	shift 2
	if [ "$(jq .fail "$m")" -gt 0 ]; then
		change '.fail -= 1'
		exit 1
	fi
	case "$url" in
	repos/o/r/pulls/1)
		answer "$(jq '{head: {sha: .heads[0]}, labels: [.labels[] | {name: .}]}' "$m")" "$@"
		change 'if (.heads | length) > 1 then .heads |= .[1:] else . end'
		;;
	repos/o/r/issues/1) answer "$(jq '{labels: [.labels[] | {name: .}]}' "$m")" "$@" ;;
	*/runs*)
		sha="${url#*head_sha=}"
		answer "$(jq --arg sha "${sha%%&*}" '{workflow_runs:
		  ((.stale // .runs) | map(select(.sha == $sha)) | sort_by(-.id))}' "$m")" "$@"
		# `drop`: someone else displaces that run once it has been listed as pending.
		change 'include "model"; del(.stale) | .drop as $d
		  | if any(.runs[]; .id == $d and .status == "pending")
		    then set($d; .status = "completed" | .conclusion = "cancelled") else . end | advance'
		;;
	*) echo "stub gh: unexpected $url" >&2 && exit 1 ;;
	esac
elif [ "$1 $2" = "run rerun" ]; then
	echo "$3" >>"$dir/log"
	if [ "$(jq .refuse "$m")" -gt 0 ]; then
		change '.refuse -= 1'
		exit 1
	fi
	change --argjson id "$3" 'include "model";
	  (if .lag then .stale = .runs else . end) | set($id; .run_attempt += 1) | queue($id)
	  | if .event then .event as $e | .runs += [$e] | .event = null | queue($e.id) else . end'
	jq -r '.displaced[]' "$m" >"$dir/displaced"
else
	echo "stub gh: unexpected $*" >&2
	exit 1
fi
STUB
chmod +x "$tmp/gh"

run() { # id status conclusion [then] [sha]
	printf '{"id":%s,"status":"%s","conclusion":%s,"then":%s,"sha":"%s","run_attempt":1}' \
		"$1" "$2" "$3" "${4:-[]}" "${5:-abc123}"
}
red() { run "$1" completed '"failure"' "${2:-}"; }
gone() { run "$1" completed '"cancelled"' "${2:-}"; }
ok() { run "$1" completed '"success"' "" "${2:-}"; }
busy() { run "$1" in_progress null "${2:-}"; }
always='["cancelled","cancelled","cancelled","cancelled","cancelled","cancelled"]'
fail=0
check() { # name expected-rc expected-reruns labels runs [knobs] [text-stderr-must-hold...]
	name="$1" want_rc="$2" want="$3"
	jq -n --arg labels "$4" --argjson runs "[$5]" --argjson knobs "{${6:-}}" \
		'{heads: ["abc123"], labels: ($labels | split(" ")), runs: $runs, displaced: [], fail: 0,
		  refuse: 0} + $knobs' >"$tmp/model.json"
	: >"$tmp/log"
	: >"$tmp/displaced"
	HOLD_RERUN_WAIT=6 HOLD_RERUN_SLEEP=0 PATH="$tmp:$PATH" \
		"$here/hold-rerun.sh" 1 o/r >/dev/null 2>"$tmp/err"
	rc=$?
	got="$(tr '\n' ' ' <"$tmp/log" | sed 's/ $//')"
	if [ "$rc" != "$want_rc" ] || [ "$got" != "$want" ]; then
		echo "FAIL $name: rc $rc reruns '$got', want rc $want_rc reruns '$want'" >&2
		fail=1
	fi
	if [ -s "$tmp/displaced" ]; then
		echo "FAIL $name: displaced $(tr '\n' ' ' <"$tmp/displaced")" >&2
		fail=1
	fi
	if [ "$rc" = 0 ] && ! jq -e '.heads[0] as $h | [.runs[] | select(.sha == $h)]
		| max_by(.id).conclusion == "success"' "$tmp/model.json" >/dev/null; then
		echo "FAIL $name: exit 0 but the newest run has not passed" >&2
		fail=1
	fi
	[ "$#" -gt 6 ] || return 0
	shift 6
	for text in "$@"; do
		if ! grep -qF "$text" "$tmp/err"; then
			echo "FAIL $name: stderr lacks '$text': $(cat "$tmp/err")" >&2
			fail=1
		fi
	done
}
check newest-passed 0 "" "" "$(red 11),$(gone 12),$(ok 13)"
check four-cancelled 0 "14" "" "$(gone 11),$(gone 12),$(gone 13),$(gone 14)"
check released-by-ruling 0 "11" "needs-architect architect-ruled" "$(red 11)"
check event-run-during-rerun 0 "13" "" "$(gone 11),$(gone 12),$(gone 13)" "\"event\": $(run 14 new null)"
check event-run-displaced 0 "13 14" "" "$(gone 13)" "\"event\": $(run 14 new null), \"drop\": 14"
check rerun-cancelled 0 "11 11" "" "$(gone 11 '["cancelled"]')"
check rerun-fails 1 "11" "" "$(red 11 '["failure"]')"
check list-lags 0 "11" "" "$(red 11)" '"lag": true'
check rerun-refused 0 "11 11" "" "$(gone 11)" '"refuse": 1'
check in-flight-passes 0 "" "" "$(red 11),$(busy 14)"
check in-flight-fails 0 "14" "" "$(busy 14 '["failure"]')"
check head-moves 0 "11" "" "$(gone 11),$(ok 21 def456)" '"heads": ["abc123", "def456"]'
check still-needs-architect 1 "" "needs-architect ci-failing" "$(red 11),$(ok 13)"
check still-held-by-lane 1 "" "architect-ruled held-by-lane" "$(red 11),$(ok 13)"
check near-miss-is-released 0 "11" "needs-architect-not held-by-lane-not" "$(red 11)"
check no-run-listed 3 "" "" "" "" "PR #1," abc123
check never-settles 3 "" "" "$(busy 14 '["never"]')" "" "PR #1," abc123 "run 14 "
check cancelled-every-time 3 "11 11 11" "" "$(gone 11 "$always")" "" "PR #1," abc123 "run 11 "
check reads-fail-always 2 "" "" "$(ok 11)" '"fail": 99'
check one-read-fails 0 "" "" "$(ok 11)" '"fail": 1'
check last-pass-reruns-nothing 3 "11 11" "" "$(gone 11 "$always")" '"fail": 1' "run 11 is cancelled"
check moved-head-has-no-run 3 "11" "" "$(gone 11)" '"heads": ["abc123", "def456"]' \
	"head def456: no hold run is listed yet; run helpers"

# The workflow's `run:` block, run as written against a helper that exits with a given code: 0 and
# 1 leave the job green, anything else fails it.
block="$(sed -n '/^ *rc=0$/,/^ *esac$/p' "$wf")"
mkdir "$tmp/helpers"
# shellcheck disable=SC2016 # the stub expands STUB_RC when it runs
printf '#!/bin/sh\nexit "$STUB_RC"\n' >"$tmp/helpers/hold-rerun.sh"
chmod +x "$tmp/helpers/hold-rerun.sh"
for pair in 0:0 1:0 2:1 3:1; do
	(cd "$tmp" && STUB_RC="${pair%:*}" PR_NUMBER=1 REPO=o/r GITHUB_RUN_ID=9 bash -e -c "$block" >/dev/null 2>&1)
	rc=$?
	if [ -z "$block" ] || [ "$rc" != "${pair#*:}" ]; then
		echo "FAIL workflow run block: helper exit ${pair%:*} gives $rc, want ${pair#*:}" >&2
		fail=1
	fi
done

# Structural: the workflow reacts to each release event and runs the helper with a token that can
# rerun. A grep, so it pins the strings, not the YAML's meaning; actionlint covers the syntax.
for want in "types: \[labeled, unlabeled\]" \
	"github.event.label.name == 'architect-ruled'" \
	"github.event.label.name == 'needs-architect'" \
	"github.event.label.name == 'held-by-lane'" \
	"actions: write" \
	"helpers/hold-rerun.sh"; do
	if ! grep -q "$want" "$wf"; then
		echo "FAIL workflow: architect-ruled-clears-hold.yml lacks '$want'" >&2
		fail=1
	fi
done

# The job's token can rerun checks, so every checkout in the workflow takes main's tree and keeps no
# credential: one of each line per checkout.
plain="$(grep -v '^[[:space:]]*#' "$wf")"
uses="$(printf '%s\n' "$plain" | grep -c 'uses: actions/checkout@')"
refs="$(printf '%s\n' "$plain" | grep -cE '^ +ref: main$')"
quiet="$(printf '%s\n' "$plain" | grep -cE '^ +persist-credentials: false$')"
if [ "$uses" = 0 ] || [ "$refs" != "$uses" ] || [ "$quiet" != "$uses" ]; then
	echo "FAIL workflow: architect-ruled-clears-hold.yml has $uses checkouts, $refs 'ref: main' and $quiet 'persist-credentials: false'; want equal and not 0" >&2
	fail=1
fi
[ "$fail" = 0 ] && echo "hold-rerun-selftest: ok"
exit "$fail"
