#!/bin/sh
#
# helpers/lint-sections-selftest.sh: prove helpers/lint-sections.sh gives the verdict a fail-fast
# run gives, while naming every failure instead of the first.
#
#     helpers/lint-sections-selftest.sh
#
# A fixture lint script has four sections that fail on demand (a test, an `exit 3`, a plain
# command under `set -e`, and one that runs a stubbed cargo) and one that reads a file an earlier
# section wrote. For each of the 16 combinations of planted failures, in both `all` and `no-cargo`
# mode, items 1 to 5 must hold; separate fixtures hold item 6:
#   1. the helper exits non-zero exactly when the fixture run whole, as one `set -e` script, does;
#   2. its summary names exactly the planted sections that run in that mode;
#   3. the last section runs whatever failed before it;
#   4. every section that runs prints its lint-section-time line and appends one CSV row per
#      section to the file NIFE_LINT_TIMES names, the host column second naming the machine that
#      wrote the row, the section's exit last, and the section the mode drops prints neither;
#   5. a CSV file that cannot be written leaves the verdict and the output alone;
#   6. below four jobs, the lanes whose sections carry a target directory run as the one lane `main`
#      and a section that waits for one of them waits for `main`.
# Items 7 and 8 have their own fixtures: the job count and the per-section cargo width follow the
# memory reported through NIFE_LINT_MEMORY_MIB, the caller's NIFE_LINT_JOBS and CARGO_BUILD_JOBS
# still win, and a section the kernel kills with SIGKILL says so in the run's output (#4968).
# Item 9 has its own fixture: on a `--no-cargo` run of this tree's own `script/lint`, after every
# section passed, the ceiling helper `helpers/lint_time_ratchet.py` is called once, an over-ceiling
# failure says so, another failure says the check failed (above), neither leaves the pre-push
# marker, `quick` and `all` do not call the helper, and a passing `no-cargo` run leaves the marker.
# No tree and no real cargo: it runs in milliseconds, and in `script/lint --no-cargo`.

set -eu
cd "$(dirname "$0")/.."
. helpers/live-process.sh
work="$(mktemp -d "${TMPDIR:-/tmp}/lint-sections-selftest.XXXXXX")"
trap 'rm -rf "$work"' EXIT
fail() { echo "lint-sections-selftest: (jobs ${NIFE_LINT_JOBS:-default}) $1" >&2; exit 1; }

mkdir "$work/bin"
printf '#!/bin/sh\n[ -z "${PLANT_D:-}" ]\n' >"$work/bin/cargo"
chmod +x "$work/bin/cargo"
PATH="$work/bin:$PATH"
OUT="$work/out"
export OUT
# The CSV rows land beside the fixture, through the override, so a selftest never writes the
# machine-local file a real lint run uses.
TIMES="$work/times.csv"
NIFE_LINT_TIMES="$TIMES"
export NIFE_LINT_TIMES

cat >"$work/lint" <<'FIXTURE'
set -e
shared=from-the-preamble
echo "==> a"
[ -z "${PLANT_A:-}" ]
echo "==> b reads the preamble"
[ "$shared" = from-the-preamble ]
[ -z "${PLANT_B:-}" ] || exit 3
echo "==> c writes a file"
# lint-lane: writer
echo built >"$OUT/built"
if [ -n "${PLANT_C:-}" ]; then false; fi
echo "==> d, the cargo one"
cargo clippy
echo "==> e reads what c wrote"
# lint-waits-for: writer
[ -f "$OUT/built" ]
echo "e ran"
FIXTURE

# What `script/lint --no-cargo` ran before the helper: the kept sections as one script.
awk -v mode=emit -f helpers/lint-no-cargo.awk "$work/lint" >"$work/lint-no-cargo"

# Every combination at one job, which is the old fail-fast comparison; three at four jobs, none, all
# and a mixed one, since the verdict does not depend on the order and the polling makes a run slower.
for jobs in 1 4; do
NIFE_LINT_JOBS=$jobs
export NIFE_LINT_JOBS
combos="0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15"
[ "$jobs" = 1 ] || combos="0 6 15"
for combo in $combos; do
    unset PLANT_A PLANT_B PLANT_C PLANT_D
    planted=""
    [ $((combo & 1)) -eq 0 ] || { PLANT_A=1; export PLANT_A; planted="$planted a"; }
    [ $((combo & 2)) -eq 0 ] || { PLANT_B=1; export PLANT_B; planted="$planted b"; }
    [ $((combo & 4)) -eq 0 ] || { PLANT_C=1; export PLANT_C; planted="$planted c"; }
    [ $((combo & 8)) -eq 0 ] || { PLANT_D=1; export PLANT_D; planted="$planted d"; }
    for mode in all no-cargo; do
        if [ "$mode" = all ]; then whole="$work/lint"; want="$planted"; else
            whole="$work/lint-no-cargo"; want="$(printf '%s' "$planted" | sed 's/ d//')"; fi

        rm -rf "$OUT"; mkdir "$OUT"
        set +e
        LINT_NO_CARGO=1 sh "$whole" >/dev/null 2>&1
        fast=$?
        rm -rf "$OUT"; mkdir "$OUT"
        rows_before=0
        if [ -f "$TIMES" ]; then rows_before=$(wc -l <"$TIMES" | tr -d ' '); fi
        out="$(sh helpers/lint-sections.sh "$work/lint" "$mode" 2>&1)"
        keep=$?
        rows_after=0
        if [ -f "$TIMES" ]; then rows_after=$(wc -l <"$TIMES" | tr -d ' '); fi
        set -e

        [ $((fast != 0)) -eq $((keep != 0)) ] \
            || fail "planted [$planted] $mode: fail-fast exit $fast, keep-going exit $keep"
        named="$(printf '%s\n' "$out" | sed -n 's/^  \([a-e]\)[ ,].*(exit [0-9]*)$/\1/p' | tr '\n' ' ' | sed 's/^/ /; s/ $//')"
        [ "$named" = "$want" ] || fail "planted [$planted] $mode: summary named [$named], wanted [$want]"
        printf '%s\n' "$out" | grep -q '^e ran$' || fail "planted [$planted] $mode: the last section never ran"

        # One lint-section-time line per section that ran, never one for the section the mode
        # drops, and one CSV row per section that ran, the section's exit last.
        for entry in "a|a" "b|b reads the preamble" "c|c writes a file" "d|d, the cargo one" \
            "e|e reads what c wrote"; do
            key=${entry%%|*}
            label=${entry#*|}
            if [ "$mode" = no-cargo ] && [ "$key" = d ]; then
                if printf '%s\n' "$out" | grep -q "^lint-section-time: $label "; then
                    fail "planted [$planted] $mode: the dropped section reports a time"
                fi
            else
                printf '%s\n' "$out" | grep -q "^lint-section-time: $label [0-9][0-9]*\$" \
                    || fail "planted [$planted] $mode: no lint-section-time line for $key"
            fi
        done
        want_rows=5
        [ "$mode" = all ] || want_rows=4
        [ $((rows_after - rows_before)) -eq "$want_rows" ] \
            || fail "planted [$planted] $mode: $((rows_after - rows_before)) CSV rows, wanted $want_rows"
        failed_rows=$(tail -n "$want_rows" "$TIMES" | grep -c ',[1-9][0-9]*$' || true)
        [ "$failed_rows" -eq "$(printf '%s' "$want" | wc -w | tr -d ' ')" ] \
            || fail "planted [$planted] $mode: $failed_rows failed CSV rows, wanted [$want]"
        # The host column: each row the run wrote names the machine that wrote it, `hostname`'s
        # own output, so rows combined from several machines later stay attributable to their
        # machine.
        bad_host=$(tail -n "$want_rows" "$TIMES" \
            | awk -F, -v want="$(hostname)" '$2 != want' | wc -l | tr -d ' ')
        [ "$bad_host" -eq 0 ] \
            || fail "planted [$planted] $mode: $bad_host CSV rows do not name this machine's host"
        # The name column is quoted CSV-style because a name can carry a comma, and section d's
        # now does: its row must quote the name whole, with exactly the seconds and the exit after
        # it, and a planted d failure must show its exit as the row's last field.
        if [ "$mode" = all ]; then
            tail -n "$want_rows" "$TIMES" \
                | grep -q ',"d, the cargo one",[0-9][0-9]*,[0-9][0-9]*$' \
                || fail "planted [$planted] $mode: section d's row does not quote its name whole"
            if [ -n "${PLANT_D:-}" ]; then
                tail -n "$want_rows" "$TIMES" \
                    | grep -q ',"d, the cargo one",[0-9][0-9]*,[1-9][0-9]*$' \
                    || fail "planted [$planted] $mode: section d's planted exit is not its row's last field"
            fi
        fi
    done
done

done

# The CSV rows are a measurement, never a gate: point the file at a parent that is a plain file,
# so its directory cannot be created, and hold the verdict and the output to what they were.
unset PLANT_A PLANT_B PLANT_C PLANT_D
: >"$work/blocked"
rm -rf "$OUT"; mkdir "$OUT"
out="$(NIFE_LINT_TIMES="$work/blocked/times.csv" sh helpers/lint-sections.sh "$work/lint" all 2>&1)"
blocked=$?
[ "$blocked" -eq 0 ] || fail "an unwritable CSV file changed the verdict (exit $blocked)"
printf '%s\n' "$out" | grep -q '^lint: all 5 sections passed$' \
    || fail "an unwritable CSV file changed the output: $out"
if printf '%s\n' "$out" | grep -qiE 'mkdir|permission|denied|no such'; then
    fail "an unwritable CSV file was not skipped silently"
fi

# Side by side, the part the combinations above cannot show. Five pool sections each hold half a second to a second.
# At most $jobs may be inside their second at once (counted by + and - lines, which a small append
# keeps whole), more than one must be inside it at once when jobs is above one, and the output must
# still come back in plan order with each section's lines under its own header, the slowest section
# first in the plan and the fastest last.
cat >"$work/lint-pool" <<'FIXTURE'
set -e
echo "==> p1"
echo "p1 body"
echo + >>"$OUT/conc"; sleep 0.6; echo - >>"$OUT/conc"
echo "==> p2"
echo "p2 body"
echo + >>"$OUT/conc"; sleep 0.3; echo - >>"$OUT/conc"
echo "==> p3"
echo "p3 body"
echo + >>"$OUT/conc"; sleep 0.3; echo - >>"$OUT/conc"
echo "==> p4"
echo "p4 body"
echo + >>"$OUT/conc"; sleep 0.3; echo - >>"$OUT/conc"
echo "==> p5"
echo "p5 body"
echo + >>"$OUT/conc"; sleep 0.3; echo - >>"$OUT/conc"
echo "==> p6"
echo "p6 body"
FIXTURE
jobs=3
NIFE_LINT_JOBS=$jobs
export NIFE_LINT_JOBS
rm -rf "$OUT"; mkdir "$OUT"
out="$(sh helpers/lint-sections.sh "$work/lint-pool" all 2>&1)" || fail "the pool fixture failed: $out"
order="$(printf '%s\n' "$out" | grep -E '^(==> p|p[0-9] body)' | tr '\n' ' ')"
[ "$order" = "==> p1 p1 body ==> p2 p2 body ==> p3 p3 body ==> p4 p4 body ==> p5 p5 body ==> p6 p6 body " ] \
    || fail "the output is out of plan order or mixed: $order"
peak="$(awk '$1 == "+" { n++; if (n > m) m = n } $1 == "-" { n-- } END { print m + 0 }' "$OUT/conc")"
[ "$peak" -le "$jobs" ] || fail "$peak sections ran at once with $jobs jobs"
if [ "$jobs" -gt 1 ] && [ "$peak" -lt 2 ]; then fail "nothing overlapped with $jobs jobs"; fi
printf '%s\n' "$out" | grep -q '^lint: all 6 sections passed$' || fail "the pool fixture did not pass whole: $out"
printf '%s\n' "$out" | grep -q '^lint-section-cpu: p1 [0-9][0-9]*\.[0-9]$' || fail "no CPU line for p1: $out"
printf '%s\n' "$out" | grep -q '^lint: [0-9]* s wall, [0-9]* s of sections added up' || fail "no wall-clock total: $out"

# Lanes and waits. Lane x holds x1 then x2 (x2 reads what x1 wrote); lane y holds y1, which waits for
# lane x and must see x2's file; z has no lane and runs in the pool. Run at every job count, and a
# lane's order must hold even when the pool is wide.
cat >"$work/lint-lanes" <<'FIXTURE'
set -e
echo "==> x1"
# lint-lane: x
sleep 0.3; echo 1 >"$OUT/x1"
echo "==> x2"
# lint-lane: x
[ -f "$OUT/x1" ]; echo 2 >"$OUT/x2"
echo "==> y1"
# lint-lane: y
# lint-waits-for: x
[ -f "$OUT/x2" ]
echo "==> z"
true
FIXTURE
jobs=2
NIFE_LINT_JOBS=$jobs
export NIFE_LINT_JOBS
rm -rf "$OUT"; mkdir "$OUT"
out="$(sh helpers/lint-sections.sh "$work/lint-lanes" all 2>&1)" || fail "the lane fixture failed at $jobs jobs: $out"

# Below four jobs the lanes whose sections carry a target directory run as the one lane `main`, so
# they do not hold a job each while queued on cargo's one build-directory lock; a lane with its own
# target directory still runs beside them, and a wait on a folded lane follows the fold.
cat >"$work/lint-fold" <<'FIXTURE'
set -e
echo "==> f1"
# lint-lane: fa
# lint-target-dir: fa
echo + >>"$OUT/fold"; echo + >>"$OUT/all"; sleep 0.6; echo - >>"$OUT/fold"; echo - >>"$OUT/all"
echo "==> f2"
# lint-lane: fb
# lint-target-dir: fb
echo + >>"$OUT/fold"; echo + >>"$OUT/all"; sleep 0.6; echo - >>"$OUT/fold"; echo - >>"$OUT/all"
echo "==> g1"
# lint-lane: own
echo + >>"$OUT/all"; sleep 0.6; echo - >>"$OUT/all"
FIXTURE
for jobs in 3 4; do
    NIFE_LINT_JOBS=$jobs
    export NIFE_LINT_JOBS
    rm -rf "$OUT"; mkdir "$OUT"
    out="$(sh helpers/lint-sections.sh "$work/lint-fold" all 2>&1)" || fail "the fold fixture failed at $jobs jobs: $out"
    peak_fold="$(awk '$1 == "+" { n++; if (n > m) m = n } $1 == "-" { n-- } END { print m + 0 }' "$OUT/fold")"
    peak_all="$(awk '$1 == "+" { n++; if (n > m) m = n } $1 == "-" { n-- } END { print m + 0 }' "$OUT/all")"
    if [ "$jobs" -eq 3 ]; then
        [ "$peak_fold" -eq 1 ] || fail "lanes that share target/ ran at once at 3 jobs"
        [ "$peak_all" -ge 2 ] || fail "a lane with its own target/ did not run beside main at 3 jobs"
    else
        [ "$peak_fold" -eq 2 ] || fail "lanes with their own build directories did not run side by side at 4 jobs"
    fi
done

# A section that waits for a folded lane must wait for the lane it folded into.
cat >"$work/lint-fold-waits" <<'FIXTURE'
set -e
echo "==> f1"
# lint-lane: fa
# lint-target-dir: fa
sleep 0.6; echo 1 >"$OUT/f1"
echo "==> w"
# lint-waits-for: fa
[ -f "$OUT/f1" ]
FIXTURE
jobs=3
NIFE_LINT_JOBS=$jobs
export NIFE_LINT_JOBS
rm -rf "$OUT"; mkdir "$OUT"
out="$(sh helpers/lint-sections.sh "$work/lint-fold-waits" all 2>&1)" || fail "a wait on a folded lane did not wait for main at 3 jobs: $out"
# A section that waits for a lane the mode drops does not wait forever (quick and no-cargo drop
# sections), and --quick runs exactly the marked ones.
cat >"$work/lint-quick" <<'FIXTURE'
set -e
echo "==> q1, marked"
# lint-quick
echo q1 ran
echo "==> q2, not marked"
echo q2 ran
echo "==> q3, marked and waits for q2's lane"
# lint-quick
# lint-waits-for: nosuch
echo q3 ran
FIXTURE
for jobs in 1 4; do
    NIFE_LINT_JOBS=$jobs
    export NIFE_LINT_JOBS
    out="$(sh helpers/lint-sections.sh "$work/lint-quick" quick 2>&1)" || fail "the quick fixture failed: $out"
    ran_q="$(printf '%s\n' "$out" | grep '^q[0-9] ran$' | tr '\n' ' ')"
    [ "$ran_q" = "q1 ran q3 ran " ] || fail "quick mode did not run exactly the marked sections: $out"
    printf '%s\n' "$out" | grep -q '^lint: all 2 sections passed$' || fail "quick mode ran another number of sections: $out"
done

# A TERM while the run waits on a section ends the run with 143, its sections and its directory. The
# signal lands while the replay waits on s2, after s1 has been replayed, and s3 waits on s2's lane.
cat >"$work/lint-term" <<'FIXTURE'
set -e
echo "==> s1"
echo s1 ran
echo "==> s2"
# lint-lane: slow
sh -c 'echo $$ >"$OUT/s2.pid"; exec sleep 60'
echo "==> s3"
# lint-waits-for: slow
true
FIXTURE
for jobs in 1 4; do
    NIFE_LINT_JOBS=$jobs
    export NIFE_LINT_JOBS
    rm -rf "$OUT" "$work/tmp"; mkdir "$OUT" "$work/tmp"
    TMPDIR="$work/tmp" sh helpers/lint-sections.sh "$work/lint-term" all >"$OUT/log" 2>&1 &
    pid=$!
    tries=0
    until [ -s "$OUT/s2.pid" ] && grep -q '^lint-section-time: s1 ' "$OUT/log"; do
        tries=$((tries + 1))
        [ "$tries" -lt 300 ] || fail "the TERM fixture never reached s2: $(cat "$OUT/log")"
        sleep 0.1
    done
    kill -TERM "$pid"
    tries=0
    while kill -0 "$pid" 2>/dev/null && [ "$tries" -lt 100 ]; do
        sleep 0.1
        tries=$((tries + 1))
    done
    if kill -0 "$pid" 2>/dev/null; then
        kill -KILL "$pid" "$(cat "$OUT/s2.pid")" 2>/dev/null || :
        fail "a TERM did not end the run"
    fi
    status=0
    wait "$pid" || status=$?
    [ "$status" -eq 143 ] || fail "a TERM ended the run with $status, not 143"
    if process_is_live_after 5 "$(cat "$OUT/s2.pid")"; then fail "a TERM left a section running"; fi
    [ -z "$(ls "$work/tmp")" ] || fail "a TERM left $(ls "$work/tmp")"
done
# 7. The section count and the width each section's cargo gets follow the memory the run may use,
#    which NIFE_LINT_MEMORY_MIB poses as any size. 4096 MiB pays for four compiler processes at
#    1024 MiB each, so at most four sections; a huge machine runs the quarter-of-the-cores count
#    with each section getting its share of every core. The caller's NIFE_LINT_JOBS still sets the
#    section count, and the caller's CARGO_BUILD_JOBS still sets the width.
cat >"$work/lint-jobs" <<'FIXTURE'
set -e
echo "==> j1"
echo "cargo jobs $CARGO_BUILD_JOBS"
echo "==> j2"
echo "cargo jobs $CARGO_BUILD_JOBS"
echo "==> j3"
echo "cargo jobs $CARGO_BUILD_JOBS"
FIXTURE
cpus=$(getconf _NPROCESSORS_ONLN 2>/dev/null) || cpus=1
case $cpus in '' | *[!0-9]* | 0) cpus=1 ;; esac
quarter=$((cpus / 4))
[ "$quarter" -ge 1 ] || quarter=1
[ "$quarter" -le 16 ] || quarter=16

# What 4096 MiB pays for, and so what the run may spend: four compiler processes at 1024 MiB each,
# which is the core count too on a four-core runner. There the line says the cores, because memory
# cuts nothing, and on a larger machine it says one compiler process each. The expected line carries
# whichever the script prints, so this test asserts the width on any host, the four-core runner CI
# uses included. The width is what remains of that budget, not a constant four.
by_memory=4
rustc_total=$cpus
if [ "$by_memory" -lt "$rustc_total" ]; then
    rustc_total=$by_memory
    mem_rule="4096 MiB to use, one compiler process each"
else
    mem_rule="4096 MiB to use, all $cpus cores"
fi
unset NIFE_LINT_JOBS CARGO_BUILD_JOBS
want_jobs=$quarter
[ "$want_jobs" -le "$rustc_total" ] || want_jobs=$rustc_total
want_cargo=$((rustc_total / want_jobs))
[ "$want_cargo" -ge 1 ] || want_cargo=1
at_once="up to $want_jobs sections at once"
[ "$want_jobs" -gt 1 ] || at_once="one section at a time"
out="$(NIFE_LINT_MEMORY_MIB=4096 sh helpers/lint-sections.sh "$work/lint-jobs" all 2>&1)" \
    || fail "the 4096 MiB run failed: $out"
printf '%s\n' "$out" | grep -q \
    "^lint: $at_once (a quarter of $cpus cores, at most 16, and $mem_rule); cargo $want_cargo per section\$" \
    || fail "4096 MiB did not size the run to $want_jobs sections of $want_cargo cargo jobs: $out"
[ "$(printf '%s\n' "$out" | grep -c "^cargo jobs $want_cargo\$")" -eq 3 ] \
    || fail "a section did not see CARGO_BUILD_JOBS=$want_cargo at 4096 MiB: $out"

want_jobs=$quarter
want_cargo=$((cpus / want_jobs))
[ "$want_cargo" -ge 1 ] || want_cargo=1
# The line says "one section at a time" below two sections, which a four-core host's quarter is.
at_once="up to $want_jobs sections at once"
[ "$want_jobs" -gt 1 ] || at_once="one section at a time"
out="$(NIFE_LINT_MEMORY_MIB=1048576 sh helpers/lint-sections.sh "$work/lint-jobs" all 2>&1)" \
    || fail "the 1048576 MiB run failed: $out"
printf '%s\n' "$out" | grep -q "^lint: $at_once .*; cargo $want_cargo per section\$" \
    || fail "1048576 MiB did not size the run to $want_jobs sections of $want_cargo cargo jobs: $out"
[ "$(printf '%s\n' "$out" | grep -c "^cargo jobs $want_cargo\$")" -eq 3 ] \
    || fail "a section did not see CARGO_BUILD_JOBS=$want_cargo at 1048576 MiB: $out"

out="$(NIFE_LINT_MEMORY_MIB=4096 NIFE_LINT_JOBS=2 sh helpers/lint-sections.sh "$work/lint-jobs" all 2>&1)" \
    || fail "NIFE_LINT_JOBS=2 at 4096 MiB failed: $out"
want_cargo=$((rustc_total / 2))
[ "$want_cargo" -ge 1 ] || want_cargo=1
printf '%s\n' "$out" | grep -q \
    "^lint: up to 2 sections at once (NIFE_LINT_JOBS, over $mem_rule); cargo $want_cargo per section\$" \
    || fail "an explicit NIFE_LINT_JOBS did not set the count and the width: $out"
[ "$(printf '%s\n' "$out" | grep -c "^cargo jobs $want_cargo\$")" -eq 3 ] \
    || fail "an explicit NIFE_LINT_JOBS did not reach the sections with width $want_cargo: $out"

out="$(NIFE_LINT_MEMORY_MIB=4096 CARGO_BUILD_JOBS=7 sh helpers/lint-sections.sh "$work/lint-jobs" all 2>&1)" \
    || fail "CARGO_BUILD_JOBS=7 at 4096 MiB failed: $out"
printf '%s\n' "$out" | grep -q '; cargo 7 per section, from the environment$' \
    || fail "an explicit CARGO_BUILD_JOBS was overridden in the count line: $out"
[ "$(printf '%s\n' "$out" | grep -c '^cargo jobs 7$')" -eq 3 ] \
    || fail "an explicit CARGO_BUILD_JOBS did not reach the sections: $out"

# 8. A section the kernel kills with SIGKILL is named as a memory kill, not left to read as a clippy
#    finding about the diff.
cat >"$work/lint-signal" <<'FIXTURE'
set -e
echo "==> a passing one"
true
echo "==> killed for memory"
kill -KILL $$
FIXTURE
set +e
out="$(NIFE_LINT_JOBS=1 NIFE_LINT_MEMORY_MIB=4096 sh helpers/lint-sections.sh "$work/lint-signal" all 2>&1)"
signal_status=$?
set -e
[ "$signal_status" -ne 0 ] || fail "a section killed with SIGKILL did not fail the run"
printf '%s\n' "$out" | grep -q '^lint-section: killed for memory was killed with SIGKILL' \
    || fail "a SIGKILLed section said nothing about memory: $out"
printf '%s\n' "$out" | grep -q 'killed for memory (exit 137)' \
    || fail "the summary did not carry the SIGKILLed section's 137: $out"
printf '%s\n' "$out" | grep -q '^==> a passing one' \
    || fail "the section before the SIGKILLed one did not run: $out"

# 9. The CPU ceiling check on a --no-cargo run of this tree's own script/lint, its verdict words,
#    the marker's absence on failure, and that quick and all never call the ratchet.
root9="$work/root"
mkdir -p "$root9/script" "$root9/helpers" "$root9/vendor/crate-workflows/helpers"
cat >"$root9/script/lint" <<'FIXTURE'
#!/bin/sh
set -e
if [ -z "${LINT_SECTION:-}" ]; then
    lint_self="$(pwd)/script/lint"
    if [ "${1:-}" = "--no-cargo" ]; then
        exec sh helpers/lint-sections.sh "$lint_self" no-cargo
    fi
    if [ "${1:-}" = "--quick" ]; then
        exec sh helpers/lint-sections.sh "$lint_self" quick
    fi
    exec sh helpers/lint-sections.sh "$lint_self" all
fi
echo "==> a"
# lint-quick
echo "a ran"
echo "==> b"
echo "b ran"
FIXTURE
cp helpers/lint-sections.sh "$root9/helpers/"
cp helpers/lint-no-cargo.awk "$root9/helpers/"
cp helpers/memory-available-mib.sh "$root9/helpers/"
cp vendor/crate-workflows/helpers/end-descendants.sh "$root9/vendor/crate-workflows/helpers/"
cat >"$root9/helpers/lint_time_ratchet.py" <<'RATCHET'
import os
import sys
log = os.environ.get("SEC9_RATCHET_LOG", "")
if log:
    with open(log, "a") as f:
        f.write(" ".join(sys.argv[1:]) + "\n")
err = os.environ.get("SEC9_RATCHET_ERR", "")
if err:
    sys.stderr.write(err + "\n")
sys.exit(int(os.environ.get("SEC9_RATCHET_EXIT", "0") or "0"))
RATCHET
cat >"$root9/helpers/pre-push-lint-cache.sh" <<'CACHE'
#!/bin/sh
case "${1:-}" in
key) echo fixed-key ;;
write) : >"$SEC9_MARKER" ;;
esac
exit 0
CACHE
chmod +x "$root9/helpers/pre-push-lint-cache.sh"
fixture_root="$(cd "$work/root" && pwd)"

run9() { # label mode ratchet-exit ratchet-stderr
    r_label="$1"; r_mode="$2"; r_exit="$3"; r_err="$4"
    r_out="$work/item9-out-$r_label"
    r_log="$work/item9-ratchet-$r_label.log"
    r_marker="$work/item9-marker-$r_label"
    rm -rf "$r_out"; mkdir -p "$r_out"
    : >"$r_log"
    rm -f "$r_marker"
    set +e
    (
        cd "$fixture_root" || exit 99
        # A fresh top-level script/lint: clear the outer lint section's variables, so the fixture
        # script dispatches to the copied helper instead of running as a section itself.
        unset LINT_SECTION LINT_NO_CARGO
        PATH="$work/bin:$PATH"
        OUT="$r_out"
        SEC9_RATCHET_LOG="$r_log"
        SEC9_RATCHET_ERR="$r_err"
        SEC9_RATCHET_EXIT="$r_exit"
        SEC9_MARKER="$r_marker"
        export PATH OUT SEC9_RATCHET_LOG SEC9_RATCHET_ERR SEC9_RATCHET_EXIT SEC9_MARKER
        case "$r_mode" in
        no-cargo) set -- "--no-cargo" ;;
        quick) set -- "--quick" ;;
        *) set -- ;;
        esac
        sh "$fixture_root/script/lint" "$@" \
            >"$work/item9-$r_label.out" 2>"$work/item9-$r_label.err"
    )
    r_status=$?
    set -e
    r_stdout="$work/item9-$r_label.out"
    r_stderr="$work/item9-$r_label.err"
}

run9 over-ceiling no-cargo 1 'lint-time: 842 s CPU is over the ceiling of 1330 s; cut the cost'
[ "$r_status" -eq 1 ] || fail "item 9: an over-ceiling ratchet exit was $r_status, not 1: $(cat "$r_stderr")"
grep -qF 'lint: every section passed and the --no-cargo total is over its ceiling' "$r_stderr" \
    || fail "item 9: an over-ceiling run did not say the total is over its ceiling: $(cat "$r_stderr")"
[ "$(grep -cE '^--check [0-9]+$' "$r_log")" -eq 1 ] \
    || fail "item 9: the ratchet was not called once with --check <integer>: $(cat "$r_log")"
[ ! -e "$r_marker" ] || fail "item 9: an over-ceiling run left the pre-push marker"

err_both='lint-time: 842 s CPU is over the ceiling of 1330 s; cut the cost
lint-time: the ceiling only falls: helpers/lint_time_ratchet.py at origin/main has CEILING_CPU_SECONDS = 1000'
run9 both-failures no-cargo 1 "$err_both"
[ "$r_status" -eq 1 ] || fail "item 9: a ratchet failing both ways exited $r_status, not 1: $(cat "$r_stderr")"
grep -qF 'lint: every section passed and the ceiling check failed (above)' "$r_stderr" \
    || fail "item 9: a ratchet failing both ways did not say the check failed: $(cat "$r_stderr")"
if grep -qF 'lint: every section passed and the --no-cargo total is over its ceiling' "$r_stderr"; then
    fail "item 9: a ratchet failing both ways said the total is over its ceiling"
fi
[ ! -e "$r_marker" ] || fail "item 9: a ratchet failing both ways left the pre-push marker"

run9 other-failure no-cargo 1 'lint-time: the ceiling only falls: helpers/lint_time_ratchet.py at origin/main has CEILING_CPU_SECONDS = 1000'
[ "$r_status" -eq 1 ] || fail "item 9: a merge-base refusal exited $r_status, not 1: $(cat "$r_stderr")"
grep -qF 'lint: every section passed and the ceiling check failed (above)' "$r_stderr" \
    || fail "item 9: a merge-base refusal did not say the check failed: $(cat "$r_stderr")"
[ ! -e "$r_marker" ] || fail "item 9: a merge-base refusal left the pre-push marker"

run9 quick quick 0 ''
[ "$r_status" -eq 0 ] || fail "item 9: a quick run exited $r_status: $(cat "$r_stderr")"
grep -q '^a ran$' "$r_stdout" || fail "item 9: a quick run did not run its marked section: $(cat "$r_stdout")"
if grep -q '^b ran$' "$r_stdout"; then fail "item 9: a quick run ran the unmarked section"; fi
[ ! -s "$r_log" ] || fail "item 9: a quick run called the ratchet: $(cat "$r_log")"

run9 all all 0 ''
[ "$r_status" -eq 0 ] || fail "item 9: an all run exited $r_status: $(cat "$r_stderr")"
grep -q '^a ran$' "$r_stdout" && grep -q '^b ran$' "$r_stdout" \
    || fail "item 9: an all run did not run both sections: $(cat "$r_stdout")"
[ ! -s "$r_log" ] || fail "item 9: an all run called the ratchet: $(cat "$r_log")"

run9 pass no-cargo 0 ''
[ "$r_status" -eq 0 ] || fail "item 9: a passing no-cargo run exited $r_status: $(cat "$r_stderr")"
[ -e "$r_marker" ] || fail "item 9: a passing no-cargo run left no pre-push marker"

echo "lint-sections-selftest: ok"
