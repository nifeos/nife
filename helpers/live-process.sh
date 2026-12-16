# shellcheck shell=sh
# helpers/live-process.sh: tell a process that is running from one that has exited. Sourced, not run.
#
#     . helpers/live-process.sh
#     process_is_live PID
#     process_is_live_after SECONDS PID
#
# `kill -0` succeeds on a zombie, a process that has exited and waits for its parent to reap it. A
# selftest asking whether a process it signaled is still running must not count one: once the
# process's own parent has died, its parent is the nearest subreaper, which may reap late
# (`script/opencode_junior` in nifeos/agent_workflow reaps only when its junior ends; nifeos/nife#4886).
# A zombie holds no memory and runs no code.
#
# Callers: helpers/continuous-fuzz-selftest.sh, helpers/lint-sections-selftest.sh,
# helpers/preflight-arm-check-selftest.sh, helpers/pre-push-fleet-selftest.sh,
# helpers/pre-push-selftest.sh and helpers/qemu-bounded-selftest.sh.
# helpers/live-process-selftest.sh holds it.
#
# BUGS: a pid the system reuses between the signal and the question reads as live. Neither function
# can tell; the bounded wait makes the window seconds, not the run.
#
# Name: provisional, minted 2026-12-13 (UTC) by lane/selftest-zombie-leaks, for the file and its functions.

# process_is_live PID: 0 when PID names a process that has not exited, 1 when no process has that
# pid or it is a zombie. One `ps` reads the whole table, so a failed `ps` cannot read as "no process":
# it ends the calling shell with status 2 and says why.
process_is_live() {
    if ! process_is_live_table="$(ps -A -o pid= -o stat=)" || [ -z "$process_is_live_table" ]; then
        echo "live-process.sh: ps -A -o pid= -o stat= failed or printed nothing, so whether process $1 is running cannot be told" >&2
        exit 2
    fi
    printf '%s\n' "$process_is_live_table" | awk -v pid="$1" '$1 == pid && $2 !~ /^Z/ { found = 1 } END { exit !found }'
}

# process_is_live_after SECONDS PID: wait until SECONDS (whole seconds) have passed, by the clock,
# for PID to stop being live, polling every 0.1 s. 0 when it is still live at the deadline, 1 as soon
# as it is not.
process_is_live_after() {
    process_is_live_after_end=$(($(date +%s) + $1))
    while process_is_live "$2"; do
        [ "$(date +%s)" -le "$process_is_live_after_end" ] || return 0
        sleep 0.1
    done
    return 1
}
