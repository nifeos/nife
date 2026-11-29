#!/bin/sh
# helpers/continuous-fuzz.sh: run the two x86_64 in-guest fuzz drivers for as long as the machine is
# up, a few guests at a time. The systemd unit helpers/systemd/nife-fuzz.service runs it.
#
#     helpers/continuous-fuzz.sh              run forever, 4 guests (NIFE_FUZZ_GUESTS)
#     helpers/continuous-fuzz.sh --once DRIVER SLOT   one sweep window, then print the verdict
#     helpers/continuous-fuzz.sh --check-kvm  say whether a window could start, and why not
#     helpers/continuous-fuzz.sh --ci SHARD   one bounded CI window of shard SHARD (0 to 3), then exit
#     helpers/continuous-fuzz.sh --replay COMMIT SHARD RED_AT   replay one red CI shard, then exit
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
# and after five in a row the supervisor exits non-zero so systemd restarts it.
#
# **A stop is not a failure.** TERM (or INT) to the supervisor, which is what `systemctl stop` sends,
# ends it with status 0 once every worker and the bounded runs under it have ended. The supervisor
# sends TERM down the tree itself, so a stop by hand reaches the guest as a stop by systemd does.
# A window cut short by the stop writes no row to windows.tsv and its log is removed: it is neither
# a finding nor infrastructure. Exiting 143 from a trap, as this script once did, is a failed unit;
# so is the supervisor's loop seeing its workers gone, which is why a worker that ends for a stop
# ends with 0 and the supervisor leaves through its own trap.
#
# **The disk is bounded.** Before each window, and before each look at main or for a red shard,
# the supervisor checks the free space on the filesystem holding `$NIFE_FUZZ_HOME`. Below
# `NIFE_FUZZ_FREE_FLOOR_GIGABYTES` (default 20) no window starts and main is not followed; the
# supervisor writes one line when the space drops below the floor and one when it is back, and the
# slots wait without logging. Each slot's `target/` is cleared before its first build with a newer
# pinned toolchain, and before a window whenever it has grown past `NIFE_FUZZ_TARGET_CAP_GIGABYTES`
# (default 10), since cargo keeps the artifacts of every commit a slot built and removes none
# (`bound_target`). See nifeos/record:notes/fuzzing/continuous-host.md.
#
# **One CI shard (`--ci SHARD`).** A pull request's merge-queue entry runs four shards, two per
# driver (even shards `kernel-thread`, odd shards `confined`), each one window on the checkout it
# stands in. The first seed derives from the commit and the shard alone (`ci_first_seed`), below the
# supervisor's `base` so the two never repeat a seed, which makes a shard deterministic: the fuzz
# host replays a shard from a commit and a shard number and needs nothing else (`--ci-range SHARD`
# prints the driver and first seed it would sweep). **The CI log is public, so the guest's output
# never reaches it.** Its builds print as usual; the guest's output goes to a mode-700 directory that
# an exit trap removes, and a finding prints only a count, the shard, the commit and the line
# `the fuzz host replays this shard`. A clean shard prints its seed range, which the host publishes
# anyway. Exit codes: 0 clean, 1 a finding, 3 infrastructure (no KVM, a failed build, a guest that
# ended with no sign of a finding). See nifeos/record:notes/fuzzing/continuous-host.md.
#
# **A red CI shard is replayed here (`--replay`).** At most every `NIFE_FUZZ_REPLAY_EVERY` seconds
# (default 900; 0 turns it off) the supervisor runs `helpers/fuzz-red-shards.py look`, which reads
# the public run listings with no credential and queues each red `fuzz-guests` shard whose commit the
# clone's HEAD already contains. When it queues one, each slot stops after its current window and
# the supervisor re-executes itself; on every start it replays the queue before any slot starts, so
# the replay's guest never runs beside four others. A replay checks the commit out in `work/replay/`,
# takes the shard's driver and first seed from that commit's own `--ci-range`, and sweeps the
# shard's range once, as a window does. A reproduction is held like any other window (its log moves
# to `state/held/`, and its row carries a held class with the slot `replay`), so the filer files it
# with no change. A clean replay keeps no log and writes a `replay-clean` row, which the daily
# report counts by status. Its one printed line is a finding id and an age, or that it came back
# clean. An infrastructure failure goes back to the queue, three attempts in all.
#
# State, all under `$NIFE_FUZZ_HOME` (default `$HOME/fuzz`):
#   work/<slot>/            the slot's worktree
#   state/next-<slot>       the next first seed for the slot, replaced by rename (`write_seed`). A
#                           slot whose file is empty or not a number stops and writes no row.
#   state/windows.tsv       one row per window: utc, driver, slot, first, ran, ms, status, commit.
#                           status is ok, infrastructure, or one of the held classes: held-finding (a
#                           replay line), held-crash (a panic), held-hang (the bound), held-budget-expired
#                           (a wait ran out its tick budget, with or without a replay line).
#   state/held/             held logs (private)
#   state/toolchain-<slot>  the pinned toolchain the slot's `target/` was built with (`bound_target`)
#   logs/<slot>/            the last logs of clean windows (the newest 20)
#   work/replay/, logs/replay/   the replay's worktree, and its log while it runs (mode 700)
#   state/replay-queue, state/replay-seen.tsv   red shards to replay, and runs decided
#                           (helpers/fuzz-red-shards.py)
#   A replay's row has the slot `replay` and the status `replay-clean`, `infrastructure` or a
#   held class.
#
# Name: provisional, minted 2026-11-01 (UTC) by lane/continuous-fuzzing-host. calef has not ruled on it.
# `--replay`, the slot word `replay` and the status `replay-clean`: provisional, minted 2026-11-10
# (UTC) by lane milestone/1038-the-fuzz-host-replays-a-red-ci-shard. No architect has ruled on them.
# `--write-seed`, `write_seed`, `read_seed`, `park` and the status word `refused`: provisional, minted
# 2026-11-23 (UTC) by lane maintainer/fuzz-supervisor-empty-seed. No architect has ruled on them.
# `NIFE_FUZZ_FREE_FLOOR_GIGABYTES`, `NIFE_FUZZ_TARGET_CAP_GIGABYTES`, `--has-room`, `--bound-target`,
# `has_room`, `bound_target` and `state/toolchain-<slot>`: provisional, minted 2026-11-23 (UTC) by lane
# fuzz-host-disk-bound. No architect has ruled on them.

set -eu

root="$(cd "$(dirname "$0")/.." && pwd)"
home="${NIFE_FUZZ_HOME:-$HOME/fuzz}"
state="$home/state"
guests="${NIFE_FUZZ_GUESTS:-4}"
# One window asks for more seeds than 60 s of guest time can run, so the guest's own cap ends it.
ask=1000000
# A CI shard asks for less than its 100,000-seed block, so two shards never overlap.
ci_ask=100000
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
# How often, at most, the supervisor looks for a red CI fuzz shard to replay (seconds; 0 turns it
# off). Every look is one public API request.
replay_every="${NIFE_FUZZ_REPLAY_EVERY:-900}"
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
# before the next build there. $2 is the slot number, or `replay`, and names `state/toolchain-$2`.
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
        # The label is set before the echo, not by a case inside $( ): bash 3.2, a macOS host's
        # /bin/sh, reads a case pattern's `)` there as the end of the substitution.
        case "$2" in
            replay) label=replay ;;
            *) label="slot $2" ;;
        esac
        echo "continuous-fuzz: $label: cleared target/ before its next build: $why" >&2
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

# Read a window's verdict from its log and exit status, and set `status`, `ran` and `next`. The
# supervisor and the CI shard (`--ci`) share it, so a finding means one thing in both places.
classify() {
    log="$1"
    rc="$2"
    first="$3"
    ran=0
    status=ok
    next=$((first + 1))
    # The driver's own end line: `<n> seeds, <ms> ms (...)`.
    line="$(grep -E '(system call|confined) fuzzer: [0-9]+ seeds, ' "$log" | tail -1 || true)"
    replay="$(sed -n 's/.*replay: NIFE_[A-Z_]*=\([0-9][0-9]*\):1.*/\1/p' "$log" | head -1)"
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
# means the slot must stop: its seed file could not be read, or the seed after this window could not
# be recorded. A refused window that never started writes no row.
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

    classify "$log" "$rc" "$first"

    recorded=1
    write_seed "$slot" "$next" || recorded=0
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
        "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$driver" "$slot" "$first" "$ran" "$ms" "$status" "$commit" \
        >> "$state/windows.tsv"
    case "$status" in
        held-*) mv "$log" "$state/held/" ;;
        ok) ls -t "$home/logs/$slot"/*.log 2>/dev/null | tail -n +21 | xargs -r rm -f ;;
    esac
    # The row stands, since the window ran; the slot stops, since its next window would repeat it.
    [ "$recorded" -eq 1 ] || status=refused
    echo "$status"
}

# Stop a slot whose window was refused, loudly, and stay stopped until the supervisor drains for a
# move or a replay. A worker that exited instead would end the supervisor, and the four slots with
# it.
park() {
    echo "continuous-fuzz: slot $1 stopped: its seed file is unusable (see the line above); the other slots go on" >&2
    while [ ! -e "$drain" ] && [ "$stopping" -eq 0 ]; do sleep 10; done
    exit 0
}

# Print the pids of every process below $1.
# shellcheck disable=SC2329  # called from the stop trap
list_descendants() {
    ps -A -o pid= -o ppid= | awk -v root="$1" '
        { parent[$1] = $2 }
        END {
            mark[root] = 1
            grow = 1
            while (grow) {
                grow = 0
                for (p in parent) if (!(p in mark) && (parent[p] in mark)) { mark[p] = 1; grow = 1; print p }
            }
        }'
}

worker() {
    slot="$1"
    driver="$(slot_driver "$slot")"
    failures=0
    # A stop (TERM, or INT) is noted here and acted on between steps: the window in flight is told
    # too, through its own trap, and ends without a verdict.
    stopping=0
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

# The first seed of CI shard $1 on the commit at HEAD: 100,000 seeds per shard (a 60 s window runs
# about 27,000 at the measured rates), the commit's first 20 bits choosing among 20,000 blocks of four
# shards. The largest value is below 8.2e9, under the supervisor's `base`.
ci_first_seed() {
    head20="$(git -C "$root" rev-parse HEAD | cut -c1-5)"
    echo $((100000000 + (0x$head20 % 20000) * 400000 + $1 * 100000))
}

ci_shard_valid() {
    case "$1" in
        0|1|2|3) ;;
        *) echo "usage: $0 --ci SHARD (0 to 3)" >&2; return 2 ;;
    esac
}

# One CI shard. See the header. Every line printed to standard output is safe to publish.
ci_shard() {
    shard="$1"
    driver="$(slot_driver "$shard")"
    # shellcheck disable=SC2046  # two words, split on purpose
    set -- $(driver_test "$driver")
    filter="$1"
    var="$2"
    refuse_without_kvm || { echo "continuous-fuzz: shard $shard: infrastructure failure, no KVM" ; exit 3; }
    first="$(ci_first_seed "$shard")"
    commit="$(git -C "$root" rev-parse HEAD)"
    private="$(mktemp -d)"
    chmod 700 "$private"
    trap 'rm -rf "$private"' EXIT
    cd "$root"
    # The builds print compiler output only; no guest has run yet.
    "$root/helpers/qemu-bounded.sh" "$build_bound" cargo xtask initial-ramdisk-x86 \
        || { echo "continuous-fuzz: shard $shard: infrastructure failure, the archive did not build"; exit 3; }
    NIFE_INITIAL_RAMDISK="$PWD/target/initial-ramdisk-x86_64.img"
    NIFE_TEST_FILTER="$filter"
    NIFE_TEST_FILTER_ACROSS_IMAGES=1
    export NIFE_INITIAL_RAMDISK NIFE_TEST_FILTER NIFE_TEST_FILTER_ACROSS_IMAGES
    export "$var=$first:$ci_ask"
    "$root/helpers/qemu-bounded.sh" "$build_bound" cargo test -p system_tests --target x86_64-unknown-none \
        --no-run --message-format=json-render-diagnostics > "$private/build.json" \
        || { echo "continuous-fuzz: shard $shard: infrastructure failure, the test image did not build"; exit 3; }
    elf="$(sed -n '/"reason":"compiler-artifact"/{/"name":"system_tests"/s/.*"executable":"\([^"]*\)".*/\1/p;}' "$private/build.json" | tail -1)"
    [ -n "$elf" ] || { echo "continuous-fuzz: shard $shard: infrastructure failure, no test executable"; exit 3; }
    # From here the guest speaks, and only the private file hears it.
    set +e
    "$root/helpers/qemu-bounded.sh" "$bound" ./helpers/qemu-runner-x86_64.sh "$elf" -accel kvm \
        > "$private/guest.log" 2>&1
    rc=$?
    set -e
    classify "$private/guest.log" "$rc" "$first"
    case "$status" in
        ok)
            echo "continuous-fuzz: shard $shard ($driver) clean at $commit: $ran seeds from $first"
            ;;
        held-*)
            echo "continuous-fuzz: 1 finding in shard $shard at commit $commit; the fuzz host replays this shard"
            exit 1
            ;;
        *)
            echo "continuous-fuzz: shard $shard: infrastructure failure, the guest ended without a verdict (its output is withheld)"
            exit 3
            ;;
    esac
}

# The age of a red shard, from its time in seconds since the epoch, in the filer's form (42m, 5h, 3d).
age_of() {
    a=$(($(date +%s) - $1))
    [ "$a" -ge 0 ] || a=0
    if [ "$a" -lt 3600 ]; then echo "$((a / 60))m"
    elif [ "$a" -lt 172800 ]; then echo "$((a / 3600))h"
    else echo "$((a / 86400))d"; fi
}

# Replay CI shard $2 of commit $1, which went red at $3 (seconds since the epoch). See the header.
# Prints one line, and sets `status`. Every line printed is safe for the journal: a reproduction
# prints a finding id and an age, never the commit, the shard, a seed or anything the guest said.
replay() {
    commit="$1"
    shard="$2"
    red_at="$3"
    status=infrastructure
    case "$commit" in
        *[!0-9a-f]*) echo "continuous-fuzz: replay refused: not a full commit id"; return 0 ;;
    esac
    [ "${#commit}" -eq 40 ] || { echo "continuous-fuzz: replay refused: not a full commit id"; return 0; }
    ci_shard_valid "$shard" 2>/dev/null || { echo "continuous-fuzz: replay refused: no such shard"; return 0; }
    # Only a commit the clone already holds, and the clone moves only as fuzz-follow-main.py allows.
    git -C "$root" merge-base --is-ancestor "$commit" HEAD 2>/dev/null \
        || { status=not-on-main; echo "continuous-fuzz: replay refused: the clone's HEAD does not contain the commit"; return 0; }
    refuse_without_kvm || { echo "continuous-fuzz: replay: infrastructure failure, no KVM"; return 0; }
    dir="$home/work/replay"
    mkdir -p "$state/held" "$home/work"
    chmod 700 "$state/held"
    if [ -d "$dir" ]; then
        git -C "$dir" checkout --quiet --force --detach "$commit" || { echo "continuous-fuzz: replay: infrastructure failure, the checkout failed"; return 0; }
    else
        git -C "$root" worktree add --quiet --detach "$dir" "$commit" >/dev/null || { echo "continuous-fuzz: replay: infrastructure failure, the checkout failed"; return 0; }
    fi
    # The commit's own script names its shard's driver and first seed, so the range is the one the
    # job swept even if this script's derivation changes later.
    # shellcheck disable=SC2046  # two words, split on purpose
    set -- $(cd "$dir" && sh helpers/continuous-fuzz.sh --ci-range "$shard" 2>/dev/null)
    driver="${1:-}"
    first="${2:-}"
    case "$driver:$first" in
        kernel-thread:[0-9]*|confined:[0-9]*) ;;
        *) echo "continuous-fuzz: replay: infrastructure failure, the commit names no range for its shard"; return 0 ;;
    esac
    bound_target "$dir" replay
    # The guest's output stays in a directory only this account can read until it is classified.
    private="$home/logs/replay"
    mkdir -p "$private"
    chmod 700 "$private"
    log="$private/$(date -u +%Y%m%dT%H%M%SZ)-$first.log"
    start="$(date +%s)"
    set +e
    sweep "$dir" "$driver" "$first" "$ci_ask" "replay of CI shard $shard" > "$log" 2>&1
    rc=$?
    set -e
    ms=$((($(date +%s) - start) * 1000))
    classify "$log" "$rc" "$first"
    [ "$status" != ok ] || status="replay-clean"
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
        "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$driver" replay "$first" "$ran" "$ms" "$status" \
        "$(git -C "$dir" rev-parse --short HEAD)" >> "$state/windows.tsv"
    case "$status" in
        held-*)
            # The finding id is the filer's: the first 16 hexadecimal digits of the log's SHA-256.
            id="$(sha256sum "$log" 2>/dev/null || shasum -a 256 "$log")"
            id="$(echo "$id" | cut -c1-16)"
            mv "$log" "$state/held/"
            echo "continuous-fuzz: replay held finding $id (red $(age_of "$red_at") ago)"
            ;;
        replay-clean)
            rm -f "$log"
            echo "continuous-fuzz: replay of a red CI shard came back clean"
            ;;
        *)
            rm -f "$log"
            echo "continuous-fuzz: replay: infrastructure failure, the guest ended without a verdict (its output is withheld)"
            ;;
    esac
}

# Replay every shard in the queue, oldest first, while no slot runs. A line leaves the queue once its
# replay ends; an infrastructure failure goes back to the end of the queue, three attempts in all.
run_replays() {
    queue="$state/replay-queue"
    while [ -s "$queue" ]; do
        # The queue keeps its lines; the next start replays them.
        has_room || { echo "continuous-fuzz: no replay while free space is below the $free_floor GB floor; the queue keeps its shards" >&2; return 0; }
        # shellcheck disable=SC2046  # four words, split on purpose
        set -- $(head -1 "$queue")
        sed 1d "$queue" > "$queue.tmp"
        line_attempts="${4:-0}"
        replay "${1:-}" "${2:-}" "${3:-0}"
        if [ "$status" = infrastructure ] && [ "$line_attempts" -lt 2 ]; then
            echo "$1 $2 $3 $((line_attempts + 1))" >> "$queue.tmp"
        fi
        mv "$queue.tmp" "$queue"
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

if [ "${1:-}" = --ci-range ]; then
    [ $# -eq 2 ] || { echo "usage: $0 --ci-range SHARD" >&2; exit 2; }
    ci_shard_valid "$2" || exit 2
    echo "$(slot_driver "$2") $(ci_first_seed "$2")"
    exit 0
fi

if [ "${1:-}" = --ci ]; then
    [ $# -eq 2 ] || { echo "usage: $0 --ci SHARD" >&2; exit 2; }
    ci_shard_valid "$2" || exit 2
    ci_shard "$2"
    exit 0
fi

if [ "${1:-}" = --replay ]; then
    [ $# -eq 4 ] || { echo "usage: $0 --replay COMMIT SHARD RED_AT" >&2; exit 2; }
    mkdir -p "$state"
    replay "$2" "$3" "$4"
    exit 0
fi

if [ "${1:-}" = --once ]; then
    ensure_toolchain || exit 1
    refuse_without_kvm || exit 1
    [ $# -eq 3 ] || { echo "usage: $0 --once DRIVER SLOT" >&2; exit 2; }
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
# A red CI shard waiting from the last look (or from before a restart) is replayed before any slot
# starts, so the replay's guest never runs beside four others.
run_replays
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
            # shellcheck disable=SC2046  # a list of pids, split on purpose
            kill -TERM $(list_descendants "$p") "$p" 2>/dev/null || true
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
[ "$replay_every" -eq 0 ] || [ "$replay_every" -ge "$tick" ] || tick="$replay_every"
last_look=0
last_replay_look=0
last_said=""
last_replay_said=""
low=0
alive=1
while [ "$alive" -eq 1 ]; do
    sleep "$tick"
    for p in $pids; do
        kill -0 "$p" 2>/dev/null || alive=0
    done
    [ "$alive" -eq 1 ] || continue
    # Below the floor the slots wait before their next window, and neither look runs: a move or a
    # replay would start a build, and a newer pin would install a toolchain.
    if has_room; then
        [ "$low" -eq 0 ] || echo "continuous-fuzz: free space under $home is back above the $free_floor GB floor; windows resume"
        low=0
    else
        [ "$low" -eq 1 ] || echo "continuous-fuzz: free space under $home is below the $free_floor GB floor (NIFE_FUZZ_FREE_FLOOR_GIGABYTES); no window starts and main is not followed until it rises" >&2
        low=1
        continue
    fi
    if [ "$replay_every" -gt 0 ] && [ $(($(date +%s) - last_replay_look)) -ge "$replay_every" ]; then
        last_replay_look="$(date +%s)"
        if said="$(python3 -I "$root/helpers/fuzz-red-shards.py" look 2>&1)"; then
            echo "continuous-fuzz: $said; each slot stops after its current window"
            : > "$drain"
            wait $pids || true
            rm -f "$drain"
            # The new supervisor replays the queue before it starts any slot.
            exec "$root/helpers/continuous-fuzz.sh"
        elif [ "$said" != "$last_replay_said" ]; then
            echo "continuous-fuzz: no replay: $said"
            last_replay_said="$said"
        fi
    fi
    [ "$follow_every" -gt 0 ] || continue
    [ $(($(date +%s) - last_look)) -ge "$follow_every" ] || continue
    last_look="$(date +%s)"
    if said="$(python3 -I "$root/helpers/fuzz-follow-main.py" look 2>&1)"; then
        echo "continuous-fuzz: main is at $said with its required checks green; each slot stops after its current window"
        : > "$drain"
        wait $pids || true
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
