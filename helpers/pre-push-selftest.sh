#!/bin/sh
#
# Selftest: .githooks/pre-push runs no `gh` command on a checkout that has not opted in to the
# fleet tooling. Run by script/lint.
#
# Milestone 889 (the tree's gates stop depending on the fleet tooling), provisional. The hook used
# to ask GitHub two questions on every push from every clone; a stranger's push should pass or fail
# on the tree alone. This builds a throwaway repository with the real hook, stubs for script/fmt and
# script/lint (so it costs nothing), and a `gh` on PATH that records any call and fails. A push that
# changes a file goes through the whole hook, and the record must stay empty. Then the opt-in is
# set with no fleet helper in the tree, as in a clone with the fleet tooling moved out, and the hook
# must say the fleet checks did not run. helpers/pre-push-fleet-selftest.sh, run by
# script/lint-fleet, holds the fleet half, and proves the same stub sees a call when one is made.
#
# No network, and the real repository is never touched: every git command names the throwaway one.
# A passing push shows the run's `lint-time:` line and the ceiling warning on stderr.

set -eu
here="$(cd "$(dirname "$0")" && pwd)"
. "$here/live-process.sh"
hook="$here/../.githooks/pre-push"
me="pre-push-selftest"

# A hook exports GIT_DIR, and this may run under one (vendor/crate-workflows/helpers/scope-merge-base-selftest.sh has the
# 2026-10-03 incident). Clear it so every command below acts on the throwaway repository.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX GIT_COMMON_DIR GIT_OBJECT_DIRECTORY GIT_CONFIG_PARAMETERS

tmp="$(mktemp -d "${TMPDIR:-/tmp}/nife-pre-push-selftest.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
repo="$tmp/repo"
mkdir -p "$repo/script" "$repo/.githooks" "$tmp/bin"
g() { git -C "$repo" -c commit.gpgsign=false -c core.hooksPath=/dev/null "$@"; }

g init -q
g config user.name selftest
g config user.email selftest@invalid
cp "$hook" "$repo/.githooks/pre-push"
cp "$here/../.githooks/lane-owner" "$repo/.githooks/lane-owner"
for s in fmt lint; do
	printf '#!/bin/sh\nexit 0\n' >"$repo/script/$s"
	chmod +x "$repo/script/$s"
done
echo one >"$repo/file"
g add -A
g commit -q -m one
before="$(g rev-parse HEAD)"
echo two >"$repo/file"
g commit -q -am two
after="$(g rev-parse HEAD)"

# The stub records its arguments and fails, as `gh` does offline.
calls="$tmp/gh-calls"
printf '#!/bin/sh\necho "gh $*" >>"%s"\nexit 1\n' "$calls" >"$tmp/bin/gh"
chmod +x "$tmp/bin/gh"

push() {
	: >"$calls"
	(cd "$repo" && printf 'refs/heads/main %s refs/heads/main %s\n' "$after" "$before" |
		PATH="$tmp/bin:$PATH" sh .githooks/pre-push origin "file://$tmp/remote")
}

if ! push >"$tmp/out" 2>&1; then
	echo "$me: the hook refused a push with every gate stubbed to pass:" >&2
	sed 's/^/  | /' "$tmp/out" >&2
	exit 1
fi
if [ -s "$calls" ]; then
	echo "$me: without nife.fleet the hook still called gh:" >&2
	sed 's/^/  | /' "$calls" >&2
	exit 1
fi

# A passing push shows the run's lint-time line and the ceiling warning.
cat >"$repo/script/lint" <<'STUB'
#!/bin/sh
echo "lint-time: 1 s CPU against a ceiling of 2 s (50%)"
echo "warning: the --no-cargo total is near its ceiling" >&2
exit 0
STUB
chmod +x "$repo/script/lint"
mkdir -p "$tmp/lint-cache"
export NIFE_PRE_PUSH_LINT_CACHE="$tmp/lint-cache"
if ! push >"$tmp/out" 2>&1; then
	echo "$me: the hook refused a passing push whose lint printed its time line:" >&2
	sed 's/^/  | /' "$tmp/out" >&2
	unset NIFE_PRE_PUSH_LINT_CACHE
	exit 1
fi
unset NIFE_PRE_PUSH_LINT_CACHE
for line in 'lint-time: 1 s CPU against a ceiling of 2 s (50%)' \
	'warning: the --no-cargo total is near its ceiling'; do
	if ! grep -qF -- "$line" "$tmp/out"; then
		echo "$me: a passing push did not show '$line':" >&2
		sed 's/^/  | /' "$tmp/out" >&2
		exit 1
	fi
done

# The opt-in reaches the fleet half. Without its helper here the hook must say so rather than pass
# in silence, which is what a stranger's tree with the fleet tooling moved out would see.
g config nife.fleet true
push >"$tmp/out" 2>&1 || true
if ! grep -q 'nife.fleet is set but helpers/pre-push-fleet.sh is missing' "$tmp/out"; then
	echo "$me: with nife.fleet set and no fleet helper, the hook did not say the fleet checks were skipped:" >&2
	sed 's/^/  | /' "$tmp/out" >&2
	exit 1
fi

echo "pre-push selftest: no gh call without nife.fleet; the opt-in without its helper says so"
# The fleet half runs beside the text checks and is joined after them (2026-10-31). A stub helper
# answers `queued` with success and `after` as the files in $tmp/fleet say: `started` is touched
# when it begins, `exit` holds its exit status, `hold` holds seconds to wait before it ends.
mkdir -p "$repo/helpers" "$tmp/fleet"
cat >"$repo/helpers/pre-push-fleet.sh" <<'STUB'
#!/bin/sh
cat >/dev/null
[ "$1" = after ] || exit 0
: >"$FLEET_DIR/started"
sleep "$(cat "$FLEET_DIR/hold" 2>/dev/null || echo 0)"
echo "fleet stub: ran"
if [ "$(cat "$FLEET_DIR/exit" 2>/dev/null || echo 0)" != 0 ]; then
	echo "fleet stub: failed on purpose" >&2
	exit 1
fi
STUB
chmod +x "$repo/helpers/pre-push-fleet.sh"
FLEET_DIR="$tmp/fleet"
export FLEET_DIR
# The lint stub proves overlap: it waits (at most 5 s) for the fleet stub to have started, which an
# in-order hook never lets happen, and then passes or fails as $FLEET_DIR/lint says.
cat >"$repo/script/lint" <<'STUB'
#!/bin/sh
n=0
while [ ! -f "$FLEET_DIR/started" ] && [ "$n" -lt 50 ]; do sleep 0.1; n=$((n + 1)); done
[ -f "$FLEET_DIR/started" ] || { echo "lint stub: the fleet half had not started" >&2; exit 2; }
if [ -e "$FLEET_DIR/lint-sections" ]; then
	echo "==> the first section"
	echo "the first section's detail"
	echo "lint-section-time: the first section 0"
	echo "==> the failing section"
	i=0
	while [ "$i" -lt 15 ]; do
		if [ "$i" -eq 0 ]; then
			echo "lint: detail from the failing section"
		else
			echo "the failing section's detail line $i"
		fi
		i=$((i + 1))
	done
	echo "lint-section-time: the failing section 0"
	echo "==> the last section"
	echo "the last section's detail"
	echo "lint-section-time: the last section 0"
	echo "lint: 1 of 3 sections failed. Each one's own output is above its name's ==> line:"
	echo "  the failing section (exit 1)"
	exit 1
fi
if [ "$(cat "$FLEET_DIR/lint" 2>/dev/null || echo 0)" != 0 ]; then
	echo "lint stub: failed on purpose" >&2
	exit 1
fi
STUB
chmod +x "$repo/script/lint"
g add -A
g commit -q -m stubs
after="$(g rev-parse HEAD)"
reset_fleet() { rm -f "${FLEET_DIR:?}"/*; }

reset_fleet
if ! push >"$tmp/out" 2>&1; then
	echo "$me: with both halves passing the hook refused the push, or the fleet half did not start before the text checks ended:" >&2
	sed 's/^/  | /' "$tmp/out" >&2
	exit 1
fi
grep -q 'fleet stub: ran' "$tmp/out" || { echo "$me: the passing fleet half's output was dropped" >&2; exit 1; }

reset_fleet
echo 1 >"$FLEET_DIR/exit"
if push >"$tmp/out" 2>&1; then
	echo "$me: a failing fleet half did not fail the push" >&2
	exit 1
fi
grep -q 'fleet stub: failed on purpose' "$tmp/out" || { echo "$me: the failing fleet half's message was not shown" >&2; exit 1; }

reset_fleet
echo 1 >"$FLEET_DIR/lint"
echo 1 >"$FLEET_DIR/exit"
if push >"$tmp/out" 2>&1; then
	echo "$me: a failing text check did not fail the push" >&2
	exit 1
fi
grep -q 'lint stub: failed on purpose' "$tmp/out" || { echo "$me: the failing text check was not reported" >&2; exit 1; }
if grep -q 'fleet stub: failed on purpose' "$tmp/out"; then
	echo "$me: with both failing, the fleet half was reported before the text checks" >&2
	exit 1
fi

# A text-check failure does not wait out a slow fleet half.
reset_fleet
echo 1 >"$FLEET_DIR/lint"
echo 12 >"$FLEET_DIR/hold"
t0=$(date +%s)
push >"$tmp/out" 2>&1 || true
if [ $(($(date +%s) - t0)) -ge 10 ]; then
	echo "$me: a failed text check waited for the fleet half" >&2
	exit 1
fi

# A failed lint section's own output is shown, not only the run's last 15 lines: the failed
# section's detail sits above a later passing section, and the old tail cut it off.
reset_fleet
: >"$FLEET_DIR/lint-sections"
if push >"$tmp/out" 2>&1; then
	echo "$me: a failing lint section did not fail the push" >&2
	exit 1
fi
grep -q 'lint: detail from the failing section' "$tmp/out" || {
	echo "$me: the failed section's own detail line was not shown" >&2
	sed 's/^/  | /' "$tmp/out" >&2
	exit 1
}

echo "pre-push selftest: the fleet half runs beside the text checks, is joined after them, and never outlasts a text failure"


# HUP, INT and TERM each refuse the push with their own status, end both halves and leave no file.
# The launcher gives the hook the default INT, which a background job of this shell would ignore,
# and the default HUP, which a caller run under nohup would hand down as ignored: an ignored signal
# stays ignored through exec and cannot be trapped, so the hook would survive the HUP it must refuse.
# The bounds below are not a speed test: a hook that ignores the signal waits out its halves, which
# sleep 300 s, so any bound well under that tells a live hook from a dead one. 120 s is generous
# enough that a host at a load average of 64 does not turn it red (a hook that did end takes
# milliseconds on an idle host, and the loop returns the moment it does).
for half in "$repo/script/lint" "$repo/helpers/pre-push-fleet.sh"; do
	cat >"$half" <<'STUB'
#!/bin/sh
cat >/dev/null
[ "$1" != queued ] || exit 0
echo $$ >"$FLEET_DIR/pid.$(basename "$0")"
exec sleep 300
STUB
done
printf 'refs/heads/main %s refs/heads/main %s\n' "$after" "$before" >"$tmp/refs"
for want in HUP:129 INT:130 TERM:143; do
	signal=${want%:*}
	reset_fleet
	rm -rf "$tmp/tmp"
	mkdir "$tmp/tmp"
	(cd "$repo" && PATH="$tmp/bin:$PATH" TMPDIR="$tmp/tmp" exec python3 -c 'import os, signal, sys
signal.signal(signal.SIGINT, signal.SIG_DFL)
signal.signal(signal.SIGHUP, signal.SIG_DFL)
os.execvp("sh", ["sh", ".githooks/pre-push", "origin", sys.argv[1]])' "file://$tmp/remote") \
		<"$tmp/refs" >"$tmp/out" 2>&1 &
	pid=$!
	tries=0
	until [ -s "$FLEET_DIR/pid.lint" ] && [ -s "$FLEET_DIR/pid.pre-push-fleet.sh" ]; do
		tries=$((tries + 1))
		[ "$tries" -lt 1200 ] || { echo "$me: the $signal fixture never started both halves" >&2; exit 1; }
		sleep 0.1
	done
	kill -"$signal" "$pid"
	tries=0
	while kill -0 "$pid" 2>/dev/null && [ "$tries" -lt 1200 ]; do
		sleep 0.1
		tries=$((tries + 1))
	done
	ended=1
	if kill -0 "$pid" 2>/dev/null; then
		ended=
		kill -KILL "$pid"
	fi
	status=0
	wait "$pid" 2>/dev/null || status=$?
	left=
	for half in "$(cat "$FLEET_DIR/pid.lint")" "$(cat "$FLEET_DIR/pid.pre-push-fleet.sh")"; do
		if process_is_live_after 5 "$half"; then
			left="$left $half"
			kill -KILL "$half"
		fi
	done
	[ -n "$ended" ] || { echo "$me: a $signal did not end the hook within 120 s" >&2; exit 1; }
	[ "$status" -eq "${want#*:}" ] || { echo "$me: a $signal ended the hook with $status, not ${want#*:}" >&2; exit 1; }
	[ -z "$left" ] || { echo "$me: a $signal left a half running" >&2; exit 1; }
	[ -z "$(ls "$tmp/tmp")" ] || { echo "$me: a $signal left $(ls "$tmp/tmp")" >&2; exit 1; }
done

echo "pre-push selftest: HUP, INT and TERM refuse the push, end both halves and leave no file"
