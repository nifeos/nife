#!/bin/sh
#
# helpers/live-process-selftest.sh: prove that a process which has exited and waits to be reaped is
# not one left running. script/lint runs it.

set -eu
here="$(cd "$(dirname "$0")" && pwd)"
. "$here/live-process.sh"
work="$(mktemp -d "${TMPDIR:-/tmp}/live-process-selftest.XXXXXX")"
pids=""
trap 'kill -9 $pids 2>/dev/null || :; rm -rf "$work"' EXIT
fail() { echo "live-process-selftest: $*" >&2; exit 1; }

# A running process is live.
sleep 300 &
running=$!
pids="$pids $running"
process_is_live "$running" || fail "a running process is not live"

# A stopped process has not exited, so it is live too.
kill -STOP "$running"
tries=0
until ps -o stat= -p "$running" 2>/dev/null | grep -q '^T'; do
    tries=$((tries + 1))
    [ "$tries" -lt 100 ] || fail "the stopped process never showed state T"
    sleep 0.1
done
process_is_live "$running" || fail "a stopped process is not live"
kill -9 "$running"
wait "$running" 2>/dev/null || :

# One that has exited and been reaped is not live.
if process_is_live "$running"; then fail "a reaped process is live"; fi

# One that has exited and not been reaped is not live either.
python3 -c 'import subprocess, sys, time; p = subprocess.Popen(["sh", "-c", "exit 0"]); print(p.pid, flush=True); time.sleep(300)' >"$work/zombie" &
holder=$!
pids="$pids $holder"
tries=0
until [ -s "$work/zombie" ]; do
    tries=$((tries + 1))
    [ "$tries" -lt 100 ] || fail "the zombie fixture never named a pid"
    sleep 0.1
done
zombie="$(cat "$work/zombie")"
tries=0
until ps -o stat= -p "$zombie" 2>/dev/null | grep -q '^Z'; do
    tries=$((tries + 1))
    [ "$tries" -lt 100 ] || fail "the unreaped child never showed state Z"
    sleep 0.1
done
if process_is_live "$zombie"; then fail "a zombie is live"; fi
kill -9 "$holder"
wait "$holder" 2>/dev/null || :

# The bounded wait gives up on only one that has ended.
sh -c 'sleep 1' &
short=$!
pids="$pids $short"
if process_is_live_after 5 "$short"; then fail "a process that ends within the bound is still live after it"; fi
wait "$short" || :

# The bounded wait holds out for the whole bound, and no longer, for one that has not ended.
sleep 300 &
long=$!
pids="$pids $long"
before=$(date +%s)
process_is_live_after 1 "$long" || fail "a process that outlives the bound is not live after it"
elapsed=$(($(date +%s) - before))
{ [ "$elapsed" -ge 1 ] && [ "$elapsed" -lt 10 ]; } || fail "the bound of 1 s took $elapsed s"
kill -9 "$long"
wait "$long" 2>/dev/null || :

# A `ps` that fails, having printed a table, is a failure to tell, not "no process": the status is
# the only way to see it, since the table it printed names the pid.
mkdir "$work/bin"
printf '#!/bin/sh\necho "1 Ss"\nexit 1\n' >"$work/bin/ps"
chmod +x "$work/bin/ps"
status=0
(PATH="$work/bin:$PATH"; process_is_live $$) 2>"$work/err" || status=$?
[ "$status" -eq 2 ] || fail "a failed ps gave status $status, not 2"
grep -q 'ps -A -o pid= -o stat= failed' "$work/err" || fail "a failed ps was not named: $(cat "$work/err")"

# A `ps` that prints nothing is the same failure to tell.
printf '#!/bin/sh\nexit 0\n' >"$work/bin/ps"
chmod +x "$work/bin/ps"
status=0
(PATH="$work/bin:$PATH"; process_is_live $$) 2>"$work/err" || status=$?
[ "$status" -eq 2 ] || fail "an empty ps gave status $status, not 2"
grep -q 'ps -A -o pid= -o stat= failed' "$work/err" || fail "an empty ps was not named: $(cat "$work/err")"

echo "live-process-selftest: ok"
