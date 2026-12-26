#!/bin/sh
#
# helpers/cadence-check-selftest.sh: prove script/cadence-check asks each scheduled workflow for its
# own run history, and that a failed ask leaves stdout empty for helpers/trunk-health.sh.
#
#     helpers/cadence-check-selftest.sh
#
# What it proves, against a scratch tree holding a copy of script/cadence-check, a stub gh and JSON
# fixtures in GitHub's API shape, with no network and no token:
#
#   1. All five non-excluded workflows in the API listing read correctly, including a workflow
#      whose last success was 10 days ago with 100 failures since, and both DEAD classes count
#      the failures beside them; a failure older than the last success is not counted, and a
#      workflow file the listing omits reads `no scheduled runs`.
#   2. One workflows-list call, one success call per listed scheduled workflow, a newest-100 runs
#      call only for the DEAD ones, and no global actions/runs call or excluded workflow named.
#   3. A failure on a later workflow, or on a DEAD workflow's own runs call, exits 2 with empty
#      stdout although earlier rows were DEAD.
#   4. Removing the DEAD workflows gives exit 0 and a clean summary with no newest-100 call.
#   5. FAKE_GH_FAIL exits 2 with empty stdout.
#   6. A kernel-census failure exits 2 with empty stdout although three workflows are DEAD.
#
# script/lint runs this selftest, and helpers/under-each-sh.sh runs it under dash and bash.
#
# Name: provisional. Minted 2026-12-25 (UTC) by the cadence-check-per-workflow lane.
# `cadence-check` names the script under test, and `-selftest` is the suffix this directory already
# uses. calef has not ruled on it.

set -e
here="$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"
script="$here/script/cadence-check"
[ -f "$script" ] || { echo "cadence-check-selftest: script/cadence-check is missing" >&2; exit 1; }

dir="$(mktemp -d "${TMPDIR:-/tmp}/cadence-check-selftest.XXXXXX")"
trap 'rm -rf "$dir"' EXIT
fail() { echo "cadence-check-selftest: $1" >&2; exit 1; }

mkdir -p "$dir/script" "$dir/helpers" "$dir/bin" "$dir/fixtures" "$dir/.github/workflows"
cp "$script" "$dir/script/cadence-check"

# Timestamps relative to UTC now, from BSD date or GNU date, as script/cadence-check's cutoff does.
ago() {
	if date -u -v-"$1"d +%Y-%m-%dT%H:%M:%SZ >/dev/null 2>&1; then
		date -u -v-"$1"d +%Y-%m-%dT%H:%M:%SZ
	else
		date -u -d "$1 days ago" +%Y-%m-%dT%H:%M:%SZ
	fi
}
d1=$(ago 1)
d2=$(ago 2)
d3=$(ago 3)
d6=$(ago 6)
d9=$(ago 9)
d10=$(ago 10)
d20=$(ago 20)
d25=$(ago 25)
d60=$(ago 60)
d120=$(ago 120)

write_wf() { # <file name>
	printf "on:\n  schedule:\n    - cron: '0 0 * * 1'\n" >"$dir/.github/workflows/$1"
}
for wf in weekly-live.yml weekly-dead.yml hourly-recent-success.yml never-succeeded.yml young.yml \
	unlisted.yml merge-drain.yml trunk-health.yml; do
	write_wf "$wf"
done

# The census stub exits 0 with no output, or exits $FAKE_CENSUS_EXIT when it is set.
cat >"$dir/helpers/mutation_kernel_census.py" <<'EOF'
import os
import sys

sys.exit(int(os.environ.get("FAKE_CENSUS_EXIT") or 0))
EOF

# Fixtures in GitHub's API shape.
{
	printf '{"workflows":['
	sep=""
	for wf in weekly-live.yml weekly-dead.yml hourly-recent-success.yml never-succeeded.yml \
		young.yml merge-drain.yml trunk-health.yml; do
		case "$wf" in
		never-succeeded.yml) born="$d60" ;;
		young.yml) born="$d2" ;;
		*) born="$d120" ;;
		esac
		printf '%s{"path":".github/workflows/%s","created_at":"%s"}' "$sep" "$wf" "$born"
		sep=","
	done
	printf ']}\n'
} >"$dir/fixtures/workflows.json"

success() { # <workflow> <timestamp>
	printf '{"workflow_runs":[{"conclusion":"success","created_at":"%s"}]}\n' "$2" \
		>"$dir/fixtures/success-$1.json"
}
empty_success() { # <workflow>
	printf '{"workflow_runs":[]}\n' >"$dir/fixtures/success-$1.json"
}
run_row() { # <conclusion> <timestamp>
	printf '{"conclusion":"%s","created_at":"%s"}' "$1" "$2"
}

success weekly-live.yml "$d3"
success weekly-dead.yml "$d20"
success hourly-recent-success.yml "$d10"
empty_success never-succeeded.yml
empty_success young.yml

printf '{"workflow_runs":[%s,%s,%s]}\n' \
	"$(run_row failure "$d2")" "$(run_row failure "$d9")" "$(run_row failure "$d25")" \
	>"$dir/fixtures/runs-weekly-dead.yml.json"
printf '{"workflow_runs":[%s,%s,%s]}\n' \
	"$(run_row failure "$d2")" "$(run_row failure "$d6")" "$(run_row failure "$d10")" \
	>"$dir/fixtures/runs-never-succeeded.yml.json"
{
	printf '{"workflow_runs":['
	i=0
	while [ "$i" -lt 100 ]; do
		[ "$i" -eq 0 ] || printf ','
		printf '%s' "$(run_row failure "$d1")"
		i=$((i + 1))
	done
	printf ']}\n'
} >"$dir/fixtures/runs-hourly-recent-success.yml.json"
printf '{"workflow_runs":[%s]}\n' "$(run_row success "$d3")" \
	>"$dir/fixtures/runs-weekly-live.yml.json"
printf '{"workflow_runs":[]}\n' >"$dir/fixtures/runs-young.yml.json"

# Stub gh: logs every call, answers only the cadence-check URLs from the fixtures, and runs the
# script's own --jq expression with real jq. Every other URL, including a global actions/runs call,
# exits 2 loudly.
cat >"$dir/bin/gh" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >>"$FAKE_GH_LOG"
if [ -n "${FAKE_GH_FAIL:-}" ]; then
	echo "gh: API rate limit exceeded" >&2
	exit 1
fi
url=""
expr=""
prev=""
for a in "$@"; do
	[ "$prev" = "api" ] && url="$a"
	[ "$prev" = "--jq" ] && expr="$a"
	prev="$a"
done
if [ -n "${FAKE_GH_FAIL_ON:-}" ]; then
	case "$url" in
	*"$FAKE_GH_FAIL_ON"*)
		echo "stub gh: forced failure on $url" >&2
		exit 1
		;;
	esac
fi
base="repos/nifeos/nife/actions/workflows"
S="$FAKE_GH_FIXTURES"
case "$url" in
"$base?per_page=100")
	file="$S/workflows.json"
	;;
"$base"/*"/runs?event=schedule&status=success&per_page=1")
	wf="${url#"$base"/}"
	wf="${wf%%/*}"
	file="$S/success-$wf.json"
	;;
"$base"/*"/runs?event=schedule&per_page=100")
	wf="${url#"$base"/}"
	wf="${wf%%/*}"
	file="$S/runs-$wf.json"
	;;
*)
	echo "stub gh: unexpected URL: $url" >&2
	exit 2
	;;
esac
if [ -n "$expr" ]; then
	jq -r "$expr" "$file"
else
	cat "$file"
fi
EOF
chmod +x "$dir/bin/gh"

log="$dir/gh.log"
fail=""
fail_on=""
census_exit=""
run() { # <output file> [script args...]; status in $st
	out="$1"
	shift
	st=0
	FAKE_GH_LOG="$log" \
		FAKE_GH_FIXTURES="$dir/fixtures" \
		FAKE_GH_FAIL="$fail" \
		FAKE_GH_FAIL_ON="$fail_on" \
		FAKE_CENSUS_EXIT="$census_exit" \
		PATH="$dir/bin:$PATH" \
		sh "$dir/script/cadence-check" "$@" >"$out" 2>"$dir/stderr" || st=$?
}
fresh_log() { : >"$log"; }
calls() { # <fixed string> -> count in log
	grep -F -c -- "$1" "$log" || true
}

row() { printf '%-32s %-24s %s' "$1" "$2" "$3"; }

# 1. All workflows present, default threshold, not --quiet.
fresh_log
run "$dir/out"
[ "$st" = 1 ] || fail "default run exited $st, wanted 1 (stderr: $(cat "$dir/stderr"))"
{
	printf '%s\n' "$(row "cadence" "last result" "verdict")"
	printf '%s\n' "$(row "hourly-recent-success" "$d10" "live")"
	printf '%s\n' "$(row "never-succeeded" "never" "DEAD: never succeeded; 3 failed runs since ${d10%T*}")"
	printf '%s\n' "$(row "unlisted" "never" "DEAD: never succeeded; no scheduled runs")"
	printf '%s\n' "$(row "weekly-dead" "$d20" "DEAD: last success ${d20%T*}, 2 failed since")"
	printf '%s\n' "$(row "weekly-live" "$d3" "live")"
	printf '%s\n' "$(row "young" "never" "too young to have fired")"
	printf '%s\n' "$(row "kernel-census-rotation" "-" "live")"
	printf '\n'
	printf '%s\n' "3 cadence(s) have produced no result. Nobody is assigned to this."
} >"$dir/expected"
if ! diff -u "$dir/expected" "$dir/out"; then
	fail "the default run printed the wrong rows (diff above)"
fi

# 2. The call log of that run.
[ "$(calls 'actions/workflows?per_page=100')" = 1 ] \
	|| fail "wanted one workflows-list call, got $(calls 'actions/workflows?per_page=100')"
for wf in weekly-live.yml weekly-dead.yml hourly-recent-success.yml never-succeeded.yml young.yml; do
	n=$(calls "actions/workflows/$wf/runs?event=schedule&status=success&per_page=1")
	[ "$n" = 1 ] || fail "wanted one success call for $wf, got $n"
done
for wf in weekly-dead.yml never-succeeded.yml; do
	n=$(calls "actions/workflows/$wf/runs?event=schedule&per_page=100")
	[ "$n" = 1 ] || fail "wanted one newest-100 runs call for $wf, got $n"
done
for wf in hourly-recent-success.yml weekly-live.yml young.yml; do
	n=$(calls "actions/workflows/$wf/runs?event=schedule&per_page=100")
	[ "$n" = 0 ] || fail "wanted no newest-100 runs call for $wf, got $n"
done
for bad in 'actions/runs?' merge-drain.yml trunk-health.yml unlisted.yml; do
	n=$(calls "$bad")
	[ "$n" = 0 ] || fail "wanted no call naming $bad, got $n"
done

# 3. A later workflow's failure, and a DEAD workflow's own runs call, exit 2 with empty stdout.
fail_on="weekly-live.yml"
fresh_log
run "$dir/out" --quiet
fail_on=""
[ "$st" = 2 ] || fail "a failure on weekly-live.yml exited $st, wanted 2"
[ ! -s "$dir/out" ] || fail "a failure on weekly-live.yml printed stdout: $(cat "$dir/out")"
fail_on='weekly-dead.yml/runs?event=schedule&per_page=100'
fresh_log
run "$dir/out" --quiet
fail_on=""
[ "$st" = 2 ] || fail "a failure on weekly-dead.yml's runs call exited $st, wanted 2"
[ ! -s "$dir/out" ] || fail "a failure on weekly-dead.yml's runs call printed stdout: $(cat "$dir/out")"

# 4. Remove the DEAD workflows: clean exit, no DEAD row, no newest-100 runs call.
rm "$dir/.github/workflows/weekly-dead.yml" "$dir/.github/workflows/never-succeeded.yml" \
	"$dir/.github/workflows/unlisted.yml"
fresh_log
run "$dir/out"
[ "$st" = 0 ] || fail "the clean run exited $st, wanted 0 (stderr: $(cat "$dir/stderr"))"
grep -F -x -q "every scheduled workflow has produced a result within the last 15 days." "$dir/out" \
	|| fail "the clean run did not print the every-workflow summary line"
if grep -q 'DEAD:' "$dir/out"; then
	fail "the clean run printed a DEAD row"
fi
[ "$(calls 'runs?event=schedule&per_page=100')" = 0 ] \
	|| fail "the clean run made a newest-100 runs call"
write_wf weekly-dead.yml
write_wf never-succeeded.yml
write_wf unlisted.yml

# 5. A global gh failure exits 2 with empty stdout.
fail="1"
fresh_log
run "$dir/out"
fail=""
[ "$st" = 2 ] || fail "FAKE_GH_FAIL exited $st, wanted 2"
[ ! -s "$dir/out" ] || fail "FAKE_GH_FAIL printed stdout: $(cat "$dir/out")"

# 6. A kernel-census failure exits 2 with empty stdout although three workflows are DEAD.
census_exit="2"
fresh_log
run "$dir/out" --quiet
census_exit=""
[ "$st" = 2 ] || fail "FAKE_CENSUS_EXIT=2 exited $st, wanted 2"
[ ! -s "$dir/out" ] || fail "FAKE_CENSUS_EXIT=2 printed stdout: $(cat "$dir/out")"

echo "cadence-check-selftest: ok"
