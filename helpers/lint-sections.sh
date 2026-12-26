#!/bin/sh
#
# helpers/lint-sections.sh: run script/lint's sections one at a time, keep going past a failure,
# and fail at the end if any section failed.
#
#     helpers/lint-sections.sh <lint script> all|no-cargo|clippy|quick
#     helpers/lint-sections.sh <lint script> --section <id|name>
#
# `script/lint` calls this; you do not. Each section is the preamble plus the text from its
# `echo "==> ` header to the next one, as helpers/lint-no-cargo.awk splits them, run in a fresh `sh`
# with $0 naming the lint script. A failing section prints what it always printed, the next section
# runs anyway, and a summary at the end names every section that failed.
#
# Why not stop at the first failure. On 2026-10-18 (UTC) 16 lanes ran lint 178 times and 74 runs
# failed. 25 of those failures were already in the tree at the run before, so a lane learned one
# problem per run. nifeos/record:notes/lint-cost-2026-10-18.md has the counts.
#
# **The verdict is the fail-fast verdict.** A run passes exactly when every section passes, which
# is when the old single `set -e` script passed: a section that would have been skipped after an
# earlier failure can only add failures to a run that already fails. A `--no-cargo` run of this
# tree's own `script/lint` also fails, on `CEILING_HOST`, when its CPU total is over the ceiling in
# `helpers/lint_time_ratchet.py` or when the branch raises that ceiling over its merge base with
# `origin/main`, after every section passed, while fixtures, `quick`, `section`, `clippy` and `all`
# do not check it. Each section runs in order,
# so a section that reads a file an earlier one wrote (the uefi_loader clippy passes read the
# kernels the section before them builds) still finds it. A section cannot see an earlier one's
# shell variables, so anything two sections share belongs in the preamble; a section that breaks
# that rule fails here, loudly, in every run. helpers/lint-sections-selftest.sh holds the verdict
# to fail-fast's across every combination of planted failures.
#
# `no-cargo` runs only the sections `--no-cargo` keeps, with LINT_NO_CARGO=1. `clippy` stops after
# the section that carries the `--clippy` cut, which is where `script/lint --clippy` stopped.
#
# `--section <id|name>` runs the one section whose `# lint-id: SLUG` marker or exact name (the text
# after `==> `) matches, with the preamble and the environment `all` gives it, and the same summary,
# time line and CSV row (mode `section`). No match, or a name two sections share, is an error and
# runs nothing. `script/lint --section` passes through to it. The verdict is that section's alone,
# so it never stands in for a full run, and it leaves no pre-push marker.
#
# `quick` runs only the sections that carry a `# lint-quick` comment line, with LINT_NO_CARGO=1 (so
# none of them may run cargo). It is the pre-flight `script/lint --quick` names: the cheap checks a
# lane's first run fails most often, run before the full run. It covers fewer sections than any
# other mode and never stands in for one.
#
# # Running sections side by side
#
# **At most NIFE_LINT_JOBS sections run at once, each with a share of the machine's memory.** The
# default takes a quarter of the cores, at most 16, and never more than the memory it may use pays
# for at one compiler process per GiB (helpers/memory-available-mib.sh), so a laptop
# with a few cores runs them one at a time exactly as before (ci.yml's `lint` job sets 3), and a
# host short of memory for its core count asks for fewer sections than the cores alone would. Each
# section's cargo then builds with its share of that budget (`CARGO_BUILD_JOBS`, unless the caller
# set one). The run's first line names the count and where it came from, and a section the kernel
# kills for memory says so instead of reading as a clippy finding. `NIFE_LINT_JOBS=1` is the old
# loop, byte for byte: in order, each section's output straight to the terminal. Above 1:
#
# The memory half arrived in #4968. Until then the count came from the cores alone and every section
# handed cargo all of them, so an 80-core host with a cold tree asked for hundreds of compiler
# processes at once, the machine ran out of memory, and the kernel killed sections with SIGKILL
# under a clippy `==>` line, which reads as a lint failure about the diff.
#
# - **Output is replayed in plan order.** Each section writes to a file of its own, and this script
#   prints the files in order, each section's lines together under its own `==>` line. The head of
#   the plan has its `==>` line printed the moment it starts, so a run that hangs still ends on the
#   `==>` line of the section it hangs in, which is what script/ci-log-baseline reads. A section's
#   stderr is merged into its stdout in the replay; the failure summary still goes to stderr.
# - **Lanes.** A section may carry `# lint-lane: NAME`. Sections of one lane run in order, one at a
#   time; lanes and the sections in no lane (the pool) run side by side. A cargo section is in lane
#   `main` unless it says otherwise, because cargo holds one lock on its build directory and two
#   cargo sections in a directory only queue. script/lint declares them: one per target triple's
#   clippy passes, one for rustdoc, one for the uefi_loader builds and one for each workspace that
#   has a target directory of its own.
# - **Build directories.** At 4 or more jobs a section that carries `# lint-target-dir: NAME`
#   builds into target/lint-lanes/NAME, so lanes that would have queued on cargo's lock do not. The
#   saved clippy diagnostics stay in target/lint-clippy, so the lint ratchet reads the same files.
#   Below 4 jobs every section shares `target/`, as it always did. The lanes whose sections carry a
#   target directory then run as the one lane `main`, in plan order, because they would only queue
#   on cargo's lock while holding a job each; a section that waits for one of those lanes waits for
#   `main`. A section that names a file under target/ reads ${CARGO_TARGET_DIR:-$PWD/target}.
# - **Waits.** `# lint-waits-for: LANE[,LANE]` holds a section back until every earlier section of
#   those lanes has ended. The lint ratchet reads what the clippy lanes saved, so it waits for them.
#   A section that reads another's output and does not say so fails here, loudly, in every run
#   that overlaps them, which is the same rule as for shell variables.
# - **The verdict does not move.** Every planned section runs whatever fails, and the run passes
#   exactly when every section passes, in any order and at any job count. The selftest holds the
#   verdict to fail-fast's under 1 and 4 jobs. A wrong lane costs time, never a verdict.
# - **CPU time.** Each section's user plus system seconds, from `times` in a subshell that ran only
#   that section, print as `lint-section-cpu: NAME SECONDS` and in the table's second column. A
#   check that spreads over every core (`git grep`) shows a CPU figure far above its wall figure.
#
# **A passing run leaves the pre-push hook's marker.** `all` and `no-cargo` runs of this tree's own
# script/lint that pass whole, on a tree that did not move during the run, write the marker
# helpers/pre-push-lint-cache.sh keys, so a push that follows skips the run it would repeat. The
# `all` run's sections include the hook's sections. An `all` run does not check the CPU ceiling, and
# a marker from an `all` run skips the ceiling check; CI's `lint` job runs `script/lint` in mode
# `all`, so CI does not hold the ceiling. A fixture lint script (the selftests') never writes one.
#
# **HUP, INT and TERM end the run** with 128 plus the signal's number: every process the run started
# is ended, so the heavy-job slot and the ledger ticket they inherited are free when this exits, and
# the temporary directory is removed once. BUGS: a process that moved itself under pid 1 before the
# signal is not a descendant any more and keeps running.
#
# This script times each section in whole seconds around its `sh -c`. As a section completes, one
# line names it and its seconds, so the cost appears where the run's own output already flows:
#
#     lint-section-time: clippy: host crates + xtask 187
#
# A section still running, or one the run never reached, shows as the absence of its line. The
# table at the end sorts the sections that ran slowest first, beside the failure summary and the
# verdict. The lines carry no `==>`, so the log readers that attribute a lint job by its last
# `==>` marker (script/ci-log-baseline, helpers/hang_evidence.py) see nothing new.
#
# One row per section also lands in a CSV outside this repository, on script/effort's precedent
# (the collector must write from a launchd run without touching a worktree). The default is
# ~/.local/share/nife/lint-section-times.csv; NIFE_LINT_TIMES overrides it. Columns, in order, with
# no header row, because two lint runs share this machine and a create-time header would race:
# date (UTC), host, mode, section, seconds, exit. The host is `hostname`'s output at write time,
# unquoted: a base-system hostname is letters, digits, hyphens and dots, so it never carries the
# comma the name can, and the name stays quoted CSV-style so a comma inside it reads as part of the
# name. helpers/lint-sections-selftest.sh plants a comma in a section name so the quoting stays
# provably correct. A machine adopts the logging by pulling main and running lint: there is no
# setup step, the CSV is per machine by design, and the host column keeps a row attributable when
# files from several machines are combined later. The whole path stays /bin/sh over base-system
# tools (`date`, `hostname`, `sed`), no python: a machine whose python is too old for lint's own
# sections must still log its section times. A directory that cannot be created, or a write that
# fails, is skipped silently: these rows are a measurement, and writing one must never change the
# verdict. helpers/lint-sections-selftest.sh holds all of this, including the unwritable case. The
# rows carry the per-section wall time that nifeos/record:notes/lint-cost-2026-10-18.md does not; what they mean
# and where they should land once a week of them exists is that note's maintainer call, not this
# script's.
#
# Name: provisional, minted 2026-10-19 (UTC) by lane maintainer/lint-cost.

set -u
lint_self=$1
mode=$2
if [ "$mode" = --section ]; then
    mode=section
    want=${3:-}
    case $want in
    '' | -)
        echo "lint-sections: --section needs a section id (its # lint-id: slug) or exact name" >&2
        exit 2
        ;;
    esac
fi
root="$(cd "$(dirname "$0")/.." && pwd)"
dir="$(mktemp -d "${TMPDIR:-/tmp}/lint-sections.XXXXXX")" || exit 1
# A section holds the heavy-job slot and ledger ticket on descriptors it inherited, so ending this
# shell alone would keep both until the section ended.
. "$root/vendor/crate-workflows/helpers/end-descendants.sh"
on_signal() {
    trap '' HUP INT TERM
    end_descendants
    exit "$1"
}
trap 'rm -rf "$dir"' EXIT
trap 'on_signal 129' HUP
trap 'on_signal 130' INT
trap 'on_signal 143' TERM
awk -v mode=split -v dir="$dir" -f "$root/helpers/lint-no-cargo.awk" "$lint_self" || exit 1

if [ "$mode" = no-cargo ] || [ "$mode" = quick ]; then
    LINT_NO_CARGO=1
    export LINT_NO_CARGO
fi
LINT_SECTION=1
export LINT_SECTION

# How many sections may run at once, and how many compiler processes each one's cargo may start.
# See "Running sections side by side" in the header.
cpus=$(getconf _NPROCESSORS_ONLN 2>/dev/null) || cpus=1
case $cpus in
'' | *[!0-9]* | 0) cpus=1 ;;
esac

# The core count alone sized this until #4968, and that is how a 16-section run killed itself: each
# of the 16 sections handed cargo every core, so on a cold tree the run asked for hundreds of rustc
# processes at once, memory ran out, and the kernel ended sections with SIGKILL under a clippy `==>`
# line, which reads as a lint failure. Memory holds it now.
#
# One rustc peaks at 384 MiB on a cold clippy pass of this workspace (the largest single compiler
# process, measured 2026-12-16 UTC), so the run may have one compiler process per 1024 MiB of the
# memory it may use, which leaves room beside them for cargo, the linkers and the sections that are
# not cargo. A host whose memory cannot be read keeps the core count, which is what it had before.
rustc_mib=1024
rustc_total=$cpus
if mem_mib=$("$root/helpers/memory-available-mib.sh" 2>/dev/null) && [ "$mem_mib" -gt 0 ] 2>/dev/null; then
    by_memory=$((mem_mib / rustc_mib))
    [ "$by_memory" -ge 1 ] || by_memory=1
    if [ "$by_memory" -lt "$rustc_total" ]; then
        rustc_total=$by_memory
        memory_rule="$mem_mib MiB to use, one compiler process each"
    else
        memory_rule="$mem_mib MiB to use, all $cpus cores"
    fi
else
    memory_rule="memory unreadable, so the cores alone"
fi

# The section count never exceeds that budget, so one section always has at least one compiler
# process of its own.
jobs=${NIFE_LINT_JOBS:-}
if [ -z "$jobs" ]; then
    jobs=$((cpus / 4))
    [ "$jobs" -ge 1 ] || jobs=1
    [ "$jobs" -le 16 ] || jobs=16
    [ "$jobs" -le "$rustc_total" ] || jobs=$rustc_total
    jobs_rule="a quarter of $cpus cores, at most 16, and $memory_rule"
else
    jobs_rule="NIFE_LINT_JOBS, over $memory_rule"
fi
case $jobs in
'' | *[!0-9]* | 0) jobs=1 ;;
esac

# Each section's cargo builds with its share of that budget, because cargo's own default is every
# core for every invocation, and sixteen of those at once is the storm this bounds.
if [ -z "${CARGO_BUILD_JOBS:-}" ]; then
    cargo_jobs=$((rustc_total / jobs))
    [ "$cargo_jobs" -ge 1 ] || cargo_jobs=1
    CARGO_BUILD_JOBS=$cargo_jobs
    export CARGO_BUILD_JOBS
    cargo_rule="$cargo_jobs per section"
else
    cargo_rule="$CARGO_BUILD_JOBS per section, from the environment"
fi

# Where the per-section rows go (see the header). The directory is created once, here: a failed
# creation empties the file name, and every per-section write then skips, so the loop below never
# repeats the decision.
lint_times_default="${HOME:-}/.local/share/nife/lint-section-times.csv"
lint_times_file=${NIFE_LINT_TIMES:-$lint_times_default}
if ! mkdir -p "$(dirname "$lint_times_file")" 2>/dev/null; then
    lint_times_file=""
fi

tab="$(printf '\t')"

# --section: find the one section to run, before the plan is built.
match=""
if [ "$mode" = section ]; then
    match=$(awk -F"$tab" -v want="$want" '
        NR == FNR { slug[$1] = $2; next }
        slug[$1] == want || $7 == want { print $1 }' "$dir/ids" "$dir/index")
    case $match in
    '')
        echo "lint-sections: no section has the id or exact name \"$want\"; script/lint --quick --list and helpers/lint-section-index.tsv name them" >&2
        exit 2
        ;;
    *"
"*)
        echo "lint-sections: more than one section matches \"$want\":" >&2
        echo "$match" >&2
        exit 2
        ;;
    esac
fi

# The plan: the sections this run covers, in order, one `id lane waits name` line each. `no-cargo`
# drops the cargo sections, `quick` keeps the sections that carry a lint-quick marker, and `clippy`
# stops after the section that carries the `--clippy` cut, which is where `script/lint --clippy`
# stopped.
: >"$dir/plan"
while IFS="$tab" read -r id keep lane waits quick tdir name <&3; do
    if { [ "$mode" = no-cargo ] || [ "$mode" = quick ]; } && [ "$keep" = 0 ]; then
        continue
    fi
    if [ "$mode" = quick ] && [ "$quick" != 1 ]; then
        continue
    fi
    if [ "$mode" = section ] && [ "$id" != "$match" ]; then
        continue
    fi
    printf '%s\t%s\t%s\t%s\t%s\n' "$id" "$lane" "$waits" "$tdir" "$name" >>"$dir/plan"
    if [ "$mode" = clippy ] && grep -q '"--clippy"' "$dir/$id"; then
        break
    fi
done 3<"$dir/index"

# Below 4 jobs every lane without its own workspace shares target/, so cargo holds one lock there
# and each lane whose sections carry a target directory would queue on it while holding a job. Fold
# those lanes into `main`, in plan order, so the pool is not left waiting behind them, and make a
# section that waited for one of them wait for `main`.
if [ "$jobs" -ge 2 ] && [ "$jobs" -le 3 ]; then
    awk -F"$tab" -v OFS="$tab" '
        NR == FNR { if ($2 != "-" && $4 != "-") folded[$2] = 1; next }
        {
            if ($2 in folded) $2 = "main"
            if ($3 != "-") {
                left = ""
                seen = ","
                n = split($3, name, ",")
                for (i = 1; i <= n; i++) {
                    lane = name[i]
                    if (lane in folded) lane = "main"
                    if (index(seen, "," lane ",")) continue
                    seen = seen lane ","
                    left = (left == "") ? lane : left "," lane
                }
                $3 = (left == "") ? "-" : left
            }
            print
        }' "$dir/plan" "$dir/plan" >"$dir/plan.folded"
    mv "$dir/plan.folded" "$dir/plan"
fi

# Run one section in a fresh shell and record how it ended in $dir/done.<id>: exit status, whole
# seconds of wall time, CPU seconds the section's processes used (user plus system, from `times`
# in a subshell that has run nothing else), and the UTC time it ended. The file appears whole or
# not at all, so a reader that sees it sees all of it.
run_section() {
    id=$1  # $2: the section's own build directory name, or -
    cat "$dir/preamble" "$dir/$id" >"$dir/run.$id"
    start=$(date +%s)
    (
        # A section with its own build directory gets it when the run has the cores for several
        # cargo builds at once (see the header); otherwise every section shares target/.
        if [ "$jobs" -ge 4 ] && [ "$2" != - ]; then
            CARGO_TARGET_DIR="$root/target/lint-lanes/$2"
            export CARGO_TARGET_DIR
        fi
        sh -c 'lint_tmp=$1; shift; . "$lint_tmp"' "$lint_self" "$dir/run.$id" 4>&-
        status=$?
        times >"$dir/times.$id" 2>/dev/null || :
        exit "$status"
    )
    status=$?
    secs=$(($(date +%s) - start))
    cpu=$(sed -n 2p "$dir/times.$id" 2>/dev/null | awk '{
        for (i = 1; i <= 2; i++) { split($i, a, "m"); t += a[1] * 60 + a[2] }
        printf "%.1f", t }')
    printf '%s %s %s %s\n' "$status" "$secs" "${cpu:-0.0}" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
        >"$dir/done.$id.tmp"
    mv "$dir/done.$id.tmp" "$dir/done.$id"
}

ran=0
failed=""
times=""
wall_start=$(date +%s)

# The pass marker the pre-push hook reads (helpers/pre-push-lint-cache.sh), keyed before the first
# section starts, in the background so the key costs the run nothing. A run of every section, or of
# the no-cargo sections, that passes whole on a tree that did not move leaves the marker, so a push
# that follows skips a run it would repeat. `quick` and `clippy` cover fewer sections than the hook
# does and leave none.
marker_key_before=""
# Only for this tree's own script/lint: a fixture lint script (the selftests') passing says nothing
# about the tree and must never leave a marker.
key_pid=""
case "$mode" in
all | no-cargo)
    if [ "$lint_self" = "$root/script/lint" ]; then
        "$root/helpers/pre-push-lint-cache.sh" key >"$dir/key.before" 2>/dev/null &
        key_pid=$!
    fi
    ;;
esac

# What a finished section adds to the run: the time lines, the CSV row, the failure list.
account() {
    id=$1
    name=$2
    read -r status secs cpu stamp <"$dir/done.$id"
    ran=$((ran + 1))
    if [ "$status" -ne 0 ]; then
        failed="$failed  $name (exit $status)
"
        # 137 is 128 plus SIGKILL, which on this host is what the kernel's out-of-memory killer
        # sends. Clippy prints nothing for it, so without this the section reads as a lint finding
        # about the diff (#4968).
        if [ "$status" -eq 137 ]; then
            echo "lint-section: $name was killed with SIGKILL: the kernel ended it for memory, not" \
                "a clippy finding. Run again with fewer sections or fewer compiler processes," \
                "free memory on the machine, or both." >&2
        fi
    fi
    echo "lint-section-time: $name $secs"
    echo "lint-section-cpu: $name $cpu"
    times="$times$secs$tab$cpu$tab$name
"
    if [ -n "$lint_times_file" ]; then
        # The subshell keeps a redirect failure (a full disk, a file that lost its permission)
        # inside its own stderr: the row is skipped silently, and the verdict carries on.
        (printf '%s,%s,%s,"%s",%s,%s\n' "$stamp" \
            "$(hostname)" "$mode" \
            "$(printf '%s' "$name" | sed 's/"/""/g')" "$secs" "$status" \
            >>"$lint_times_file") 2>/dev/null || :
    fi
}

# The count and the width it came from, before the first `==>` line, so a run that dies of memory
# says what it was allowed, not just that a section failed.
at_once="up to $jobs sections at once"
[ "$jobs" -gt 1 ] || at_once="one section at a time"
echo "lint: $at_once ($jobs_rule); cargo $cargo_rule"

if [ "$jobs" -le 1 ]; then
    # One at a time, in order, each section's output straight to the terminal: exactly what this
    # script did before sections could overlap.
    while IFS="$tab" read -r id lane waits tdir name <&3; do
        # Waited for rather than run in the foreground, where a signal's trap would not start until
        # the section ended.
        run_section "$id" "$tdir" <&0 &
        wait "$!"
        account "$id" "$name"
    done 3<"$dir/plan"
else
    # Side by side. Lanes run side by side and each runs its own sections in order; sections in no
    # lane are the pool and start in plan order. At most $jobs sections run at any moment, counted
    # by tokens in a FIFO. Output goes to a file per section and is replayed below in plan order,
    # so a log reads as it always has, with each section's lines together under its `==>` line.
    mkfifo "$dir/tokens"
    exec 4<>"$dir/tokens"
    n=0
    while [ "$n" -lt "$jobs" ]; do
        echo >&4
        n=$((n + 1))
    done

    # Wait for every earlier section of the lanes named in $1 (comma separated, or `-`).
    wait_for() {
        for lane_name in $(printf '%s' "$1" | tr , ' '); do
            [ "$lane_name" != - ] || continue
            [ -f "$dir/lane.$lane_name" ] || continue
            while read -r dep <&6; do
                [ "$dep" -lt "$2" ] || break
                while [ ! -e "$dir/done.$dep" ]; do
                    [ -d "$dir" ] || exit 1
                    sleep 0.1
                done
            done 6<"$dir/lane.$lane_name"
        done
    }
    run_into_file() {
        wait_for "$2" "$1"
        run_section "$1" "$3" >"$dir/out.$1" 2>&1 </dev/null
    }

    : >"$dir/lane.-"
    while IFS="$tab" read -r id lane waits tdir name <&3; do
        printf '%s\n' "$id" >>"$dir/lane.$lane"
    done 3<"$dir/plan"

    # Each named lane, in the order its first section appears, so the lane that starts first
    # (the cargo sections, which hold the build lock and take longest) gets the first tokens.
    for lane_name in $(awk -F"$tab" '$2 != "-" && !seen[$2]++ { print $2 }' "$dir/plan"); do
        (
            while read -r id <&5; do
                waits=$(awk -F"$tab" -v id="$id" '$1 == id { print $3 }' "$dir/plan")
                tdir=$(awk -F"$tab" -v id="$id" '$1 == id { print $4 }' "$dir/plan")
                read -r _ <&4
                run_into_file "$id" "$waits" "$tdir"
                echo >&4
            done 5<"$dir/lane.$lane_name"
        ) &
    done
    (
        while read -r id <&5; do
            waits=$(awk -F"$tab" -v id="$id" '$1 == id { print $3 }' "$dir/plan")
            tdir=$(awk -F"$tab" -v id="$id" '$1 == id { print $4 }' "$dir/plan")
            read -r _ <&4
            (
                run_into_file "$id" "$waits" "$tdir"
                echo >&4
            ) &
        done 5<"$dir/lane.-"
        wait
    ) &

    # Replay. The section at the head of the plan has its `==>` line printed as soon as it has
    # one, so a run that hangs still names the section it hangs in, as the log readers expect
    # (script/ci-log-baseline takes the last `==>` line).
    while IFS="$tab" read -r id lane waits tdir name <&3; do
        while [ ! -s "$dir/out.$id" ] && [ ! -e "$dir/done.$id" ]; do sleep 0.1; done
        if [ -s "$dir/out.$id" ]; then
            head -n 1 "$dir/out.$id"
        fi
        while [ ! -e "$dir/done.$id" ]; do sleep 0.1; done
        tail -n +2 "$dir/out.$id"
        account "$id" "$name"
    done 3<"$dir/plan"
    wait
fi
wall=$(($(date +%s) - wall_start))

if [ "$mode" = clippy ] && [ "$ran" -gt 0 ]; then
    echo "==> clippy-only mode: the rest of lint still runs before any report or merge"
fi

if [ "$ran" -gt 0 ]; then
    echo "lint: seconds per section, slowest first ($ran sections; wall seconds, then CPU seconds)"
    printf '%s' "$times" | sort -rn | awk -F"$tab" '{ printf "%6d %7s  %s\n", $1, $2, $3 }'
    printf '%s' "$times" | awk -F"$tab" -v wall="$wall" -v jobs="$jobs" '
        { s += $1; c += $2 }
        END { printf "lint: %d s wall, %d s of sections added up, %.0f s CPU, up to %d at once\n",
              wall, s, c, jobs }'
fi

if [ -n "$failed" ]; then
    count="$(printf '%s' "$failed" | grep -c .)"
    echo "" >&2
    echo "lint: $count of $ran sections failed. Each one's own output is above its name's ==> line:" >&2
    printf '%s' "$failed" >&2
    exit 1
fi
if [ "$lint_self" = "$root/script/lint" ] && [ "$mode" = no-cargo ]; then
    cpu_total="$(printf '%s' "$times" | awk -F"$tab" '{ c += $2 } END { printf "%.0f", c }')"
    status=0
    python3 "$root/helpers/lint_time_ratchet.py" --check "$cpu_total" 2>"$dir/ceiling.err" || status=$?
    cat "$dir/ceiling.err" >&2
    if [ "$status" -ne 0 ]; then
        if [ "$status" -eq 1 ] && grep -q 'is over the ceiling of' "$dir/ceiling.err" &&
            ! grep -q 'the ceiling only falls' "$dir/ceiling.err"; then
            echo "lint: every section passed and the --no-cargo total is over its ceiling" >&2
        else
            echo "lint: every section passed and the ceiling check failed (above)" >&2
        fi
        exit 1
    fi
fi
echo "lint: all $ran sections passed"
# Reached only when every section passed. Any failure to key or to write skips the marker.
if [ -n "$key_pid" ]; then
    wait "$key_pid" 2>/dev/null || :
    marker_key_before=$(cat "$dir/key.before" 2>/dev/null) || marker_key_before=""
    marker_key_after=$("$root/helpers/pre-push-lint-cache.sh" key 2>/dev/null) || marker_key_after=""
    if [ -n "$marker_key_before" ] && [ "$marker_key_before" = "$marker_key_after" ]; then
        "$root/helpers/pre-push-lint-cache.sh" write "$marker_key_after" >/dev/null 2>&1 || :
    fi
fi
