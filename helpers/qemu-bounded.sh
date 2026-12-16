#!/bin/sh
#
# Run a command with a hard time limit, and actually kill it.
#
#     helpers/qemu-bounded.sh 10 qemu-system-aarch64 -machine virt ...
#     helpers/qemu-bounded.sh --pidfile <scratch>/qemu.pids 10 qemu-system-aarch64 ...
#     helpers/qemu-bounded.sh --stop <scratch>/qemu.pids
#
# # Why this exists
#
# The obvious trick, `perl -e 'alarm N; exec @ARGV' <cmd>`, **does not work on QEMU.**
# QEMU installs its own SIGALRM handler (it uses timers internally), so the alarm is
# swallowed and the process runs forever.
#
# We found this out the hard way: eleven abandoned QEMU processes accumulated over a day
# of development, burning a combined 729% CPU, the oldest with almost eight hours of CPU
# time on it. Every "bounded" run had leaked.
#
# QEMU *does* honor SIGTERM, so that's what we use: start the child, start a killer in
# the background, and make sure the killer dies with us.
#
# Note the stdin plumbing on the child: a backgrounded command's stdin is otherwise redirected to
# /dev/null by the shell (POSIX), which silently breaks piping input to QEMU's serial port.
# We found that the hard way trying to drive the milestone-10 shell from a pipe.
#
# **It goes through fd 3, because `<&0` only works in bash.** POSIX assigns /dev/null to an
# asynchronous list's stdin *before* its explicit redirections, so under a literal shell `<&0`
# duplicates /dev/null onto itself. bash (macOS's /bin/sh) special-cases an explicit stdin
# redirection and skips the /dev/null; dash (Debian and Ubuntu's /bin/sh, so every CI runner) does
# not. So on patagonia keystrokes reached QEMU and in CI they never did: `cargo xtask uefi-boot`
# typed `echo typed on the wire` at a prompt that was on the screen and got no echo, twice in a row
# on 2026-09-19 (pull request #985), while passing every local run. Checked directly with macOS's
# own /bin/dash: `printf 'hi\n' | dash -c 'cat <&0 & wait'` prints nothing, and the same through a
# saved descriptor, `exec 3<&0; cat <&3 3<&- & wait`, prints `hi`. The descriptor is saved before
# the list is backgrounded, so the /dev/null assignment cannot reach it, and closed in the child so
# QEMU does not inherit a stray fd.
#
# # The bound is not the only way this script's job ends (milestone 226)
#
# The original killer slept for the whole bound and then fired. That bounds a run which is
# *allowed to finish*; it does nothing about a run whose wrapper is killed. When a session
# dies, or a harness is killed with `pkill -f`, or somebody hits Ctrl-C, the wrapper goes
# and **QEMU is inherited by pid 1 and runs forever**. It then holds the write lock on a
# disk image, and the *next* run fails with QEMU's `Failed to get "write" lock`, which names
# a file and nothing about the process holding it. Milestone 127's EL2 lane lost time to
# that twice in one session before recognizing the shape.
#
# So the killer now has two reasons to fire, and they are the two ways this run can be over:
#
# 1. **The bound expired.** The original job, unchanged in effect.
# 2. **The wrapper is gone.** The killer polls `kill -0` on the wrapper's pid once a second
#    and kills the child as soon as that fails. This is what covers a SIGKILLed wrapper, a
#    dead session, and a closed terminal, none of which run any trap anywhere.
#
# and it also fires on its own death:
#
# 3. **The killer itself was signaled** (SIGTERM or SIGHUP, which is what `pkill -f
#    qemu-bounded` and a hangup send). Its trap kills the child on the way out, so the one
#    process that knows the child's pid never takes that knowledge with it.
#
# **SIGINT is deliberately not in that trap list**, because listing it would be a lie: a
# shell puts an asynchronous subshell's SIGINT to ignore before the subshell can trap it,
# so the trap would never run. Ctrl-C is covered anyway, and better: the wrapper dies of it,
# the killer survives it, and reason 2 fires within a second.
#
# The parent traps too, which is not redundant with reason 2. It makes the ordinary Ctrl-C
# and `kill` cases immediate instead of costing up to a second, and it is the only path that
# can also stand the killer down rather than leaving it to notice.
#
# # What a run stops, and what it never touches
#
# A run stops the processes it started and nothing else, and it stops them from a record it keeps
# rather than from a search of the process table. The record is a PID file: one `PID START` line
# for the child and for every process this run finds beneath it, written before the first signal.
# Its path is `--pidfile`, else `$QEMU_BOUNDED_PIDFILE`, else
# `${TMPDIR:-/tmp}/qemu-bounded.<pid>.pid`, where `<pid>` is this wrapper's own pid, the one a
# caller's `$!` names. A run that ends by itself removes its record; one that is signaled leaves
# it, which is exactly when the next reader needs it.
#
#     helpers/qemu-bounded.sh --stop <scratch>/qemu.pids
#
# stops such a run from another shell: TERM to each recorded process, two seconds, KILL to what is
# left. That is how a lane cleans up a run whose wrapper it has lost, including the case a SIGKILL
# to the wrapper and the killer leaves behind, which nothing else in this script can reach. A run
# refuses to start at all when it cannot write its record, so it can never be a run with nothing
# to stop it with.
#
# **A recorded pid is a candidate only while its start time still matches.** Both Linux and macOS
# reuse pids, and a record outlives the run that wrote it, so the stop compares `ps -o lstart=`
# with the stamp the record holds and leaves alone a pid that now names some other process. A
# process this run did not start is therefore never a candidate rather than a refused one: the
# stop has no spelling that can name it, and no name or pattern is involved at all. The `pkill -P`
# this script used to run after standing the killer down, for a `sleep` the killer could leave
# behind, is gone; both of the killer's traps already end that `sleep` by the pid they took for it.
#
# # BUGS
#
# **The wrapper exits on TERM without waiting for its child.** Its trap sends TERM down the
# child's tree and exits 143 at once, so a caller that waits on the wrapper (the continuous fuzz
# supervisor's stop) can see it end while a build that is slow to die is still running, orphaned for
# up to its own shutdown time. Under systemd the control group's stop covers the gap. Waiting for the
# child here, with a bound and a KILL after it, would close it; every caller's stop time would then
# include the child's.
#
# **A SIGKILL to the killer defeats all of it, and nothing on macOS can fix that.** SIGKILL
# is not trappable, and macOS has no `prctl(PR_SET_PDEATHSIG)`, so a supervisor that is shot
# in the head cannot hand off. `kill -9` on a whole process group is the realistic way to hit
# this. That case is what the lock diagnostic below is for: it cannot prevent the orphan, but
# it makes the next run say who is holding the image instead of naming a file.
#
# **The parent-alive poll can be fooled by pid reuse.** If the wrapper dies abnormally and its
# pid is reused within the bound, the killer waits out the full bound instead of firing early,
# which is exactly the old behavior and never worse than it. It cannot go the other way: a
# live wrapper's pid is not reused.
#
# **The poll costs a `sleep` and a `kill -0` per second**, so a very long bound spends a few
# hundred system_calls. That is not measurable next to an emulator.
#
# **A record stops only what it names, so a process that left the tree before it was recorded is
# reported and left running.** That is the trade the rule asks for: an unrecorded process may be
# another lane's or a person's, and a wrong kill costs somebody else's work while a missed one
# costs a rerun. `--stop` says how many it stopped, and a record with nothing live says so.
#
# **A pid whose start time `ps` cannot read is never recorded, so it is never stopped.** `lstart`
# is in POSIX `ps` and in the `ps` of both target systems, so this needs a `ps` that is neither;
# on such a machine the run stops nothing and says nothing, which is the strict failure rather
# than the broad one.
#
# **The lock diagnostic only inspects arguments that look like disk images** (`*.img`,
# `*.qcow2`, `*.raw`, and any `file=` field of a comma-separated option), and only reports
# holders that have the file open for **writing**. A lock held on something named differently is
# not reported, and neither is a reader, which is deliberate: the message is about a write lock,
# and reporting readers made it fire on every green `script/test` that overlapped another lane,
# because the three legs share one read-only OVMF firmware file.

set -e

# The record: see "What a run stops, and what it never touches". A run names the file it writes,
# `--stop` names the file it reads, and both default to this wrapper's own pid.
RECORD="${QEMU_BOUNDED_PIDFILE:-${TMPDIR:-/tmp}/qemu-bounded.$$.pid}"
STOP=
case "${1:-}" in
    --stop)
        STOP="${2:?qemu-bounded.sh: --stop needs the record a run wrote}"
        RECORD="$STOP"
        shift 2
        ;;
    --pidfile)
        RECORD="${2:?qemu-bounded.sh: --pidfile needs a path}"
        shift 2
        ;;
esac

if [ -z "$STOP" ] && [ ! -d "$(dirname "$RECORD")" ]; then
    echo "qemu-bounded.sh: $RECORD names a directory that does not exist" >&2
    exit 2
fi

# The start stamp of a pid, or nothing when no process has that pid. This is what ties a record
# line to one process: a reused pid has a later stamp, so it is not the process that was recorded.
start_stamp() {
    ps -o lstart= -p "$1" 2>/dev/null | sed 's/^[[:space:]]*//; s/[[:space:]]*$//'
}

# record_pid PID: add PID and its start stamp to the record, once. A pid whose stamp cannot be
# read is not recorded, which is the strict failure: better a process left running than a signal
# to whatever reused its pid.
record_pid() {
    [ -n "$1" ] || return 0
    stamp="$(start_stamp "$1")"
    [ -n "$stamp" ] || return 0
    if [ -f "$RECORD" ] && grep -q "^$1 " "$RECORD" 2>/dev/null; then
        return 0
    fi
    printf '%s %s\n' "$1" "$stamp" >> "$RECORD"
}

# recorded_pids: one pid per line, for each record line whose process still carries its stamp.
recorded_pids() {
    [ -f "$RECORD" ] || return 0
    while read -r pid stamp; do
        [ -n "$pid" ] || continue
        if [ "$(start_stamp "$pid")" = "$stamp" ]; then
            printf '%s\n' "$pid"
        fi
    done < "$RECORD"
}

# record_tree ROOT: record ROOT and everything beneath it before any of them is signaled, since a
# killed parent re-parents its children and `pgrep -P` then cannot find them.
record_tree() {
    # shellcheck disable=SC2046,SC2086 # a list of pids, split on purpose
    for p in $(descendants "$1") "$1"; do
        record_pid "$p"
    done
}

# stop_recorded SIGNAL: send SIGNAL to each recorded process that is still the one recorded. An
# empty list is not an error, which is what makes a run that started nothing stop nothing.
stop_recorded() {
    pids="$(recorded_pids | tr '\n' ' ')"
    [ -n "$pids" ] || return 0
    # shellcheck disable=SC2086 # a list of pids, split on purpose
    kill -"$1" $pids 2>/dev/null || true
}

# stop_and_report: the whole stop, TERM then KILL, for `--stop` and for the bound.
stop_and_report() {
    count="$(recorded_pids | wc -l | tr -d ' ')"
    if [ "$count" -eq 0 ]; then
        echo "qemu-bounded.sh: $RECORD records no live process of its run; nothing stopped." >&2
        return 0
    fi
    stop_recorded TERM
    sleep 2
    stop_recorded KILL
    echo "qemu-bounded.sh: stopped $count process(es) recorded in $RECORD." >&2
}

if [ -n "$STOP" ]; then
    stop_and_report
    rm -f "$RECORD"
    exit 0
fi

# A run proves its scope from its record, so a record it cannot write is a refusal before the
# child exists. Without this the run would start a child and then have nothing to stop it with.
if ! printf '' > "$RECORD" 2>/dev/null; then
    echo "qemu-bounded.sh: cannot write the record $RECORD" >&2
    exit 2
fi

SECONDS_LIMIT="$1"
shift

# Report who has a disk image open. Called only after a failure, so the happy path pays
# nothing for it, and it prints nothing at all when there is nothing to say.
#
# This exists because QEMU's own message for the case names the file and not the holder,
# and `lsof` answers the real question in one call. It reports rather than kills: a process
# holding the image may be another lane's gate in flight, and the only process this run may stop
# is one its own record names (a maintainer killed a lane's mid-suite emulator by deciding a QEMU
# was a leak on 2026-08-15; the record is what makes that decision unnecessary).
report_lock_holders() {
    command -v lsof >/dev/null 2>&1 || return 0
    for arg in "$@"; do
        # `-drive if=none,file=x.img,format=raw` hides the path in one field of one argument.
        rest="$arg"
        while [ -n "$rest" ]; do
            field="${rest%%,*}"
            case "$rest" in
                *,*) rest="${rest#*,}" ;;
                *) rest="" ;;
            esac
            case "$field" in
                file=*) path="${field#file=}" ;;
                *.img | *.qcow2 | *.raw) path="$field" ;;
                *) continue ;;
            esac
            [ -f "$path" ] || continue
            # Only holders with the file open for **writing**, which is what the lock is about.
            # Reporting every reader cries wolf on a green run: `script/test`'s three legs share
            # one read-only OVMF firmware file, so a run that overlaps another lane's found a
            # second QEMU on it every time, said so, and was wrong to. `lsof -F` is the machine
            # readable form: `p<pid>` starts a process, `a<mode>` gives the access mode of the
            # descriptor before it, and `u` or `w` there means somebody can write.
            holders="$(lsof -Fpfa -- "$path" 2>/dev/null |
                awk '/^p/ { pid = substr($0, 2) } /^a/ { if (substr($0, 2) ~ /[wu]/) print pid }' |
                sort -u | tr '\n' ' ')"
            [ -n "$holders" ] || continue
            echo "qemu-bounded.sh: $path is still open by another process:" >&2
            for h in $holders; do
                echo "qemu-bounded.sh:   $(ps -o pid=,ppid=,lstart=,comm= -p "$h" 2>/dev/null)" >&2
            done
            echo "qemu-bounded.sh: if the command above failed with 'Failed to get \"write\" lock', that is why." >&2
            echo "qemu-bounded.sh: a holder this run did not start is not this run's to stop; read its pid," >&2
            echo "qemu-bounded.sh: parent and owner above and report it, or stop it from the record of the" >&2
            echo "qemu-bounded.sh: run that started it, never by name." >&2
        done
    done
}

# The child and everything beneath it, leaves included. Signaling only `$CHILD` bounds the process
# this script started, and that is QEMU only when the command execs it. `cargo xtask shell` is
# cargo, then xtask, then the runner that execs QEMU; `helpers/qemu-runner-x86_64.sh` is a shell
# with QEMU beneath it. In both, a TERM to the child alone ends the child and leaves QEMU running
# under pid 1 (found 2026-09-24: three bounded `cargo xtask shell` runs in a row, three orphans).
# So the list is taken before anything is signaled, because a killed parent re-parents its
# children to pid 1 and `pgrep -P` then cannot find them. `echo` before recursing, not after:
# the loop variable is global in sh, and the recursive call overwrites it.
descendants() {
    for d in $(pgrep -P "$1" 2>/dev/null); do
        echo "$d"
        descendants "$d"
    done
}
# shellcheck disable=SC2329 # called from the trap strings below, which shellcheck cannot see
signal_tree() {
    record_tree "$2"
    stop_recorded "$1"
}

exec 3<&0
"$@" <&3 3<&- &
CHILD=$!
exec 3<&-
PARENT=$$
# The record is known writable here, and the killer records the tree itself before it signals
# anything, so a failure on this line must not end the wrapper before the killer exists.
record_pid "$CHILD" || true

# The killer. Detached, so it survives even if the shell is in a pipeline whose reader
# (`head`, say) exits early. That exact case is what leaked processes before.
#
# Its output goes to /dev/null rather than to the pipeline, which is not tidiness either: a
# background subshell inherits the pipe's write end, and so does every `sleep` it leaves
# behind, so a reader waiting for EOF waits for them too. See the stand-down comment below,
# which is the same bug approached from the other side.
(
    # `wait` on a killed sleep returns non-zero, and the poll's whole job is to survive that.
    set +e
    SLEEPER=""
    # Signaled: kill the child on the way out. Nothing else knows its pid.
    trap 'kill "$SLEEPER" 2>/dev/null; signal_tree TERM "$CHILD"; exit 0' TERM HUP
    # Stood down by the parent, which means the child finished on its own. The record goes with
    # it: whichever of the two shells runs last removes it, so a stale file cannot outlive the
    # run it described.
    trap 'kill "$SLEEPER" 2>/dev/null; rm -f "$RECORD"; exit 0' USR1

    waited=0
    while [ "$waited" -lt "$SECONDS_LIMIT" ]; do
        # `sleep 1 &` then `wait`, not a plain `sleep`: a shell runs a trap only after the
        # foreground command it is in finishes, so a plain sleep would swallow the signal for
        # up to a second.
        sleep 1 &
        SLEEPER=$!
        wait "$SLEEPER"
        # Reason 2: the wrapper is gone, so this run is over whatever the bound said.
        kill -0 "$PARENT" 2>/dev/null || break
        waited=$((waited + 1))
    done

    # Snapshot the tree into the record first: a signaled parent re-parents its children, and
    # `pgrep -P` cannot find them afterwards. The stop then reads the record, never the table.
    record_tree "$CHILD"
    stop_recorded TERM
    sleep 2
    stop_recorded KILL
    exit 0
) >/dev/null 2>&1 &
KILLER=$!

# Signaled while waiting: take the child down now rather than making the killer notice.
trap 'signal_tree TERM "$CHILD"; kill -TERM "$KILLER" 2>/dev/null; exit 143' TERM HUP INT

set +e
wait "$CHILD"
STATUS=$?
set -e

# Stand the killer down, now that the child has finished on its own.
#
# **USR1 first, and that is not tidiness.** A bare `kill "$KILLER"` sends TERM, whose trap
# above kills the child (harmless, it is already dead) but which historically ended the
# subshell and orphaned the `sleep` inside it, and that sleep kept running for the whole
# bound holding the pipe's write end, so a piped reader blocked until the bound expired
# however quickly the guest finished. Found on 2026-08-18 by milestone 38, whose Linux
# comparison runs a guest that powers itself off in about fifteen seconds and whose every
# round nevertheless took the full five minutes. Both traps now kill the sleeper by pid, the
# record covers whatever the bound leaves, and the killer's output no longer touches the pipe at
# all, so this is belt and braces; USR1 still says the true thing, which is "you are not needed",
# not "die".
kill -USR1 "$KILLER" 2>/dev/null || true
kill "$KILLER" 2>/dev/null || true

# The child finished, so the run stopped everything it started and the record has done its job.
# A signaled or orphaned run never reaches this line, and its record survives for `--stop`.
rm -f "$RECORD"

if [ "$STATUS" -ne 0 ]; then
    report_lock_holders "$@"
fi

exit "$STATUS"
