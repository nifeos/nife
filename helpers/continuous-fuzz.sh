#!/bin/sh
# helpers/continuous-fuzz.sh: run the two x86_64 in-guest fuzz drivers for as long as the machine is
# up, a few guests at a time. The systemd unit helpers/systemd/nife-fuzz.service runs it.
#
#     helpers/continuous-fuzz.sh              run forever, 4 guests (NIFE_FUZZ_GUESTS)
#     helpers/continuous-fuzz.sh --once DRIVER SLOT   one sweep window, then print the verdict
#     helpers/continuous-fuzz.sh --check-kvm  say whether a window could start, and why not
#     helpers/continuous-fuzz.sh --quiet-replay  one replay drain, when due (the selftest's)
#
# DRIVER is `kernel-thread` (milestone 752 (a seeded system call driver with a shadow model)) or
# `confined` (milestone 779 (fuzz the surface a confined process can reach)). Guests alternate
# between them, so the default four guests are two of each.
#
# **What one window is.** Both drivers take their seed range at build time
# (`NIFE_SYSTEM_CALL_FUZZ_SEEDS` and `NIFE_CONFINED_FUZZ_SEEDS`, `<first>:<count>`) and stop between seeds
# after 60 s of guest time. A window builds the x86_64 archive and the system test image once for the
# range, then starts one QEMU process through the PVH runner (`helpers/qemu-runner-x86_64.sh`) with
# `-accel kvm` and sweeps in that one guest. It does not call `cargo xtask test`: that clears
# `NIFE_ACCEL` and boots the OVMF legs as well, which are TCG, so a window sweeping that way ran two
# machines at about a tenth of the KVM rate (nifeos/record:notes/fuzzing/rates-on-x86-64-under-kvm.md). A seed
# replays the same calls every time, so a clean range is its own corpus: the record of which ranges
# ran clean is what the daily job publishes. See nifeos/record:notes/fuzzing/continuous-host.md.
#
# **KVM is checked, never assumed.** Before a window starts, `require_kvm` confirms that the device
# exists and that this user may open it, and asks QEMU to start a machine on it. If any of that
# fails the script says which, on stderr, and the window does not run. It never falls back to TCG: a
# silent fallback is how the first version of this supervisor spent its first night at a tenth of the
# rate.
#
# **The toolchain is installed first, once.** Before any slot starts, the supervisor runs
# `ensure_toolchain` (below), so a newer pin than the account has installed is fetched by one process
# and not raced by four. A failure there exits before any slot and writes no row to windows.tsv.
#
# **One checkout per guest.** `cargo xtask test` writes `target/nifefs.img` under the workspace root,
# and QEMU refuses one image to two writers, so each guest slot runs in its own git worktree of the
# clone this script lives in, each with its own `target/`. A slot's worktree is detached at the
# clone's HEAD, and `sync_slots` moves every existing one to the clone's HEAD before any slot starts.
# Seed ranges are per slot (a fixed stride apart), so two slots never sweep one seed.
#
# **The host follows main.** At most every `NIFE_FUZZ_FOLLOW_EVERY` seconds (default 300; 0 turns it
# off) the supervisor asks `helpers/fuzz-follow-main.py look` whether main has a newer commit that
# is a fast-forward and whose required checks are green. When it has, the supervisor writes
# `state/follow-drain`, each slot stops after its current window, `apply` moves the clone, and the
# supervisor re-executes itself from the moved clone, which reruns the toolchain step and
# `sync_slots`. A change to a unit file is never applied; `apply` prints one line saying so. The four
# limits an architect ruled on 2026-11-01 (UTC) are listed and enforced in that helper.
#
# **A finding is held.** A window that prints a `replay:` line, panics, or runs out its bound is
# untriaged by definition. Its log moves to `$state/held/`, mode 700, and nothing here ever
# publishes or prints that directory's contents. The daily job reports only the count and the ages.
# A window that fails to build, or fails without any of those signs, is infrastructure: it backs off,
# and after five in a row the supervisor exits non-zero so systemd restarts it. So is a window whose
# seed range is not one (`valid_range`): `sweep` refuses to build it, and a guest that panics because
# it could not parse the range it was built with is not held (`range_refused`). A held window whose
# row cannot be written keeps its seed and stops its slot. Its log stays in state/held/ with no row;
# the filer refuses a log with no row, and a person files it.
#
# **A held budget expiry is replayed once on a quiet host (#4903).** A wait that ran out its tick
# budget is as likely the host as the kernel. `--quiet-replay` takes each held-budget-expired window
# of the last 7 days that has no verdict and whose log is still in state/held/, at most 4, at most
# once every `NIFE_FUZZ_REPLAY_EVERY_SECONDS` seconds (default 3600). Before the first it waits up to
# `NIFE_FUZZ_QUIET_WAIT_SECONDS` seconds (default 600) for the one-minute load average to fall below
# half the online CPUs; once a wait runs out, it replays none of the windows it took and counts a
# try against each. Otherwise it replays the window in its own worktree, work/quiet-replay, at the
# window's commit: the log's replay seed alone, or the window's own range when it has none. The
# verdict is a row of windows.tsv, defined in helpers/fuzz_windows.py: replay-expired, replay-clean
# (finished, or ended with no budget expiry, which can be another fault), or replay-unconfirmed (an
# infrastructure result, or a host not quiet in 3 tries). The replay's log goes to
# logs/quiet-replay/ and is not held. The supervisor looks for a window that waits at most every
# 300 s, and runs a drain when one does and one is due: it sets `state/follow-drain`, each slot
# stops after its current window, and it runs the replays before starting itself again from its
# commit, as it does after a move; the drain a move to main already makes runs them too. A stop
# ends a drain between replays and writes no verdict for the replay it cuts short. While a drain
# runs no slot runs, so `script/fuzz-status --host` can read its slot iteration check as stale.
#
# **A stop is not a failure.** TERM (or INT) to the supervisor, which is what `systemctl stop` sends,
# ends it with status 0 once every worker and the bounded runs under it have ended. The supervisor
# sends TERM down the tree itself, so a stop by hand reaches the guest as a stop by systemd does.
# It signals a shell before the foreground child it waits for and the descendants below it from the
# top down: a shell that waits on a child keeps TERM pending and runs its trap when the child ends,
# so it notes the stop before the child's end can carry it on to a verdict row (nifeos/nife#5261).
# A window cut short by the stop writes no row to windows.tsv and its log is removed: it is neither
# a finding nor infrastructure. Exiting 143 from a trap, as this script once did, is a failed unit;
# so is the supervisor's loop seeing its workers gone, which is why a worker that ends for a stop
# ends with 0 and the supervisor leaves through its own trap.
#
# **The disk is bounded.** Before each window, and before each look at main, the supervisor checks the free space on the filesystem holding `$NIFE_FUZZ_HOME`. Below
# `append_row`, `valid_range` and `range_refused`: provisional, minted 2026-12-01 (UTC) by lane
# lane/fuzz-loop-rows-seeds-headline. No architect has ruled on them.
# `NIFE_FUZZ_FREE_FLOOR_GIGABYTES` (default 20) no window starts and main is not followed; the
# supervisor writes one line when the space drops below the floor and one when it is back, and the
# slots wait without logging. Each slot's `target/` is cleared before its first build with a newer
# pinned toolchain, and before a window whenever it has grown past `NIFE_FUZZ_TARGET_CAP_GIGABYTES`
# (default 10), since cargo keeps the artifacts of every commit a slot built and removes none
# (`bound_target`). See nifeos/record:notes/fuzzing/continuous-host.md.
#
# State, all under `$NIFE_FUZZ_HOME` (default `$HOME/fuzz`):
#   work/<slot>/            the slot's worktree
#   work/quiet-replay/      the replay's worktree, left at the last replayed commit
#   state/next-<slot>       the next first seed for the slot, replaced by rename (`write_seed`). A
#                           slot whose file is empty or not a number stops and writes no row.
#   state/windows.tsv       one row per window, appended whole under a lock (`append_row`). The
#                           fields, every status word and the verdict row of a quiet replay are
#                           defined in `helpers/fuzz_windows.py`; the daily report's row check
#                           mirrors it, and that report's selftest holds the two together.
#                           status is ok, infrastructure, or one of the held classes: held-finding (a
#                           replay line), held-crash (a panic), held-hang (the bound), held-budget-expired
#                           (a wait ran out its tick budget, with or without a replay line).
#   state/held/             held logs (private)
#   state/quiet-replay-tries one line per try a held window was not replayed for a busy host
#   state/quiet-replay-last when the last drain that ran replays started, seconds since the epoch
#   state/quiet-replay-pending the windows one drain takes; it holds seeds and lives only while the
#                           drain runs
#   state/toolchain-<slot>  the pinned toolchain the slot's `target/` was built with (`bound_target`)
#   logs/<slot>/            the last logs of clean windows (the newest 20)
#   logs/quiet-replay/      the newest 20 replay logs, mode 700
#
# Name: provisional, minted 2026-11-01 (UTC) by lane/continuous-fuzzing-host. calef has not ruled on it.
# `--write-seed`, `write_seed`, `read_seed`, `park` and the status word `refused`: provisional, minted
# 2026-11-23 (UTC) by lane maintainer/fuzz-supervisor-empty-seed. No architect has ruled on them.
# `append_row`, `valid_range` and `range_refused`: provisional, minted 2026-12-01 (UTC) by lane
# lane/fuzz-loop-rows-seeds-headline. No architect has ruled on them.
# `NIFE_FUZZ_FREE_FLOOR_GIGABYTES`, `NIFE_FUZZ_TARGET_CAP_GIGABYTES`, `--has-room`, `--bound-target`,
# `has_room`, `bound_target` and `state/toolchain-<slot>`: provisional, minted 2026-11-23 (UTC) by lane
# fuzz-host-disk-bound. No architect has ruled on them.
# `replay_seed`, `host_quiet`, `wait_quiet`, `replay_due`, `pending_replays`, `count_try`,
# `replay_one`, `quiet_replays`, `run_replays`, `--quiet-replay`,
# `NIFE_FUZZ_REPLAY_EVERY_SECONDS`, `NIFE_FUZZ_QUIET_WAIT_SECONDS`, `NIFE_FUZZ_LOADAVG`,
# `replay_look_every`, `work/quiet-replay`,
# `state/quiet-replay-tries`, `state/quiet-replay-last`, `state/quiet-replay-pending` and
# `logs/quiet-replay/`: provisional, minted 2026-12-14 (UTC) by lane lane/quiet-replay-run. No
# architect has ruled on them.

set -eu

root="$(cd "$(dirname "$0")/.." && pwd)"
home="${NIFE_FUZZ_HOME:-$HOME/fuzz}"
state="$home/state"
guests="${NIFE_FUZZ_GUESTS:-4}"
# One window asks for more seeds than 60 s of guest time can run, so the guest's own cap ends it.
ask=1000000
# Two bounds, so a hung guest is not mistaken for a slow build. The build bound covers the archive and
# the test image; a cold per-slot build is slower, so the first window of a slot gets the long one.
# The run bound covers the boot and the 60 s sweep of one guest.
build_bound="${NIFE_FUZZ_BUILD_BOUND:-1800}"
bound="${NIFE_FUZZ_BOUND:-300}"
# What `sweep` prints when the guest ran out `bound`, and when a signal ended it before that;
# `classify` greps both.
bound_ran_out="the guest ran out its bound"
early_stop="the guest was stopped by a signal"
# The device the check reads; a variable only so that the refusal paths can be tried on a machine
# that has KVM.
kvm_device="${NIFE_FUZZ_KVM_DEVICE:-/dev/kvm}"
# Slot n starts at base + n * stride. The weekly sweeps start near 2.0e11; this stays below them.
base=10000000000
stride=1000000000
# How often, at most, the supervisor looks for a newer green main (seconds; 0 turns it off).
follow_every="${NIFE_FUZZ_FOLLOW_EVERY:-300}"
drain="$state/follow-drain"
# The quiet replay of a held budget expiry (#4903): at most one drain for it an hour (seconds; 0
# turns replays off), at most 4 replays a drain, at most 3 tries for a host that is not quiet, and
# only windows of the last 7 days. Quiet is the one-minute load average below half the online
# CPUs, waited for at most quiet_wait seconds.
replay_every="${NIFE_FUZZ_REPLAY_EVERY_SECONDS:-3600}"
quiet_wait="${NIFE_FUZZ_QUIET_WAIT_SECONDS:-600}"
# The file the load average is read from; a variable only so that the selftest can make a host
# quiet or busy.
loadavg="${NIFE_FUZZ_LOADAVG:-/proc/loadavg}"
replays_per_drain=4
replay_tries=3
replay_horizon_days=7
# How often, at most, the supervisor looks for a held budget expiry that waits for a replay
# (seconds). The drain itself runs at most once an hour (replay_every).
replay_look_every=300
tab="$(printf '\t')"
# Seconds between the supervisor's looks at its workers, and a slot's back-off after a failed window.
tick="${NIFE_FUZZ_TICK:-10}"
failure_backoff="${NIFE_FUZZ_FAILURE_BACKOFF:-60}"
# Below this much free space (decimal gigabytes) on the filesystem holding `$home`, no window starts
# and main is not followed. Measured on the host on 2026-11-23 (UTC): a slot's `target/` grows by
# under 0.5 GB for a commit that changes code, and a newer pinned nightly takes about 2.3 GB.
free_floor="${NIFE_FUZZ_FREE_FLOOR_GIGABYTES:-20}"
# A slot's `target/` past this size (decimal gigabytes) is cleared before its next window. After its
# first build with a toolchain a slot's `target/` holds about 1.5 GB, and it grew by about 4.4 GB in
# 13 hours under that one toolchain as main moved, so at that rate a slot clears about once a day.
target_cap="${NIFE_FUZZ_TARGET_CAP_GIGABYTES:-10}"
for limit in "$free_floor" "$target_cap"; do
    case "$limit" in
        '' | *[!0-9]*)
            echo "continuous-fuzz: NIFE_FUZZ_FREE_FLOOR_GIGABYTES and NIFE_FUZZ_TARGET_CAP_GIGABYTES take a whole number of gigabytes" >&2
            exit 2
            ;;
    esac
done
for limit in "$replay_every" "$quiet_wait"; do
    case "$limit" in
        '' | *[!0-9]*)
            echo "continuous-fuzz: NIFE_FUZZ_REPLAY_EVERY_SECONDS and NIFE_FUZZ_QUIET_WAIT_SECONDS take a whole number of seconds" >&2
            exit 2
            ;;
    esac
done

# Put the pinned QEMU and rustup's cargo on PATH, as script/bootstrap's own callers do.
PATH="$HOME/.cargo/bin:$PATH"
. "$root/helpers/qemu-path.sh"

driver_test() {
    case "$1" in
        kernel-thread) echo "seeded_system_calls NIFE_SYSTEM_CALL_FUZZ_SEEDS" ;;
        confined) echo "a_confined_fuzzer NIFE_CONFINED_FUZZ_SEEDS" ;;
        *) echo "continuous-fuzz: unknown driver '$1'" >&2; return 1 ;;
    esac
}

slot_driver() {
    if [ $(($1 % 2)) -eq 0 ]; then echo kernel-thread; else echo confined; fi
}

# Refuse, loudly and by name, unless a guest can start under KVM. Prints the reason on stderr.
require_kvm() {
    if [ ! -e "$kvm_device" ]; then
        echo "continuous-fuzz: KVM is not usable: $kvm_device does not exist (the kvm module is not loaded, or this machine has no hardware virtualization)" >&2
        return 1
    fi
    if [ ! -c "$kvm_device" ]; then
        echo "continuous-fuzz: KVM is not usable: $kvm_device is not a character device" >&2
        return 1
    fi
    if [ ! -r "$kvm_device" ] || [ ! -w "$kvm_device" ]; then
        echo "continuous-fuzz: KVM is not usable: $(id -un) cannot read and write $kvm_device ($(ls -l "$kvm_device")); add the user to the group that owns it" >&2
        return 1
    fi
    # The device can exist and open yet refuse to start a machine (nested virtualization switched
    # off, another hypervisor holding the extensions). Ask QEMU, which is the program that has to
    # succeed. `-S` keeps the guest stopped; the monitor's `quit` ends it.
    probe="$(printf 'quit\n' | "$root/helpers/qemu-bounded.sh" 30 \
        qemu-system-x86_64 -accel kvm -machine q35 -display none -nodefaults -S -monitor stdio 2>&1)" || {
        echo "continuous-fuzz: KVM is not usable: QEMU could not start a machine with -accel kvm: $(echo "$probe" | head -1)" >&2
        return 1
    }
}

refuse_without_kvm() {
    require_kvm || {
        echo "continuous-fuzz: refusing to run: a window under TCG sweeps about a tenth of the seeds per second, so this script never falls back to it" >&2
        return 1
    }
}

# Install (or confirm) the toolchain the repository pins, once, before any slot starts.
# `rustup show active-toolchain` in the clone installs what rust-toolchain.toml pins on first use, so
# the pin has one home and a bump needs no unit change. Four slots that each found the pin missing downloaded it at the same time and collided; the first windows
# were recorded as infrastructure failures three seconds after start. This runs serially in the
# supervisor, writes no window rows, and a failure stops the supervisor with its own message.
ensure_toolchain() {
    echo "continuous-fuzz: installing or confirming the pinned toolchain before any slot starts"
    (cd "$root" && "$root/helpers/rustup-retry.sh" show active-toolchain) >&2 || {
        echo "continuous-fuzz: refusing to start: could not install the toolchain that rust-toolchain.toml pins; no slot was started and no window was recorded" >&2
        return 1
    }
}

# Move each existing slot worktree to the clone's HEAD, so that a restart or a re-execution after
# `apply` runs every slot at one commit. A slot with local changes to tracked files stops the
# supervisor, since checking it out could carry them into the next window.
sync_slots() {
    head="$(git -C "$root" rev-parse HEAD)"
    slot=0
    while [ "$slot" -lt "$guests" ]; do
        dir="$home/work/$slot"
        if [ -d "$dir" ] && [ "$(git -C "$dir" rev-parse HEAD)" != "$head" ]; then
            if [ -n "$(git -C "$dir" status --porcelain --untracked-files=no)" ]; then
                echo "continuous-fuzz: refusing to start: slot $slot's worktree has local changes to tracked files" >&2
                return 1
            fi
            git -C "$dir" checkout --quiet --detach "$head" || return 1
            echo "continuous-fuzz: slot $slot moved to $(echo "$head" | cut -c1-12)"
        fi
        slot=$((slot + 1))
    done
}

# Return 0 when the filesystem holding `$home` has at least `free_floor` gigabytes free. `df -P`
# prints one line per filesystem in 1024-byte blocks, available space in the fourth field. A `df`
# that prints no number counts as room: this guards a full disk, and a broken `df` must not stop
# every slot for good.
has_room() {
    free_kib="$(df -Pk "$home" 2>/dev/null | awk 'NR == 2 { print $4 }')"
    case "$free_kib" in
        '' | *[!0-9]*) return 0 ;;
    esac
    [ "$free_kib" -ge $((free_floor * 1000000000 / 1024)) ]
}

# Clear the build directory of checkout $1 when its artifacts can no longer be used or have piled up,
# before the next build there. $2 is the slot number, and names `state/toolchain-$2`.
# A clear prints one line on stderr. Two causes: the toolchain the checkout's `rust-toolchain.toml`
# pins is not the one its `target/` was built with (a newer nightly rebuilds everything, and nothing
# ever removes the old compiler's artifacts), or `target/` has grown past `target_cap`. Cargo gives a crate new
# artifacts whenever a commit changes its inputs and removes none, so under one toolchain a slot's
# `target/` grows with every commit it follows. A checkout with no `target/` yet only records its pin.
bound_target() {
    dir="$1"
    mark="$state/toolchain-$2"
    pin="$(sed -n 's/^channel *= *"\(.*\)".*/\1/p' "$dir/rust-toolchain.toml" 2>/dev/null | head -1)"
    why=""
    if [ -d "$dir/target" ]; then
        if [ -n "$pin" ] && [ "$(cat "$mark" 2>/dev/null)" != "$pin" ]; then
            why="its toolchain is now $pin"
        else
            size_kib="$(du -sk "$dir/target" 2>/dev/null | cut -f1)"
            case "$size_kib" in
                '' | *[!0-9]*) ;;
                *) [ "$size_kib" -le $((target_cap * 1000000000 / 1024)) ] \
                    || why="it holds $((size_kib * 1024 / 1000000000)) GB, past the $target_cap GB cap" ;;
            esac
        fi
    fi
    if [ -n "$why" ]; then
        rm -rf "$dir/target"
        echo "continuous-fuzz: slot $2: cleared target/ before its next build: $why" >&2
    fi
    if [ -n "$pin" ] && [ "$(cat "$mark" 2>/dev/null)" != "$pin" ]; then
        { printf '%s\n' "$pin" > "$mark.tmp" && mv -f "$mark.tmp" "$mark"; } 2>/dev/null || rm -f "$mark.tmp"
    fi
    return 0
}

prepare_slot() {
    slot="$1"
    mkdir -p "$state/held" "$home/logs/$slot" "$home/work"
    chmod 700 "$state/held"
    if [ ! -d "$home/work/$slot" ]; then
        git -C "$root" worktree add --detach "$home/work/$slot" HEAD >/dev/null
    fi
    [ -f "$state/next-$slot" ] || write_seed "$slot" $((base + slot * stride))
}

# Replace `state/next-$1` with the seed $2, or leave the old file whole. `echo > file` truncates
# before it writes, so a write that fails (an I/O error, a full disk) leaves the file empty, and an
# empty file read as a seed is 0: every slot then sweeps from seed 1, over ranges other slots have
# already run. The seed goes to a temporary file in the same directory and replaces the old one by
# rename, which a reader sees whole or not at all. Returns non-zero, with a message on stderr, when
# the seed could not be recorded.
write_seed() {
    tmp="$state/next-$1.tmp"
    if printf '%s\n' "$2" > "$tmp" && mv -f "$tmp" "$state/next-$1"; then
        return 0
    fi
    rm -f "$tmp"
    echo "continuous-fuzz: slot $1: could not record its next first seed; state/next-$1 keeps the seed it had" >&2
    return 1
}

# Print the seed in `state/next-$1`, or return non-zero when the file is missing, empty or anything
# but one decimal number. A window never starts from a seed it could not read, since the shell's
# arithmetic would take an empty one as 0.
read_seed() {
    seed="$(cat "$state/next-$1" 2>/dev/null)" || return 1
    case "$seed" in
        '' | *[!0-9]*) return 1 ;;
    esac
    echo "$seed"
}

# Append one row to `state/windows.tsv` through helpers/fuzz_windows.py, which defines the row and
# holds the file's lock. Returns non-zero, with a message on stderr, when the row is refused or could
# not be written. A held window whose row is not written keeps its seed and stops its slot (`window`).
append_row() {
    python3 -I "$root/helpers/fuzz_windows.py" append "$state/windows.tsv" "$@"
}

# Return 0 when `$1:$2` is a seed range a driver accepts: two decimal numbers, the count above zero.
# The drivers parse the range at build time and panic on a bad one, which is a fault of this
# script's state and not of the kernel, so no window starts from one.
valid_range() {
    case "$1:$2" in
        :* | *: | *[!0-9:]* | *:*:*) return 1 ;;
    esac
    [ "$2" -gt 0 ]
}

# The line a driver panics with when its seed range does not parse
# (`sweep` in system_tests/src/user/system_call_fuzzer_tests.rs and confined_fuzzer_tests.rs; the
# selftest checks this pattern against both). `classify` reads such a panic as infrastructure.
range_refused='NIFE_[A-Z_]*_FUZZ_SEEDS(: a bad (first seed|count)| is <first>:<count>)'

# Print the seed of the first `replay:` line in log $1, or nothing when it has none.
replay_seed() {
    sed -n 's/.*replay: NIFE_[A-Z_]*=\([0-9][0-9]*\):1.*/\1/p' "$1" | head -1
}

# Read a window's verdict from its log and exit status, and set `status`, `ran` and `next`.
classify() {
    log="$1"
    rc="$2"
    first="$3"
    ran=0
    status=ok
    next=$((first + 1))
    # The driver's own end line: `<n> seeds, <ms> ms (...)`.
    line="$(grep -E '(system call|confined) fuzzer: [0-9]+ seeds, ' "$log" | tail -1 || true)"
    replay="$(replay_seed "$log")"
    # A wait that ran out its tick budget says so first (`BUDGET_EXPIRED_MARKER` in kernel/src/testing.rs,
    # which the selftest checks against this word). It is held like a finding, but apart from one: it
    # is a guest that was not given its time, not a disagreement with the model. It may carry a
    # replay line, which still sets where the slot resumes.
    if [ -n "$replay" ]; then
        status=held-finding
        if grep -q 'budget-expired:' "$log"; then status=held-budget-expired; fi
        next=$((replay + 1))
        ran=$((replay - first))
    elif [ "$rc" -eq 0 ] && [ -n "$line" ]; then
        ran="$(echo "$line" | sed 's/.*: \([0-9][0-9]*\) seeds, .*/\1/')"
        next=$((first + ran))
        [ "$ran" -gt 0 ] || next=$((first + 1))
    elif [ "$rc" -eq 125 ]; then
        status=infrastructure
    elif grep -q -E "$range_refused" "$log"; then
        # The guest refused the seed range the build baked in, before any seed ran: no finding.
        status=infrastructure
    elif grep -q "^continuous-fuzz: $bound_ran_out " "$log"; then
        status=held-hang
    elif grep -q "^continuous-fuzz: $early_stop " "$log"; then
        status=infrastructure
    elif [ "$rc" -eq 143 ] || [ "$rc" -eq 137 ]; then
        status=held-hang
    elif grep -q -E 'panicked|PANIC' "$log"; then
        status=held-crash
        if grep -q 'budget-expired:' "$log"; then status=held-budget-expired; fi
    else
        status=infrastructure
    fi
}

# Build the image for one seed range in checkout $1 and sweep it in one guest under KVM. $2 is the
# driver, $3 the first seed, $4 the seed count, $5 the label of the log's first line. Everything goes
# to standard output, which the caller sends to the window's log. 125 means the build failed or ran
# out its bound, which is infrastructure whatever the log says; otherwise the guest's exit status.
sweep() {
    (
        cd "$1"
        # shellcheck disable=SC2046  # two words, split on purpose
        set -- "$@" $(driver_test "$2")
        filter="$6"
        var="$7"
        valid_range "$3" "$4" || {
            echo "continuous-fuzz: refusing to build: the seed range '$3:$4' is not <first>:<count> with a count above zero"
            exit 125
        }
        # Build once. The archive does not depend on the range; the system test image does, because
        # the range and the filter are baked in at build time.
        "$root/helpers/qemu-bounded.sh" "$build_bound" cargo xtask initial-ramdisk-x86 || exit 125
        NIFE_INITIAL_RAMDISK="$PWD/target/initial-ramdisk-x86_64.img"
        export NIFE_INITIAL_RAMDISK
        NIFE_TEST_FILTER="$filter"
        NIFE_TEST_FILTER_ACROSS_IMAGES=1
        export NIFE_TEST_FILTER NIFE_TEST_FILTER_ACROSS_IMAGES
        export "$var=$3:$4"
        json="$1.build.json"
        "$root/helpers/qemu-bounded.sh" "$build_bound" cargo test -p system_tests --target x86_64-unknown-none \
            --no-run --message-format=json-render-diagnostics > "$json" || exit 125
        elf="$(sed -n '/"reason":"compiler-artifact"/{/"name":"system_tests"/s/.*"executable":"\([^"]*\)".*/\1/p;}' "$json" | tail -1)"
        [ -n "$elf" ] || { echo "continuous-fuzz: cargo named no system_tests executable" >&2; exit 125; }
        echo "continuous-fuzz: $5: $2, seeds from $3, accelerator kvm, image $elf"
        guest_start="$(date +%s)"
        set +e
        "$root/helpers/qemu-bounded.sh" "$bound" ./helpers/qemu-runner-x86_64.sh "$elf" -accel kvm
        guest_rc=$?
        set -e
        guest_seconds=$(($(date +%s) - guest_start))
        # The exit status cannot say whether the guest hung. When the bound runs out,
        # qemu-bounded.sh sends TERM to the runner, which passes it to QEMU, and QEMU exits 0. A
        # signal from anyone else (a person's or a session's `pkill`) ends qemu-bounded.sh with 143
        # well before the bound. Only the guest's own time tells the two apart, so this says which
        # one happened and `classify` reads it.
        if [ "$guest_seconds" -ge "$bound" ]; then
            echo "continuous-fuzz: $bound_ran_out after $guest_seconds s"
        elif [ "$guest_rc" -eq 143 ] || [ "$guest_rc" -eq 137 ]; then
            echo "continuous-fuzz: $early_stop after $guest_seconds s, short of its $bound s bound"
        fi
        exit "$guest_rc"
    )
}

# One window. Prints the status word on stdout; everything else goes to the log. The word `refused`
# means the slot must stop: its seed file could not be read, the seed after this window could not be
# recorded, or a held window's row could not be recorded. A refused window that never started writes
# no row.
window() {
    driver="$1"
    slot="$2"
    # `stopped` is set by the worker's trap for TERM, which runs once a foreground command ends.
    [ "${stopping:-0}" -eq 0 ] || { echo stopped; return 0; }
    refuse_without_kvm || { echo infrastructure; return 0; }
    prepare_slot "$slot"
    first="$(read_seed "$slot")" || {
        echo "continuous-fuzz: slot $slot: refusing to start a window: state/next-$slot is empty or not a seed; the slot stops rather than sweep from seed 1, and a person sets the file" >&2
        echo refused
        return 0
    }
    log="$home/logs/$slot/$(date -u +%Y%m%dT%H%M%SZ)-$first.log"
    commit="$(git -C "$home/work/$slot" rev-parse --short HEAD)"
    start="$(date +%s)"
    set +e
    sweep "$home/work/$slot" "$driver" "$first" "$ask" "slot $slot" > "$log" 2>&1
    rc=$?
    set -e
    # A window cut short by a stop is no verdict: no row, no held log, and the seed stays so the
    # next start sweeps the same range.
    if [ "${stopped:-0}" -eq 1 ]; then
        rm -f "$log"
        echo stopped
        return 0
    fi
    ms=$((($(date +%s) - start) * 1000))
    # A wall clock that stepped back gives a negative time; the row records 0 rather than be refused.
    case "$ms" in '' | *[!0-9]*) ms=0 ;; esac

    classify "$log" "$rc" "$first"
    # A replay seed below the first seed gives a negative count; the row records 0 rather than be
    # refused.
    case "$ran" in '' | *[!0-9]*) ran=0 ;; esac

    recorded=1
    if append_row "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$driver" "$slot" "$first" "$ran" "$ms" "$status" "$commit"; then
        write_seed "$slot" "$next" || recorded=0
    else
        echo "continuous-fuzz: slot $slot: could not record the window's row in state/windows.tsv; the file keeps the rows it had" >&2
        case "$status" in
            # A held window with no row would leave the report nothing to withhold the slot by, and
            # its later clean ranges would locate the held seed: the slot keeps its seed and stops.
            held-*) recorded=0 ;;
            *) write_seed "$slot" "$next" || recorded=0 ;;
        esac
    fi
    case "$status" in
        held-*) mv "$log" "$state/held/" ;;
        ok) ls -t "$home/logs/$slot"/*.log 2>/dev/null | tail -n +21 | xargs -r rm -f ;;
    esac
    # The slot stops: its next window would repeat this one, or a held window has no row.
    [ "$recorded" -eq 1 ] || status=refused
    echo "$status"
}

# Stop a slot whose window was refused, loudly, and stay stopped until the supervisor drains for a
# move. A worker that exited instead would end the supervisor, and the four slots with
# it.
park() {
    echo "continuous-fuzz: slot $1 stopped: its seed file is unusable or a held window's row was not recorded (see the line above); the other slots go on" >&2
    while [ ! -e "$drain" ] && [ "$stopping" -eq 0 ]; do sleep 10; done
    exit 0
}

# Return 0 when the host is quiet: the one-minute load average, the first field of $loadavg,
# below half the online CPUs. A load or CPU count that cannot be read is not quiet. getconf, not
# nproc, which macOS lacks.
host_quiet() {
    r_cpus="$(getconf _NPROCESSORS_ONLN 2>/dev/null)" || return 1
    case "$r_cpus" in '' | *[!0-9]*) return 1 ;; esac
    [ -r "$loadavg" ] || return 1
    awk -v cpus="$r_cpus" 'NR == 1 { quiet = ($1 ~ /^[0-9]+(\.[0-9]+)?$/ && $1 + 0 < cpus / 2) }
        END { exit !quiet }' "$loadavg"
}

# Return 0 once the host is quiet, checking every 10 s for at most quiet_wait seconds; 1 when it
# never was, or a stop came first.
wait_quiet() {
    r_waited=0
    while :; do
        host_quiet && return 0
        [ "$r_waited" -lt "$quiet_wait" ] || return 1
        [ "${stopped:-0}" -eq 0 ] || return 1
        sleep 10 || true
        r_waited=$((r_waited + 10))
    done
}

# Return 0 when a replay drain may run: replays are on, and the last drain that ran replays
# (state/quiet-replay-last, seconds since the epoch) is at least replay_every seconds ago. A
# missing or unreadable file is a drain long ago.
replay_due() {
    [ "$replay_every" -gt 0 ] || return 1
    r_last="$(cat "$state/quiet-replay-last" 2>/dev/null)" || r_last=0
    case "$r_last" in '' | *[!0-9]*) r_last=0 ;; esac
    [ $(($(date +%s) - r_last)) -ge "$replay_every" ]
}

# Print, one per line and tab-separated, the driver, first seed, commit and held log of each held
# budget expiry that waits for a quiet replay: helpers/fuzz_windows.py names the windows of the
# last replay_horizon_days days that no verdict names, and a window whose log is no longer in
# state/held/ (the filer archived its cause) is left out. The newest log of a first seed is taken.
# This output holds seeds: it goes to a file under state/ and never to the journal.
pending_replays() {
    python3 -I "$root/helpers/fuzz_windows.py" awaiting-replay "$state/windows.tsv" "$replay_horizon_days" |
        while IFS="$tab" read -r r_driver r_first r_commit; do
            r_log="$(ls "$state/held/"*"-$r_first.log" 2>/dev/null | tail -1)"
            [ -n "$r_log" ] || continue
            printf '%s\t%s\t%s\t%s\n' "$r_driver" "$r_first" "$r_commit" "$r_log"
        done
}

# Count one try against a held window the host was not quiet for ($1 driver, $2 first seed, $3
# commit), and on its replay_tries-th write its verdict `replay-unconfirmed`.
count_try() {
    printf '%s\t%s\t%s\n' "$1" "$2" "$3" >> "$state/quiet-replay-tries" || return 0
    r_tries="$(grep -c -x -F "$1$tab$2$tab$3" "$state/quiet-replay-tries")" || r_tries=0
    [ "$r_tries" -ge "$replay_tries" ] || return 0
    if append_row "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$1" quiet-replay "$2" 0 0 replay-unconfirmed "$3"; then
        echo "continuous-fuzz: quiet replay of a held $1 window at $3: replay-unconfirmed (the host was not quiet in $replay_tries tries)"
    fi
}

# Replay one held budget expiry in the replay's own worktree, work/quiet-replay, at the window's
# commit, and write its verdict row. The reproducer is the held log's replay seed alone, or the
# window's own range when the log has no replay line. The worktree is checked out with --force
# and never put back, so a checkout a stop cut short is undone by the next replay and touches no
# slot. The replay's log goes to logs/quiet-replay/, which keeps the newest 20; it is the evidence
# for a held log, not a finding of its own, so it is not held. A replay cut short by a stop writes
# no verdict.
replay_one() {
    r_seed="$(replay_seed "$4")"
    if [ -n "$r_seed" ]; then r_from="$r_seed"; r_count=1; else r_from="$2"; r_count="$ask"; fi
    r_dir="$home/work/quiet-replay"
    r_log="$home/logs/quiet-replay/$(date -u +%Y%m%dT%H%M%SZ)-$2.log"
    r_start="$(date +%s)"
    if { [ -d "$r_dir" ] || git -C "$root" worktree add --detach "$r_dir" HEAD; } > "$r_log" 2>&1 \
        && git -C "$r_dir" checkout --quiet --force --detach "$3" >> "$r_log" 2>&1; then
        bound_target "$r_dir" quiet-replay
        set +e
        # A toolchain that could not be installed is a build that could not run.
        if (cd "$r_dir" && "$root/helpers/rustup-retry.sh" show active-toolchain) >> "$r_log" 2>&1; then
            sweep "$r_dir" "$1" "$r_from" "$r_count" "quiet replay" >> "$r_log" 2>&1
            r_rc=$?
        else
            r_rc=125
        fi
        set -e
    else
        r_rc=125
    fi
    if [ "${stopped:-0}" -eq 1 ]; then
        rm -f "$r_log"
        return 0
    fi
    r_ms=$((($(date +%s) - r_start) * 1000))
    case "$r_ms" in '' | *[!0-9]*) r_ms=0 ;; esac
    classify "$r_log" "$r_rc" "$r_from"
    case "$status" in
        held-budget-expired) r_verdict="replay-expired" ;;
        infrastructure) r_verdict="replay-unconfirmed" ;;
        *) r_verdict="replay-clean" ;;
    esac
    r_ran="$ran"
    case "$r_ran" in '' | *[!0-9]*) r_ran=0 ;; esac
    if append_row "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$1" quiet-replay "$2" "$r_ran" "$r_ms" "$r_verdict" "$3"; then
        echo "continuous-fuzz: quiet replay of a held $1 window at $3: $r_verdict"
    else
        echo "continuous-fuzz: quiet replay: could not record the verdict in state/windows.tsv; the window is replayed again at a later drain" >&2
    fi
    ls -t "$home/logs/quiet-replay"/*.log 2>/dev/null | tail -n +21 | xargs -r rm -f
}

# One replay drain, with every slot stopped: record its time, then take the held budget
# expiries that wait, oldest first, at most replays_per_drain of them. Before each the host must
# be quiet within quiet_wait seconds; once it is not, each window left of those this drain takes
# counts a try and none is replayed. A stop ends the drain between replays and writes nothing
# for the replay it cut short.
quiet_replays() {
    { printf '%s\n' "$(date +%s)" > "$state/quiet-replay-last.tmp" \
        && mv -f "$state/quiet-replay-last.tmp" "$state/quiet-replay-last"; } 2>/dev/null || {
        rm -f "$state/quiet-replay-last.tmp"
        echo "continuous-fuzz: quiet replay: could not record this drain's time in state/quiet-replay-last" >&2
    }
    refuse_without_kvm || return 0
    mkdir -p "$state/held" "$home/logs/quiet-replay" "$home/work"
    # The replay logs hold seeds, as the held logs do.
    chmod 700 "$state/held" "$home/logs/quiet-replay"
    pending_replays > "$state/quiet-replay-pending"
    r_taken=0
    r_busy=0
    while IFS="$tab" read -r r_driver r_first r_commit r_held <&3; do
        [ "$r_taken" -lt "$replays_per_drain" ] || break
        [ "${stopped:-0}" -eq 0 ] || break
        r_taken=$((r_taken + 1))
        if [ "$r_busy" -eq 0 ] && ! wait_quiet; then
            [ "${stopped:-0}" -eq 0 ] || break
            r_busy=1
            echo "continuous-fuzz: quiet replay: the host was not quiet within $quiet_wait s; the held windows left wait for the next drain"
        fi
        if [ "$r_busy" -eq 1 ]; then
            count_try "$r_driver" "$r_first" "$r_commit"
        else
            replay_one "$r_driver" "$r_first" "$r_commit" "$r_held" < /dev/null
        fi
    done 3< "$state/quiet-replay-pending"
    rm -f "$state/quiet-replay-pending"
}

# Run one replay drain in the background, as a worker runs, so that the stop trap reaches it and
# its children through `pids`, and wait for it.
run_replays() {
    # signal-trap-continues: quiet_replays reads the flag and ends without a verdict
    (trap 'stopped=1' TERM INT; stopped=0; quiet_replays) &
    pids="$!"
    wait "$pids" || true
}

# Print the pids of every process below $1, parents before children and in a fixed order (by depth,
# then pid), so a caller that signals them does so from the top down.
# shellcheck disable=SC2329  # called from the stop trap
list_descendants() {
    ps -A -o pid= -o ppid= | awk -v root="$1" '
        { parent[$1] = $2 }
        END {
            depth[root] = 0
            grow = 1
            while (grow) {
                grow = 0
                for (p in parent) {
                    if (!(p in depth) && (parent[p] in depth)) {
                        depth[p] = depth[parent[p]] + 1
                        grow = 1
                    }
                }
            }
            for (p in depth) if (p != root) print depth[p], p
        }' | sort -n -k1,1 -k2,2 | awk '{ print $2 }'
}

worker() {
    slot="$1"
    driver="$(slot_driver "$slot")"
    failures=0
    # A stop (TERM, or INT) is noted here and acted on between steps: the window in flight is told
    # too, through its own trap, and ends without a verdict.
    stopping=0
    # signal-trap-continues: the loop reads the flag and exits between windows
    trap 'stopping=1' TERM INT
    while :; do
        [ "$stopping" -eq 0 ] || exit 0
        # A move to a newer main is waiting for this slot; the supervisor takes it from here.
        [ ! -e "$drain" ] || exit 0
        [ ! -d "$home/work/$slot" ] || bound_target "$home/work/$slot" "$slot"
        # Below the floor the slot waits; the supervisor's loop writes the one line that says so.
        while ! has_room; do
            [ ! -e "$drain" ] || exit 0
            [ "$stopping" -eq 0 ] || exit 0
            sleep 60
        done
        # signal-trap-continues: window() reads the flag and returns without a verdict
        status="$(trap 'stopped=1' TERM INT; stopped=0; window "$driver" "$slot")"
        [ "$stopping" -eq 0 ] && [ "$status" != stopped ] || exit 0
        echo "continuous-fuzz: slot $slot $driver: ${status:-no status}"
        [ "$status" != refused ] || park "$slot"
        # A window that printed no status word died before its verdict; count it as infrastructure,
        # or the slot would loop at full speed with no back-off.
        if [ "$status" = infrastructure ] || [ -z "$status" ]; then
            failures=$((failures + 1))
            [ "$failures" -lt 5 ] || { echo "continuous-fuzz: slot $slot: 5 failed windows in a row" >&2; exit 1; }
            sleep "$failure_backoff"
        else
            failures=0
        fi
    done
}

if [ "${1:-}" = --check-kvm ]; then
    require_kvm && echo "continuous-fuzz: KVM is usable"
    exit
fi

if [ "${1:-}" = --classify ]; then
    # The verdict of a log the selftest wrote: status, seeds run, next first seed. Starts no guest.
    [ $# -eq 4 ] || { echo "usage: $0 --classify LOG EXIT_CODE FIRST_SEED" >&2; exit 2; }
    classify "$2" "$3" "$4"
    echo "$status $ran $next"
    exit 0
fi

if [ "${1:-}" = --write-seed ]; then
    # Record a slot's next first seed as a window does; the selftest runs it with a failing write.
    [ $# -eq 3 ] || { echo "usage: $0 --write-seed SLOT SEED" >&2; exit 2; }
    mkdir -p "$state"
    write_seed "$2" "$3"
    exit
fi

if [ "${1:-}" = --valid-range ]; then
    # Whether `sweep` would build the range FIRST:COUNT; the selftest tries the ones it refuses.
    [ $# -eq 3 ] || { echo "usage: $0 --valid-range FIRST COUNT" >&2; exit 2; }
    valid_range "$2" "$3"
    exit
fi

if [ "${1:-}" = --append-row ]; then
    # Append one row as a window does; the selftest runs several at once and some the module refuses.
    [ $# -eq 9 ] || { echo "usage: $0 --append-row UTC DRIVER SLOT FIRST RAN MS STATUS COMMIT" >&2; exit 2; }
    mkdir -p "$state"
    shift
    append_row "$@"
    exit
fi

if [ "${1:-}" = --has-room ]; then
    # Whether a window may start for free space; the selftest runs it against a stub `df`.
    if has_room; then echo "continuous-fuzz: room"; else echo "continuous-fuzz: below the $free_floor GB floor"; exit 1; fi
    exit 0
fi

if [ "${1:-}" = --bound-target ]; then
    # Bound one slot's build directory as the worker does before a window. Starts no build.
    [ $# -eq 2 ] || { echo "usage: $0 --bound-target SLOT" >&2; exit 2; }
    mkdir -p "$state"
    bound_target "$home/work/$2" "$2"
    exit 0
fi

if [ "${1:-}" = --quiet-replay ]; then
    # One replay drain, when one is due. The selftest runs it; never run it beside the unit,
    # whose slots it would compete with for the host it needs quiet.
    [ $# -eq 1 ] || { echo "usage: $0 --quiet-replay" >&2; exit 2; }
    mkdir -p "$state"
    replay_due || { echo "continuous-fuzz: no quiet replay is due"; exit 0; }
    quiet_replays
    exit 0
fi

if [ "${1:-}" = --once ]; then
    [ $# -eq 3 ] || { echo "usage: $0 --once DRIVER SLOT" >&2; exit 2; }
    case "$3" in
        '' | *[!0-9]*) echo "usage: $0 --once DRIVER SLOT (SLOT is a number)" >&2; exit 2 ;;
    esac
    ensure_toolchain || exit 1
    refuse_without_kvm || exit 1
    mkdir -p "$state"
    [ ! -d "$home/work/$3" ] || bound_target "$home/work/$3" "$3"
    has_room || { echo "continuous-fuzz: refusing to start a window: free space under $home is below the $free_floor GB floor (NIFE_FUZZ_FREE_FLOOR_GIGABYTES)" >&2; exit 1; }
    verdict="$(window "$2" "$3")"
    echo "$verdict"
    [ "$verdict" != refused ] || exit 1
    exit 0
fi

ensure_toolchain || exit 1
refuse_without_kvm || exit 1
mkdir -p "$state"
sync_slots || exit 1
rm -f "$drain"
# Make every slot's worktree one at a time, before any worker starts. Two workers each running
# `git worktree add` in the one clone race on its shared `.git/worktrees` metadata (one can read a
# `commondir` the other has not finished writing), so the first window of a fresh host must not do it.
slot=0
while [ "$slot" -lt "$guests" ]; do
    prepare_slot "$slot" || exit 1
    slot=$((slot + 1))
done
pids=""
# A stop ends the supervisor with 0 after every worker and the runs under them have ended; see "A stop
# is not a failure" above. TERM goes to each worker's whole tree, again each second until it is gone,
# since a signal that lands between two windows is seen only by the next check.
stopping=0
# shellcheck disable=SC2329  # runs as the trap for TERM and INT
stop_supervisor() {
    trap '' TERM INT
    stopping=1
    left=1
    while [ "$left" -eq 1 ]; do
        left=0
        for p in $pids; do
            kill -0 "$p" 2>/dev/null || continue
            left=1
            # The shell before the child it waits for, then the descendants from the top down: a
            # shell that waits on a foreground child keeps TERM pending and runs its trap when the
            # child ends, so the shell notes the stop before it can go on past the child to a
            # verdict (nifeos/nife#5261).
            # shellcheck disable=SC2046  # a list of pids, split on purpose
            for pid in "$p" $(list_descendants "$p"); do
                kill -TERM "$pid" 2>/dev/null || true
            done
        done
        [ "$left" -eq 0 ] || sleep 1
    done
    wait 2>/dev/null || true
    exit 0
}
trap stop_supervisor TERM INT
slot=0
while [ "$slot" -lt "$guests" ]; do
    worker "$slot" &
    pids="$pids $!"
    slot=$((slot + 1))
done
# One worker exiting means five failed windows in a row; end the unit so systemd restarts it.
# (`wait -n` is not POSIX; poll instead.)
[ "$follow_every" -eq 0 ] || [ "$follow_every" -ge "$tick" ] || tick="$follow_every"
last_look=0
last_replay_look=0
last_said=""
low=0
alive=1
while [ "$alive" -eq 1 ]; do
    # A stop of the whole control group signals this sleep too, and `set -e` would end the
    # supervisor with its 143 before the TERM trap ran; `|| true` lets the trap run and exit 0.
    sleep "$tick" || true
    for p in $pids; do
        kill -0 "$p" 2>/dev/null || alive=0
    done
    [ "$alive" -eq 1 ] || continue
    # Below the floor the slots wait before their next window, and main is not followed: a move would
    # start a build, and a newer pin would install a toolchain.
    if has_room; then
        [ "$low" -eq 0 ] || echo "continuous-fuzz: free space under $home is back above the $free_floor GB floor; windows resume"
        low=0
    else
        [ "$low" -eq 1 ] || echo "continuous-fuzz: free space under $home is below the $free_floor GB floor (NIFE_FUZZ_FREE_FLOOR_GIGABYTES); no window starts and main is not followed until it rises" >&2
        low=1
        continue
    fi
    # A held budget expiry waits for its quiet replay: drain every slot, replay, and start again
    # from this commit as after a move, so every slot restarts through sync_slots.
    if [ $(($(date +%s) - last_replay_look)) -ge "$replay_look_every" ]; then
        last_replay_look="$(date +%s)" || true
        if replay_due && [ -n "$(pending_replays)" ]; then
            echo "continuous-fuzz: a held budget expiry waits for its quiet replay; each slot stops after its current window"
            : > "$drain"
            wait $pids || true
            run_replays
            rm -f "$drain"
            exec "$root/helpers/continuous-fuzz.sh"
        fi
    fi
    [ "$follow_every" -gt 0 ] || continue
    [ $(($(date +%s) - last_look)) -ge "$follow_every" ] || continue
    # `|| true` as at the tick sleep: a stop that kills `date` must reach the TERM trap, not set -e.
    last_look="$(date +%s)" || true
    if said="$(python3 -I "$root/helpers/fuzz-follow-main.py" look 2>&1)"; then
        echo "continuous-fuzz: main is at $said with its required checks green; each slot stops after its current window"
        : > "$drain"
        wait $pids || true
        # The drain for the move is the replay's too, when one is due.
        if replay_due && [ -n "$(pending_replays)" ]; then run_replays; fi
        python3 -I "$root/helpers/fuzz-follow-main.py" apply "$said" || {
            rm -f "$drain"
            echo "continuous-fuzz: the move to $said was refused; exiting so systemd restarts the supervisor at the commit it has" >&2
            exit 1
        }
        rm -f "$drain"
        # git replaced this file with a new one rather than rewriting it, so the running shell still
        # reads the old text until this line.
        exec "$root/helpers/continuous-fuzz.sh"
    elif [ "$said" != "$last_said" ]; then
        echo "continuous-fuzz: staying at $(git -C "$root" rev-parse --short=12 HEAD): $said"
        last_said="$said"
    fi
done
# A worker that ended for a stop ends with 0; give the supervisor's own trap the moment it needs.
sleep 1
kill $pids 2>/dev/null || true
exit 1
