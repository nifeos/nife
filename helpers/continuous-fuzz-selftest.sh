#!/bin/sh
#
# Selftest for the toolchain step of helpers/continuous-fuzz.sh, run by script/lint. A stub `rustup`
# in a throwaway $HOME/.cargo/bin (the supervisor puts that directory first on PATH) records its
# calls, so no download happens and no toolchain is needed. It proves three things: the supervisor
# installs the pinned toolchain exactly once before it looks at KVM or starts a slot; a failed
# install stops it with its own message; and a failed install writes no window row. Without the
# step, the failing-install case below reaches the KVM refusal instead and the check fails. The
# cases after it hold a window's verdict, a slot's seed file, and the disk bounds (the free-space
# floor and the build directory's clears) against stub `df` and `du`. Every case reads its free
# space from that stub `df`, so none depends on the disk of the machine that runs it. They also hold
# the row of state/windows.tsv through helpers/fuzz_windows.py, with its fixture. A held window
# whose row cannot be written keeps its seed and stops its slot. The cases after those hold the
# quiet replay of a held budget expiry, through `--quiet-replay` against a stub cargo and a load
# average from a file, and the supervisor's own drains: the drain for a window that waits (a
# running window finishes first, replay, and the supervisor starts again), a stop during a replay,
# the order a stop signals a replay's processes, and the replay in the drain a move to main
# already makes.

set -eu
here="$(cd "$(dirname "$0")" && pwd)"
. "$here/live-process.sh"
sup="$here/continuous-fuzz.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

fail() { echo "continuous-fuzz-selftest: $*" >&2; exit 1; }

mkdir -p "$work/home/.cargo/bin"
cat > "$work/home/.cargo/bin/rustup" <<'STUB'
#!/bin/sh
echo "$*" >> "$STUB_CALLS"
[ "${STUB_FAIL:-0}" = 1 ] || exit 0
echo "error: stub toolchain install failed" >&2
exit 1
STUB
chmod +x "$work/home/.cargo/bin/rustup"

# A stub `df`, so that no case depends on the free space of the machine that runs it: the
# supervisor refuses a window below its free-space floor. It reports the figure in the file
# $STUB_FREE_KIB names (the disk cases below) and otherwise 100 GB, in 1024-byte blocks.
cat > "$work/home/.cargo/bin/df" <<'STUB'
#!/bin/sh
free=97656250
[ -z "${STUB_FREE_KIB:-}" ] || free=$(cat "$STUB_FREE_KIB")
echo "Filesystem 1024-blocks Used Available Capacity Mounted on"
echo "/dev/stub 100000000 1 $free 1% /"
STUB
chmod +x "$work/home/.cargo/bin/df"

# run FAIL: run the supervisor against a stub rustup and a KVM device that does not exist, so that
# a supervisor which got past the toolchain step stops at the KVM refusal and starts no guest.
run() {
    rm -f "$work/calls"
    : > "$work/calls"
    set +e
    out=$(HOME="$work/home" NIFE_FUZZ_HOME="$work/fuzz" NIFE_FUZZ_KVM_DEVICE="$work/no-such-device" \
        STUB_CALLS="$work/calls" STUB_FAIL="$1" NIFE_RUSTUP_ATTEMPTS=1 NIFE_RUSTUP_BACKOFF=0 \
        "$sup" 2>&1)
    rc=$?
    set -e
    calls=$(wc -l < "$work/calls" | tr -d ' ')
}

run 0
[ "$calls" -eq 1 ] || fail "install ok: $calls rustup calls, wanted exactly 1 ($out)"
grep -q '^show active-toolchain$' "$work/calls" || fail "install ok: wanted \`rustup show active-toolchain\`, got $(cat "$work/calls")"
[ "$rc" -ne 0 ] || fail "install ok: exit 0 with no KVM"
printf '%s' "$out" | grep -q 'KVM is not usable' || fail "install ok: did not go on to the KVM check ($out)"

run 1
[ "$rc" -ne 0 ] || fail "install fails: exit 0"
[ "$calls" -eq 1 ] || fail "install fails: $calls rustup calls, wanted 1"
printf '%s' "$out" | grep -q 'could not install the toolchain' || fail "install fails: no clear message ($out)"
printf '%s' "$out" | grep -q 'KVM is not usable' && fail "install fails: went on to the KVM check ($out)"
[ ! -e "$work/fuzz/state/windows.tsv" ] || fail "install fails: a window row was written"

# The class of a window. A wait that ran out its tick budget is held-budget-expired whether or not
# its message carries a replay line; a mismatch, a crash and a hang keep their own classes; a clean
# window stays ok. The marker is the one the guest prints (kernel/src/testing.rs).
marker=$(sed -n 's/^pub const BUDGET_EXPIRED_MARKER: &str = "\(.*\)";$/\1/p' "$here/../kernel/src/testing.rs")
[ "$marker" = "budget-expired:" ] || fail "the guest's budget marker is '$marker', the supervisor greps 'budget-expired:'"

verdict() { # LOG-TEXT RC FIRST
    printf '%s\n' "$1" > "$work/log"
    "$sup" --classify "$work/log" "$2" "$3"
}
want() { # NAME GOT WANT
    [ "$2" = "$3" ] || fail "$1: got '$2', wanted '$3'"
}

want "clean" "$(verdict 'system call fuzzer: 50 seeds, 900 ms (x)' 0 100)" "ok 50 150"
want "mismatch" "$(verdict 'system call fuzzer: seed 0x6f step 3: a slot differs (replay: NIFE_SYSTEM_CALL_FUZZ_SEEDS=111:1)' 1 100)" "held-finding 11 112"
want "teardown budget" "$(verdict "system call fuzzer: seed 0x6f step 3: $marker teardown should have woken actor 1 (replay: NIFE_SYSTEM_CALL_FUZZ_SEEDS=111:1)" 1 100)" "held-budget-expired 11 112"
want "confined budget" "$(verdict "confined fuzzer: seed 0x6f step 3: $marker fuzzer 0 never came back (replay: NIFE_CONFINED_FUZZ_SEEDS=111:1)" 1 100)" "held-budget-expired 11 112"
want "budget panic" "$(verdict "panicked at x: $marker actor 2 neither finished nor parked" 1 100)" "held-budget-expired 0 101"
want "crash" "$(verdict 'panicked at x: index out of bounds' 1 100)" "held-crash 0 101"
want "hang" "$(verdict 'booting' 143 100)" "held-hang 0 101"
# A guest a signal ended before its bound did not hang: sweep says so, and the window is
# infrastructure. The line is the supervisor's own (`early_stop`), so the two cannot drift.
early=$(sed -n 's/^early_stop="\(.*\)"$/\1/p' "$sup")
[ -n "$early" ] || fail "the supervisor defines no early_stop line"
want "stopped early" "$(verdict "booting
continuous-fuzz: $early after 41 s, short of its 300 s bound" 143 100)" "infrastructure 0 101"
want "killed early" "$(verdict "booting
continuous-fuzz: $early after 3 s, short of its 300 s bound" 137 100)" "infrastructure 0 101"
# A guest that ran out its bound hung, whatever its exit status: the runner hands the bound's
# TERM to QEMU, and QEMU then exits 0.
ran_out=$(sed -n 's/^bound_ran_out="\(.*\)"$/\1/p' "$sup")
[ -n "$ran_out" ] || fail "the supervisor defines no bound_ran_out line"
want "bound ran out" "$(verdict "booting
continuous-fuzz: $ran_out after 300 s" 0 100)" "held-hang 0 101"
want "infrastructure" "$(verdict 'booting' 125 100)" "infrastructure 0 101"

# A seed range the driver could not parse is the supervisor's fault, not a finding: each `expect`
# message the two drivers' `sweep` can panic with is infrastructure, and the window is not held. The
# messages are read from the sources, so a reworded one fails here rather than on the host.
range_messages=$(grep -h -o -E 'expect\("NIFE_[A-Z_]*_FUZZ_SEEDS[^"]*"\)' "$here/../system_tests/src/user/"*fuzzer_tests.rs \
    | sed 's/^expect("\(.*\)")$/\1/')
[ "$(echo "$range_messages" | grep -c .)" -eq 6 ] || fail "wanted three range messages in each of two drivers, found: $range_messages"
echo "$range_messages" | while IFS= read -r message; do
    want "range refused: $message" "$(verdict "panicked at system_tests/src/user/x.rs:1:1:
$message: ParseIntError { kind: Empty }" 1 100)" "infrastructure 0 101"
done
# `sweep` builds no image for a range that is not one.
for range in ':1000000' '12:' '12:0' 'x:1' '12:1:1' ':'; do
    "$sup" --valid-range "${range%%:*}" "${range#*:}" 2>/dev/null && fail "range '$range' was taken as valid"
done
"$sup" --valid-range 10000000000 1000000 || fail "a good range was refused"

# Each driver's held log names its own seed variable and no other. The supervisor sets one variable
# per window (`driver_test`), the driver reads it with `option_env!` and prints it on its replay
# line, and the filer refuses a log whose replay line names another driver's variable (nifeos/nife
# issue 3921). For each driver in `driver_test`, find the source file that defines its test, and
# check that the file reads that variable, prints a replay line with it, and names no other
# `NIFE_*_FUZZ_SEEDS` variable in either place.
sources="$here/../system_tests/src"
drivers=$(sed -n 's/^ *\([a-z-]*\)) echo "[a-z_]* NIFE_[A-Z_]*_FUZZ_SEEDS" ;;$/\1/p' "$sup")
[ "$(echo "$drivers" | wc -l | tr -d ' ')" -eq 2 ] || fail "driver_test names '$drivers', wanted two drivers"
for driver in $drivers; do
    pair=$(sed -n "s/^ *$driver) echo \"\([a-z_]* NIFE_[A-Z_]*_FUZZ_SEEDS\)\" ;;\$/\1/p" "$sup")
    filter=${pair% *}
    var=${pair#* }
    file=$(grep -rl -E "^fn ${filter}[a-z_]*\(\)" "$sources" || true)
    [ "$(echo "$file" | grep -c .)" -eq 1 ] || fail "$driver: wanted one file defining a test that starts '$filter', found '$file'"
    grep -q "option_env!(\"$var\")" "$file" || fail "$driver: $file does not read $var"
    grep -q "(replay: $var={}:1)" "$file" || fail "$driver: $file prints no replay line naming $var"
    other=$(grep -o -E 'option_env!\("NIFE_[A-Z_]*_FUZZ_SEEDS"\)|replay: NIFE_[A-Z_]*_FUZZ_SEEDS=' "$file" \
        | grep -v -F -e "option_env!(\"$var\")" -e "replay: $var=" || true)
    [ -z "$other" ] || fail "$driver: $file names another variable: $other"
    # The supervisor's own reading of the replay line takes the seed from this driver's form.
    want "$driver replay line" "$(verdict "x (replay: $var=111:1)" 1 100)" "held-finding 11 112"
done

# A slot's seed file. One window runs through `--once` against stubs: `/dev/null` stands in for
# KVM (a character device anyone may open), a stub QEMU passes the KVM probe, and a stub cargo fails
# the build, so the window is infrastructure within a second and no guest starts. The slot's
# worktree is a throwaway repository made here, so `prepare_slot` adds no worktree to this clone.
cat > "$work/home/.cargo/bin/qemu-system-x86_64" <<'STUB'
#!/bin/sh
exit 0
STUB
cat > "$work/home/.cargo/bin/cargo" <<'STUB'
#!/bin/sh
# STUB_CARGO_XTASK_OK: the archive build succeeds, so the test build runs with the seed range set.
# STUB_CARGO_SEEDS: the test build records the seed range and the commit it was asked to build.
if [ "$1" = xtask ] && [ -n "${STUB_CARGO_XTASK_OK:-}" ]; then exit 0; fi
[ -z "${STUB_CARGO_SEEDS:-}" ] || echo "${NIFE_SYSTEM_CALL_FUZZ_SEEDS:-}${NIFE_CONFINED_FUZZ_SEEDS:-} $(git rev-parse HEAD)" >> "$STUB_CARGO_SEEDS"
# On stderr, which reaches the window's log whichever build prints it (the test build's stdout
# goes to its JSON file).
[ -z "${STUB_CARGO_SAY:-}" ] || echo "$STUB_CARGO_SAY" >&2
exit 1
STUB
chmod +x "$work/home/.cargo/bin/qemu-system-x86_64" "$work/home/.cargo/bin/cargo"
seeds="$work/seeds"
mkdir -p "$seeds/work/0"
git -C "$seeds/work/0" init -q
git -C "$seeds/work/0" -c user.name=selftest -c user.email=selftest@invalid commit -q --allow-empty -m selftest
once() { # SEED-FILE-TEXT
    rm -rf "$seeds/state" "$seeds/logs"
    mkdir -p "$seeds/state"
    printf '%s' "$1" > "$seeds/state/next-0"
    set +e
    out=$(HOME="$work/home" NIFE_FUZZ_HOME="$seeds" NIFE_FUZZ_KVM_DEVICE=/dev/null \
        STUB_CALLS=/dev/null NIFE_RUSTUP_ATTEMPTS=1 NIFE_RUSTUP_BACKOFF=0 \
        STUB_CARGO_SAY="${say:-}" \
        "$sup" --once kernel-thread 0 2>&1)
    rc=$?
    set -e
}

# A good seed: the window runs, writes one row with that first seed, and moves the slot one on.
once 12345
[ "$rc" -eq 0 ] || fail "good seed: exit $rc ($out)"
want "good seed row" "$(cut -f3,4,7 "$seeds/state/windows.tsv")" "0	12345	infrastructure"
want "good seed next" "$(cat "$seeds/state/next-0")" "12346"

# A held window's row is written: the row names the replay seed, the slot moves one past it, and
# the log is held.
say='system call fuzzer: seed 0x1 step 1: a slot differs (replay: NIFE_SYSTEM_CALL_FUZZ_SEEDS=12350:1)'
once 12345
say=
[ "$rc" -eq 0 ] || fail "held row: exit $rc ($out)"
want "held row" "$(cut -f3,4,5,7 "$seeds/state/windows.tsv")" "0	12345	5	held-finding"
want "held row next" "$(cat "$seeds/state/next-0")" "12351"
want "held row log" "$(ls "$seeds/state/held" | wc -l | tr -d ' ')" 1

# A replay seed below the first seed gives a negative count; the row records `ran` 0 rather than be
# refused, so a held window still leaves the row the daily report withholds its slot by.
say='system call fuzzer: seed 0x1 step 1: a slot differs (replay: NIFE_SYSTEM_CALL_FUZZ_SEEDS=12300:1)'
once 12345
say=
[ "$rc" -eq 0 ] || fail "negative count: exit $rc ($out)"
want "negative count row" "$(cut -f4,5,7 "$seeds/state/windows.tsv")" "12345	0	held-finding"

# A wall clock that steps back gives a negative time; the row records 0 rather than be refused, so a
# held window still leaves its row. A stub `date` answers `+%s` from a counter that makes each read
# one second earlier, and every other form of the command is the real date.
realdate="$(command -v date)"
mkdir -p "$work/backclock"
cat > "$work/backclock/date" <<STUB
#!/bin/sh
# A wall clock that steps back one second on every \`+%s\` read; every other form is the real date.
if [ "\$1" = "+%s" ]; then
    n=\$(cat "\$STUB_CLOCK" 2>/dev/null || echo 0)
    echo \$((n + 1)) > "\$STUB_CLOCK"
    echo \$((2000000000 - n))
    exit 0
fi
exec $realdate "\$@"
STUB
chmod +x "$work/backclock/date"
say='system call fuzzer: seed 0x1 step 1: a slot differs (replay: NIFE_SYSTEM_CALL_FUZZ_SEEDS=12350:1)'
rm -rf "$seeds/state" "$seeds/logs"
mkdir -p "$seeds/state"
printf '%s' 12345 > "$seeds/state/next-0"
rm -f "$work/backclock/count"
set +e
out=$(PATH="$work/backclock:$PATH" HOME="$work/home" NIFE_FUZZ_HOME="$seeds" NIFE_FUZZ_KVM_DEVICE=/dev/null \
    STUB_CALLS=/dev/null NIFE_RUSTUP_ATTEMPTS=1 NIFE_RUSTUP_BACKOFF=0 STUB_CARGO_SAY="$say" \
    STUB_CLOCK="$work/backclock/count" "$sup" --once kernel-thread 0 2>&1)
rc=$?
set -e
say=
[ "$rc" -eq 0 ] || fail "back clock: exit $rc ($out)"
want "back clock row" "$(cut -f4,6,7 "$seeds/state/windows.tsv")" "12345	0	held-finding"
want "back clock next" "$(cat "$seeds/state/next-0")" "12351"

# A held window whose row cannot be written: the slot keeps its seed and stops, since a later clean
# range would locate the held seed with no row to withhold it by. `once` removes the state, so the
# directory that makes the append fail is made here, in the body `once` uses.
say='system call fuzzer: seed 0x1 step 1: a slot differs (replay: NIFE_SYSTEM_CALL_FUZZ_SEEDS=12350:1)'
rm -rf "$seeds/state" "$seeds/logs"
mkdir -p "$seeds/state"
printf '%s' 12345 > "$seeds/state/next-0"
mkdir -p "$seeds/state/windows.tsv"
set +e
out=$(HOME="$work/home" NIFE_FUZZ_HOME="$seeds" NIFE_FUZZ_KVM_DEVICE=/dev/null \
    STUB_CALLS=/dev/null NIFE_RUSTUP_ATTEMPTS=1 NIFE_RUSTUP_BACKOFF=0 STUB_CARGO_SAY="$say" \
    "$sup" --once kernel-thread 0 2>&1)
rc=$?
set -e
say=
[ "$rc" -eq 1 ] || fail "held row not written: exit $rc, wanted 1 ($out)"
printf '%s' "$out" | grep -q "could not record the window's row" || fail "held row not written: no message ($out)"
want "held row not written seed kept" "$(cat "$seeds/state/next-0")" "12345"
want "held row not written log" "$(ls "$seeds/state/held" | wc -l | tr -d ' ')" 1

# An empty seed file, as every slot's was after the write below failed on the host: the slot stops
# with a message, writes no row, and leaves the file as it found it. Before the fix the window read
# the empty file as seed 0, wrote a row with an empty first seed and set the file to 1.
for bad in '' 'x12' '12
13'; do
    once "$bad"
    [ "$rc" -ne 0 ] || fail "seed '$bad': exit 0 ($out)"
    printf '%s' "$out" | grep -q 'refusing to start a window' || fail "seed '$bad': no refusal ($out)"
    [ ! -e "$seeds/state/windows.tsv" ] || fail "seed '$bad': a window row was written: $(cat "$seeds/state/windows.tsv")"
    want "seed '$bad' file" "$(cat "$seeds/state/next-0")" "$bad"
done

# A write that fails after the shell has opened the file, as the host's did with an I/O error:
# `ulimit -f 0` makes every write fail, and `--write-seed` is the step a window ends with. An
# `echo > file` there leaves the file empty; the seed must stay as it was.
printf '12345\n' > "$seeds/state/next-0"
set +e
out=$(trap '' XFSZ; ulimit -f 0; NIFE_FUZZ_HOME="$seeds" "$sup" --write-seed 0 12346 2>&1)
rc=$?
set -e
[ "$rc" -ne 0 ] || fail "failed write: exit 0 ($out)"
printf '%s' "$out" | grep -q 'could not record its next first seed' || fail "failed write: no message ($out)"
want "failed write file" "$(cat "$seeds/state/next-0")" "12345"
[ ! -e "$seeds/state/next-0.tmp" ] || fail "failed write: the temporary file was left behind"
NIFE_FUZZ_HOME="$seeds" "$sup" --write-seed 0 12346 || fail "write: exit non-zero"
want "write file" "$(cat "$seeds/state/next-0")" "12346"

# The rows of windows.tsv. Four slots append at once; every row must arrive as one whole line.
rows="$work/rows"
mkdir -p "$rows/state"
row() { printf '2026-12-01T00:00:00Z\tconfined\t%s\t%s\t5\t60000\tok\tabcdef1' "$1" "$2"; }
put() { h=$1; shift; NIFE_FUZZ_HOME="$h" "$sup" --append-row "$@"; }
for slot in 0 1 2 3; do
    (n=0; while [ "$n" -lt 40 ]; do put "$rows" 2026-12-01T00:00:00Z confined "$slot" "$n" 5 60000 ok abcdef1; n=$((n + 1)); done) &
done
wait
want "concurrent rows" "$(wc -l < "$rows/state/windows.tsv" | tr -d ' ')" 160
want "concurrent rows whole" "$(awk -F'\t' 'NF != 8' "$rows/state/windows.tsv" | wc -l | tr -d ' ')" 0
# A row an older writer cut short, with no newline: the next row starts a line of its own, so the
# piece stays one malformed line that readers skip, and the new row is whole.
printf '2026-11-21T16:09:00Z\tconfined\t1\t5\t0\t100\tinfrastructur' > "$rows/state/windows.tsv"
put "$rows" 2026-12-01T00:00:00Z confined 2 7 5 60000 ok abcdef1
want "piece then row" "$(sed -n 2p "$rows/state/windows.tsv")" "$(row 2 7)"
want "piece kept apart" "$(wc -l < "$rows/state/windows.tsv" | tr -d ' ')" 2
# A write that fails leaves the file as it was, with no piece of the row in it.
cp "$rows/state/windows.tsv" "$rows/before"
set +e
out=$(trap '' XFSZ; ulimit -f 0; put "$rows" 2026-12-01T00:00:00Z confined 3 8 5 60000 ok abcdef1 2>&1)
rc=$?
set -e
[ "$rc" -ne 0 ] || fail "failed row write: exit 0 ($out)"
cmp -s "$rows/before" "$rows/state/windows.tsv" || fail "failed row write: the file changed: $(cat "$rows/state/windows.tsv")"

# A row the module refuses never reaches the file: the eight fields are checked before the file is
# opened. Each case exits 2 and leaves windows.tsv byte for byte as it was, and a verdict row is
# taken only with a verdict status and the quiet-replay slot.
refuses_row() { # NAME, then the eight fields
    name="$1"; shift
    cp "$rows/state/windows.tsv" "$rows/before"
    set +e
    out=$(put "$rows" "$@" 2>&1)
    rc=$?
    set -e
    [ "$rc" -eq 2 ] || fail "refused row ($name): exit $rc, wanted 2 ($out)"
    printf '%s' "$out" | grep -q 'fuzz_windows: refusing the row' || fail "refused row ($name): no refusal ($out)"
    cmp -s "$rows/before" "$rows/state/windows.tsv" || fail "refused row ($name): the file changed"
}
refuses_row "status bogus" 2026-12-01T00:00:00Z confined 0 5 5 60000 bogus abcdef1
refuses_row "slot quiet-replay with ok" 2026-12-01T00:00:00Z confined quiet-replay 5 5 60000 ok abcdef1
refuses_row "slot 0 with replay-clean" 2026-12-01T00:00:00Z confined 0 5 5 60000 replay-clean abcdef1
refuses_row "first seed 12x" 2026-12-01T00:00:00Z confined 0 12x 5 60000 ok abcdef1
refuses_row "commit XYZ" 2026-12-01T00:00:00Z confined 0 5 5 60000 ok XYZ
row_count="$(wc -l < "$rows/state/windows.tsv" | tr -d ' ')"
put "$rows" 2026-12-01T00:00:00Z confined quiet-replay 5 5 60000 replay-expired abcdef1 \
    || fail "refused rows: a verdict row was refused"
want "verdict row added" "$(wc -l < "$rows/state/windows.tsv" | tr -d ' ')" $((row_count + 1))

# The example rows: the module prints one of each status, the fixture is that output byte for byte,
# and the module reads the fixture back as eleven rows. A change to the row is a change to the
# filer's contract, so it rewrites the fixture and changes the reader in nifeos/fuzz-host with it.
fixture="$here/fuzz-windows-fixtures/example-rows.tsv"
python3 -I "$here/fuzz_windows.py" examples > "$work/examples"
cmp -s "$work/examples" "$fixture" || fail "the example rows differ from helpers/fuzz-windows-fixtures/example-rows.tsv; a change to the row is a change to the filer's contract: rewrite the fixture with 'python3 -I helpers/fuzz_windows.py examples > helpers/fuzz-windows-fixtures/example-rows.tsv' and change nifeos/fuzz-host's reader with it"
set +e
said=$(python3 -I "$here/fuzz_windows.py" check "$fixture")
rc=$?
set -e
[ "$rc" -eq 0 ] || fail "example rows: check exited $rc ($said)"
want "example rows check" "$said" "11 rows, 0 malformed"
want "example rows statuses" "$(cut -f7 "$fixture" | sort -u | tr '\n' ' ')" \
    "held-budget-expired held-crash held-finding held-hang infrastructure ok replay-clean replay-expired replay-unconfirmed "
# A line that is not a row: a cut piece, and a carriage return inside a commit, which awk and the
# filer refuse and Python's text mode would have split away.
checks_1() { # NAME FILE WANT
    set +e
    said=$(python3 -I "$here/fuzz_windows.py" check "$2")
    rc=$?
    set -e
    [ "$rc" -eq 1 ] || fail "$1: check exited $rc, wanted 1 ($said)"
    want "$1 check" "$said" "$3"
}
{ sed -n 1p "$fixture"; printf '2026-12-01T00:00:00Z\tconf\n'; } > "$work/short"
checks_1 "a cut piece" "$work/short" "1 rows, 1 malformed"
printf '2026-12-14T00:00:00Z\tkernel-thread\t0\t10000000000\t1000\t61000\tok\tabcd\rX\n' > "$work/cr"
checks_1 "a carriage return in the commit" "$work/cr" "0 rows, 1 malformed"
set +e
python3 -I "$here/fuzz_windows.py" check "$work/absent" >/dev/null 2>&1
rc=$?
set -e
[ "$rc" -eq 1 ] || fail "a missing file: check exited $rc, wanted 1"

# The windows that wait for a quiet replay: each held budget expiry no verdict names, once, within
# the horizon. The fixture's three are each judged, so none waits; without its verdicts all three
# do, in order. A missing file waits for nothing.
awaiting() { python3 -I "$here/fuzz_windows.py" awaiting-replay "$@"; }
want "awaiting: the fixture" "$(awaiting "$fixture" 100000)" ""
head -8 "$fixture" > "$work/unjudged"
want "awaiting: no verdicts" "$(awaiting "$work/unjudged" 100000 | tr '\t\n' ' |')" \
    "confined 11000000001 0123456789ab|kernel-thread 12000000013 0123456789ab|confined 13000000001 fedcba987654|"
sed -n 6p "$fixture" >> "$work/unjudged"
want "awaiting: a repeated row" "$(awaiting "$work/unjudged" 100000 | wc -l | tr -d ' ')" 3
want "awaiting: past the horizon" "$(awaiting "$work/unjudged" 0)" ""
want "awaiting: a missing file" "$(awaiting "$work/absent" 7)" ""
set +e
awaiting "$fixture" seven >/dev/null 2>&1
rc=$?
set -e
[ "$rc" -eq 2 ] || fail "awaiting: a bad day count exited $rc, wanted 2"

# A slot's word is not a window's slot: `--once` refuses a non-numeric slot before it runs anything,
# so a held log cannot be written that no row the module accepts could ever match.
rm -rf "$seeds/state" "$seeds/logs"
set +e
out=$(HOME="$work/home" NIFE_FUZZ_HOME="$seeds" NIFE_FUZZ_KVM_DEVICE=/dev/null \
    STUB_CALLS=/dev/null NIFE_RUSTUP_ATTEMPTS=1 NIFE_RUSTUP_BACKOFF=0 \
    "$sup" --once kernel-thread replay 2>&1)
rc=$?
set -e
[ "$rc" -eq 2 ] || fail "slot word: exit $rc, wanted 2 ($out)"
printf '%s' "$out" | grep -q -- '--once DRIVER SLOT (SLOT is a number)' || fail "slot word: no usage line ($out)"
[ ! -e "$seeds/state/windows.tsv" ] || fail "slot word: a window row was written"

# The quiet replay of a held budget expiry. `--quiet-replay` runs one drain against the stubs:
# /dev/null for KVM, a load average from a file, and a stub cargo whose archive build succeeds and
# whose test build records the range and commit it was given, prints what the case says, and
# fails, as a guest's output would read. The replay's worktree is a throwaway repository with two
# commits, standing at the newer, so that no worktree is added to this clone; every held window
# is at the older, so a replay that did not check it out is caught.
qr="$work/replay"
mkdir -p "$qr/work/quiet-replay"
git -C "$qr/work/quiet-replay" init -q
git -C "$qr/work/quiet-replay" -c user.name=selftest -c user.email=selftest@invalid commit -q --allow-empty -m one
git -C "$qr/work/quiet-replay" -c user.name=selftest -c user.email=selftest@invalid commit -q --allow-empty -m two
qr_old="$(git -C "$qr/work/quiet-replay" rev-parse --short HEAD~1)"
qr_old_full="$(git -C "$qr/work/quiet-replay" rev-parse HEAD~1)"
qr_reset() {
    rm -rf "$qr/state" "$qr/logs" "$qr/seeds"
    mkdir -p "$qr/state/held"
    chmod 700 "$qr/state/held"
    : > "$qr/seeds"
}
qr_held() { # DRIVER FIRST UTC LOG-TEXT: a held budget expiry's row, and its log unless LOG-TEXT is -
    NIFE_FUZZ_HOME="$qr" "$sup" --append-row "$3" "$1" 0 "$2" 0 61000 held-budget-expired "$qr_old"
    [ "$4" = - ] || printf '%s\n' "$4" > "$qr/state/held/20261214T000000Z-$2.log"
}
qr_run() { # LOAD: one drain, with the one-minute load average LOAD
    printf '%s 0.00 0.00 1/100 1\n' "$1" > "$qr/loadavg"
    rm -f "$qr/state/quiet-replay-last"
    set +e
    out=$(HOME="$work/home" NIFE_FUZZ_HOME="$qr" NIFE_FUZZ_KVM_DEVICE=/dev/null STUB_CALLS=/dev/null \
        NIFE_RUSTUP_ATTEMPTS=1 NIFE_RUSTUP_BACKOFF=0 NIFE_FUZZ_LOADAVG="$qr/loadavg" NIFE_FUZZ_QUIET_WAIT_SECONDS=0 \
        STUB_CARGO_XTASK_OK=1 STUB_CARGO_SEEDS="$qr/seeds" STUB_CARGO_SAY="${say:-}" \
        "$sup" --quiet-replay 2>&1)
    rc=$?
    set -e
    [ "$rc" -eq 0 ] || fail "quiet replay: exit $rc ($out)"
}
# A driver's line TEXT with its replay suffix for VARIABLE (the seed variable's name without
# its NIFE_ prefix) and SEED, as the drivers print it.
qr_line() { printf '%s (replay: NIFE_%s=%s:1)' "$3" "$1" "$2"; }
verdicts() { awk -F'\t' '$3 == "quiet-replay"' "$qr/state/windows.tsv" | cut -f2,4,5,7,8; }
now="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
marker_line="system call fuzzer: seed 0x1 step 1: $marker teardown should have woken actor 1"

# A wait that runs out its budget again: the held log's replay seed alone, at the window's commit,
# is replay-expired; no slot's worktree is touched; the replay's log is kept, private, and not
# held.
qr_reset
qr_held kernel-thread 30000000000 "$now" "$(qr_line SYSTEM_CALL_FUZZ_SEEDS 30000000005 "$marker_line")"
say="$(qr_line SYSTEM_CALL_FUZZ_SEEDS 30000000005 "$marker_line")"
qr_run 0.00
say=
want "qr: expired seeds" "$(cat "$qr/seeds")" "30000000005:1 $qr_old_full"
want "qr: expired verdict" "$(verdicts)" "kernel-thread	30000000000	0	replay-expired	$qr_old"
[ ! -e "$qr/work/0" ] || fail "qr: a slot's worktree was made"
want "qr: its log" "$(ls "$qr/logs/quiet-replay" | wc -l | tr -d ' ')" 1
want "qr: its log private" "$(ls -ld "$qr/logs/quiet-replay" | cut -c1-10)" "drwx------"
want "qr: nothing new held" "$(ls "$qr/state/held" | wc -l | tr -d ' ')" 1
# Once judged, a window is never replayed again.
qr_run 0.00
want "qr: once" "$(cat "$qr/seeds")" "30000000005:1 $qr_old_full"
want "qr: once verdict" "$(verdicts | wc -l | tr -d ' ')" 1

# A held log with no replay line replays the window's own range; a guest that ends with no budget
# expiry is replay-clean.
qr_reset
qr_held confined 30000000000 "$now" "panicked at x: $marker actor 2 neither finished nor parked"
say="$(qr_line CONFINED_FUZZ_SEEDS 30000000003 'confined fuzzer: seed 0x1 step 1: a slot differs')"
qr_run 0.00
say=
want "qr: clean seeds" "$(cat "$qr/seeds")" "30000000000:1000000 $qr_old_full"
want "qr: clean verdict" "$(verdicts)" "confined	30000000000	3	replay-clean	$qr_old"

# A replay that cannot build is replay-unconfirmed.
qr_reset
qr_held kernel-thread 30000000000 "$now" "$marker_line"
qr_run 0.00
want "qr: unbuilt verdict" "$(verdicts)" "kernel-thread	30000000000	0	replay-unconfirmed	$qr_old"

# A busy host replays nothing and counts a try; the third try is replay-unconfirmed, with no time.
qr_reset
qr_held kernel-thread 30000000000 "$now" "$marker_line"
qr_run 1000000.00
want "qr: busy seeds" "$(cat "$qr/seeds")" ""
want "qr: busy verdict" "$(verdicts)" ""
want "qr: busy tries" "$(wc -l < "$qr/state/quiet-replay-tries" | tr -d ' ')" 1
qr_run 1000000.00
want "qr: busy twice" "$(verdicts)" ""
qr_run 1000000.00
want "qr: busy three times" "$(verdicts | cut -f1,2,3,4)" "kernel-thread	30000000000	0	replay-unconfirmed"
want "qr: busy three times ms" "$(awk -F'\t' '$3 == "quiet-replay" { print $6 }' "$qr/state/windows.tsv")" 0

# At most four a drain; the rest wait for the next.
qr_reset
for n in 1 2 3 4 5 6; do qr_held confined "3000000000$n" "$now" "$marker_line"; done
qr_run 0.00
want "qr: four a drain" "$(verdicts | wc -l | tr -d ' ')" 4
qr_run 0.00
want "qr: the rest next" "$(verdicts | wc -l | tr -d ' ')" 6

# No replay for a window whose log the filer has archived, or one older than the horizon.
qr_reset
qr_held confined 30000000000 "$now" -
qr_held confined 30000000001 2000-01-01T00:00:00Z "$marker_line"
qr_run 0.00
want "qr: none taken" "$(cat "$qr/seeds")" ""
want "qr: none judged" "$(verdicts)" ""
[ ! -e "$qr/state/quiet-replay-tries" ] || fail "qr: none taken, yet a try was counted"

# One drain an hour: the drain records its time, and another within the hour does nothing.
qr_reset
qr_held kernel-thread 30000000000 "$now" "$marker_line"
date +%s > "$qr/state/quiet-replay-last"
set +e
out=$(HOME="$work/home" NIFE_FUZZ_HOME="$qr" NIFE_FUZZ_KVM_DEVICE=/dev/null STUB_CALLS=/dev/null \
    NIFE_FUZZ_LOADAVG="$qr/loadavg" NIFE_FUZZ_QUIET_WAIT_SECONDS=0 STUB_CARGO_XTASK_OK=1 STUB_CARGO_SEEDS="$qr/seeds" \
    "$sup" --quiet-replay 2>&1)
rc=$?
set -e
[ "$rc" -eq 0 ] || fail "qr: not due: exit $rc ($out)"
printf '%s' "$out" | grep -q 'no quiet replay is due' || fail "qr: not due: no line ($out)"
want "qr: not due" "$(verdicts)" ""

# The disk bounds. The stub `df` reports the free space in $STUB_FREE_KIB and a stub `du` the size
# of a build directory in $STUB_SIZE_KIB, both in 1024-byte blocks, so no test fills a disk.
disk="$work/disk"
mkdir -p "$disk/home/.cargo/bin" "$disk/fuzz/work/0"
cp "$work/home/.cargo/bin/rustup" "$work/home/.cargo/bin/qemu-system-x86_64" "$work/home/.cargo/bin/df" "$disk/home/.cargo/bin/"
cat > "$disk/home/.cargo/bin/du" <<'STUB'
#!/bin/sh
printf '%s\t%s\n' "$(cat "$STUB_SIZE_KIB")" "$2"
STUB
# A stub `python3` stands in for the look at main and records that one ran.
cat > "$disk/home/.cargo/bin/python3" <<'STUB'
#!/bin/sh
echo "$*" >> "$STUB_LOOKS"
echo "stub look"
exit 1
STUB
chmod +x "$disk/home/.cargo/bin/du" "$disk/home/.cargo/bin/python3"
kib() { echo $(($1 * 1000000000 / 1024)); }  # GIGABYTES, as the supervisor counts them
# With `disk_exec=exec` (in a subshell started with `&`), the supervisor replaces that subshell, so
# `$!` is the supervisor's own pid and `kill` reaches it rather than orphaning it.
disk_exec=""
disk_env() {
    $disk_exec env HOME="$disk/home" NIFE_FUZZ_HOME="$disk/fuzz" STUB_CALLS=/dev/null STUB_LOOKS="$disk/looks" \
        STUB_FREE_KIB="$disk/free" STUB_SIZE_KIB="$disk/size" NIFE_RUSTUP_ATTEMPTS=1 NIFE_RUSTUP_BACKOFF=0 "$@"
}

# The floor: 20 GB by default, and the variable moves it.
kib 20 > "$disk/free"
disk_env "$sup" --has-room >/dev/null || fail "floor: 20 GB free counts as below the default floor"
echo $(($(kib 20) - 1)) > "$disk/free"
disk_env "$sup" --has-room >/dev/null && fail "floor: just under 20 GB free counts as room"
disk_env NIFE_FUZZ_FREE_FLOOR_GIGABYTES=19 "$sup" --has-room >/dev/null || fail "floor: the variable does not lower it"
disk_env NIFE_FUZZ_FREE_FLOOR_GIGABYTES=20GB "$sup" --has-room >/dev/null 2>&1 && fail "floor: a floor that is not a number was taken"

# Below the floor a window refuses to start and writes no row, before it looks at the seed file.
once_low=$(HOME="$work/home" NIFE_FUZZ_HOME="$seeds" NIFE_FUZZ_KVM_DEVICE=/dev/null STUB_CALLS=/dev/null \
    NIFE_RUSTUP_ATTEMPTS=1 NIFE_RUSTUP_BACKOFF=0 NIFE_FUZZ_FREE_FLOOR_GIGABYTES=1000000000 \
    "$sup" --once kernel-thread 0 2>&1) && fail "floor: a window started below it ($once_low)"
printf '%s' "$once_low" | grep -q 'below the 1000000000 GB floor' || fail "floor: no refusal ($once_low)"
[ ! -e "$seeds/state/windows.tsv" ] || fail "floor: a window row was written"

# The supervisor below the floor, with no slots so no guest can start: it writes one line however
# many times it checks, does not look at main, and writes one more line when the space comes back.
echo 0 > "$disk/free"
: > "$disk/looks"
(disk_exec='exec'; disk_env NIFE_FUZZ_GUESTS=0 NIFE_FUZZ_KVM_DEVICE=/dev/null NIFE_FUZZ_FOLLOW_EVERY=1 \
    "$sup" > "$disk/journal" 2>&1) &
supervisor=$!
# Wait for the line instead of sleeping a fixed time: a loaded host can take longer than three
# seconds to start the supervisor, and a fixed sleep then raised the free space before the first
# check ever saw it low, so no line was written and the count below was 0.
waited=0
until grep -q 'below the 20 GB floor' "$disk/journal" || [ "$waited" -ge 60 ]; do
    sleep 1
    waited=$((waited + 1))
done
[ ! -s "$disk/looks" ] || { kill "$supervisor"; fail "floor: a look ran below it: $(cat "$disk/looks")"; }
kib 100 > "$disk/free"
waited=0
until grep -q 'back above the 20 GB floor' "$disk/journal" || [ "$waited" -ge 60 ]; do
    sleep 1
    waited=$((waited + 1))
done
# Wait for the look that follows the line: a loaded host can be slower than a second between the
# line and the look.
waited=0
until [ -s "$disk/looks" ] || [ "$waited" -ge 60 ]; do
    sleep 1
    waited=$((waited + 1))
done
kill "$supervisor" 2>/dev/null || true
wait "$supervisor" 2>/dev/null || true
want "floor: lines while low" "$(grep -c 'below the 20 GB floor' "$disk/journal")" 1
want "floor: lines once back" "$(grep -c 'back above the 20 GB floor' "$disk/journal")" 1
[ -s "$disk/looks" ] || fail "floor: no look ran once the space came back ($(cat "$disk/journal"))"

# The build directory. A slot's first bound records its pin and keeps nothing it has not built
# against that pin; the same pin keeps `target/`; a newer pin clears it; a size past the cap clears it.
slot0="$disk/fuzz/work/0"
pin() { printf '[toolchain]\nchannel = "%s"\n' "$1" > "$slot0/rust-toolchain.toml"; }
bound() { disk_env "$sup" --bound-target 0 2>&1; }
echo 1 > "$disk/size"
pin nightly-2026-01-01
mkdir -p "$slot0/target" && : > "$slot0/target/artifact"
bound >/dev/null
[ ! -e "$slot0/target" ] || fail "toolchain: a target/ of an unknown toolchain was kept"
want "toolchain mark" "$(cat "$disk/fuzz/state/toolchain-0")" nightly-2026-01-01
mkdir -p "$slot0/target" && : > "$slot0/target/artifact"
said=$(bound)
[ -e "$slot0/target/artifact" ] || fail "toolchain: the same pin cleared target/ ($said)"
[ -z "$said" ] || fail "toolchain: the same pin said '$said'"
pin nightly-2026-01-02
said=$(bound)
[ ! -e "$slot0/target" ] || fail "toolchain: a newer pin kept target/"
printf '%s' "$said" | grep -q 'slot 0: cleared target/ before its next build: its toolchain is now nightly-2026-01-02' \
    || fail "toolchain: no line for the clear ($said)"
want "toolchain mark after a move" "$(cat "$disk/fuzz/state/toolchain-0")" nightly-2026-01-02
mkdir -p "$slot0/target" && : > "$slot0/target/artifact"
kib 10 > "$disk/size"
bound >/dev/null
[ -e "$slot0/target/artifact" ] || fail "cap: a target/ at the 10 GB cap was cleared"
echo $(($(kib 10) + 1)) > "$disk/size"
said=$(bound)
[ ! -e "$slot0/target" ] || fail "cap: a target/ past the 10 GB cap was kept"
printf '%s' "$said" | grep -q 'past the 10 GB cap' || fail "cap: no line for the clear ($said)"
mkdir -p "$slot0/target" && : > "$slot0/target/artifact"
disk_env NIFE_FUZZ_TARGET_CAP_GIGABYTES=11 "$sup" --bound-target 0 >/dev/null 2>&1
[ -e "$slot0/target/artifact" ] || fail "cap: the variable does not raise it"

# A stop is not a failure. The supervisor runs here with one slot in a throwaway repository of its
# own (the script and the helpers it calls, copied), a stub cargo standing in for a bounded build,
# and no look at main. TERM to the supervisor must end it with 0 once the stub is
# gone, and must write no row: the window was cut short, which is neither a finding nor an
# infrastructure failure. The second case sends TERM to the whole tree at once, as systemd's
# control-group stop does, with the stub ending on that signal and so reporting a failed build; that
# still writes no row. A stub cargo that fails outright ends the supervisor with 1 after five failed
# windows in a row, and records five rows.
stop="$work/stop"
mkdir -p "$stop/repo/helpers" "$stop/home/.cargo/bin"
# The scratch copy wraps kill to record the pids a stop signals when $KILL_LOG names a file, so
# the order can be read without depending on when the signals are delivered; it forwards every call
# to the shell's own kill. Cases that do not set $KILL_LOG are unaffected.
{
    head -n 1 "$here/continuous-fuzz.sh"
    cat <<'WRAP'
kill() {
    { [ -z "${KILL_LOG:-}" ] || printf '%s\n' "$*" >> "$KILL_LOG"; } 2>/dev/null || true
    command kill "$@"
}
WRAP
    tail -n +2 "$here/continuous-fuzz.sh"
} > "$stop/repo/helpers/continuous-fuzz.sh"
chmod +x "$stop/repo/helpers/continuous-fuzz.sh"
cp "$here/qemu-path.sh" "$here/fuzz_windows.py" "$stop/repo/helpers/"
# The scratch tree runs the vendored process bound, which is what helpers/qemu-bounded.sh wraps.
cp "$here/../vendor/crate-workflows/helpers/qemu-bounded.sh" "$stop/repo/helpers/qemu-bounded.sh"
# The supervisor runs the vendored retry engine, which is what helpers/rustup-retry.sh wraps.
cp "$here/../vendor/crate-workflows/helpers/rustup-retry.sh" "$stop/repo/helpers/"
cp "$here/../rust-toolchain.toml" "$stop/repo/"
git -C "$stop/repo" init -q
git -C "$stop/repo" add -A
git -C "$stop/repo" -c user.name=selftest -c user.email=selftest@invalid commit -q -m selftest
cp "$work/home/.cargo/bin/rustup" "$work/home/.cargo/bin/qemu-system-x86_64" "$work/home/.cargo/bin/df" "$stop/home/.cargo/bin/"
cat > "$stop/home/.cargo/bin/cargo" <<'STUB'
#!/bin/sh
# STUB_CARGO_MODE=sleep: say so and wait to be stopped; fail: exit 1 at once; sleep-fail: sleep
# STUB_CARGO_SLEEP seconds, then exit 1; fail-slot-sleep-replay: exit 1 in a slot's worktree,
# sleep in quiet-replay's. Which runs first depends on the supervisor's look and the worker's
# start, so the modes follow the worktree rather than call order.
# STUB_CARGO_EXIT_DELAY=N (sleep mode): on TERM, take N seconds to exit, as a loaded host does.
case "$STUB_CARGO_MODE" in
    sleep)
        echo $$ > "$STUB_CARGO_PID"
        if [ -n "$STUB_CARGO_EXIT_DELAY" ]; then
            trap 'trap "" TERM; sleep "$STUB_CARGO_EXIT_DELAY"; exit 143' TERM
            sleep 600 &
            wait
        fi
        exec sleep 600
        ;;
    sleep-fail)
        case "$PWD" in */work/quiet-replay) exit 1 ;; esac
        echo $$ > "$STUB_CARGO_PID"
        if [ -n "${STUB_CARGO_HOLD:-}" ]; then
            while [ ! -e "$STUB_CARGO_HOLD" ] && [ -d "${STUB_CARGO_HOLD%/*}" ]; do sleep 0.1; done
            exit 1
        fi
        sleep "${STUB_CARGO_SLEEP:-0}"
        exit 1
        ;;
    fail-slot-sleep-replay)
        case "$PWD" in
            */work/quiet-replay)
                if [ -n "${STUB_CARGO_ANCESTORS:-}" ]; then
                    p=$$
                    : > "$STUB_CARGO_ANCESTORS"
                    while :; do
                        p=$(ps -o ppid= -p "$p" 2>/dev/null | tr -d ' ') || break
                        [ -n "$p" ] && [ "$p" -gt 1 ] || break
                        echo "$p" >> "$STUB_CARGO_ANCESTORS"
                    done
                fi
                echo $$ > "$STUB_CARGO_PID"
                exec sleep 600
                ;;
        esac
        exit 1
        ;;
esac
exit 1
STUB
chmod +x "$stop/home/.cargo/bin/cargo"
# A stub python3 for the look at main only: `look` succeeds once, after the case creates
# $stop/follow, and every later look fails; `apply` succeeds. Every other call is the real
# python3, so the supervisor's rows still go through helpers/fuzz_windows.py.
realpython="$(command -v python3)"
cat > "$stop/home/.cargo/bin/python3" <<STUB
#!/bin/sh
case "\$*" in
    *fuzz_windows.py*awaiting-replay*)
        if [ -n "\${STUB_CARGO_HOLD:-}" ]; then
            while [ ! -s "$stop/cargo-pid" ] && [ -d "$stop" ]; do sleep 0.1; done
        fi
        ;;
    *fuzz-follow-main.py*look*)
        [ -e "$stop/follow" ] || { echo "stub look: main has not moved"; exit 1; }
        rm -f "$stop/follow"
        echo 0123456789abcdef0123456789abcdef01234567
        exit 0
        ;;
    *fuzz-follow-main.py*apply*) exit 0 ;;
esac
exec $realpython "\$@"
STUB
chmod +x "$stop/home/.cargo/bin/python3"
# Start the supervisor, as `exec` in a subshell so that $! is its own pid.
stop_start() { # MODE
    rm -rf "$stop/fuzz" "$stop/cargo-pid" "$stop/follow" "$stop/kill-log" "$stop/ancestors"
    git -C "$stop/repo" worktree prune
    [ -z "${stop_prepare:-}" ] || "$stop_prepare"
    (exec env HOME="$stop/home" NIFE_FUZZ_HOME="$stop/fuzz" NIFE_FUZZ_KVM_DEVICE=/dev/null STUB_CALLS=/dev/null \
        STUB_CARGO_MODE="$1" STUB_CARGO_PID="$stop/cargo-pid" \
        NIFE_RUSTUP_ATTEMPTS=1 NIFE_RUSTUP_BACKOFF=0 \
        NIFE_FUZZ_GUESTS=1 NIFE_FUZZ_FOLLOW_EVERY="${stop_follow:-0}" NIFE_FUZZ_TICK=1 \
        NIFE_FUZZ_FAILURE_BACKOFF="${stop_backoff:-0}" NIFE_FUZZ_LOADAVG="$stop/loadavg" \
        NIFE_FUZZ_QUIET_WAIT_SECONDS=0 STUB_CARGO_EXIT_DELAY="${stop_exit_delay:-}" \
        STUB_CARGO_SLEEP="${stop_sleep:-}" STUB_CARGO_HOLD="${stop_hold_release:-}" \
        KILL_LOG="${stop_kill_log:-}" \
        STUB_CARGO_ANCESTORS="${stop_ancestors:-}" "$stop/repo/helpers/continuous-fuzz.sh" > "$stop/journal" 2>&1) &
    stop_sup=$!
}
stop_wait_for_stub() {
    waited=0
    until [ -s "$stop/cargo-pid" ] || [ "$waited" -ge 90 ]; do
        sleep 1
        waited=$((waited + 1))
    done
    [ -s "$stop/cargo-pid" ] || { kill "$stop_sup" 2>/dev/null || true; fail "stop: the stub build never started ($(cat "$stop/journal"))"; }
}
stop_wait_for_exit() { # NAME: sets stop_rc
    waited=0
    while kill -0 "$stop_sup" 2>/dev/null && [ "$waited" -lt 60 ]; do
        sleep 1
        waited=$((waited + 1))
    done
    if kill -0 "$stop_sup" 2>/dev/null; then
        kill -9 "$stop_sup" 2>/dev/null || true
        fail "$1: the supervisor was still running 60 s after the stop ($(cat "$stop/journal"))"
    fi
    set +e
    wait "$stop_sup"
    stop_rc=$?
    set -e
}
stop_check_clean() { # NAME
    [ "$stop_rc" -eq 0 ] || fail "$1: exit $stop_rc, wanted 0 ($(cat "$stop/journal"))"
    [ ! -e "$stop/fuzz/state/windows.tsv" ] || fail "$1: a window row was written: $(cat "$stop/fuzz/state/windows.tsv")"
    ls "$stop/fuzz/state/held"/* >/dev/null 2>&1 && fail "$1: a log was held"
    # A signaled process can take a few seconds to exit on a loaded host, so it gets 5 s. One that
    # has exited and waits for a late-reaping subreaper is not live (helpers/live-process.sh).
    stub_pid="$(cat "$stop/cargo-pid")"
    ! process_is_live_after 5 "$stub_pid" || fail "$1: the stub build outlived the supervisor by more than 5 s"
    want "$1 seed kept" "$(cat "$stop/fuzz/state/next-0")" "10000000000"
}

# Hold one budget expiry at FIRST, with its log, under $stop/fuzz, as a window would: the row names
# the repository's own commit, so a replay of it checks out a commit that exists.
stop_hold() { # FIRST
    mkdir -p "$stop/fuzz/state/held"
    chmod 700 "$stop/fuzz/state/held"
    # The log first: a supervisor that reads the row before the log exists would find nothing to
    # replay, and wait a look interval for the next chance.
    printf 'panicked at x: budget-expired: actor 2 neither finished nor parked\n' \
        > "$stop/fuzz/state/held/20261214T000000Z-$1.log"
    NIFE_FUZZ_HOME="$stop/fuzz" "$stop/repo/helpers/continuous-fuzz.sh" --append-row \
        "$(date -u +%Y-%m-%dT%H:%M:%SZ)" kernel-thread 0 "$1" 0 61000 held-budget-expired \
        "$(git -C "$stop/repo" rev-parse --short HEAD)"
}
# Wait up to 90 s for MORE than $2 slot-0 infrastructure rows, which says the supervisor has restarted, installed
# its stop trap and started a window: a TERM before the trap exists ends a script with 143.
stop_wait_more_rows() { # NAME MORE
    waited=0
    have="$(awk -F'\t' '$3 == 0 && $7 == "infrastructure"' "$stop/fuzz/state/windows.tsv" 2>/dev/null | wc -l | tr -d ' ')"
    while [ "$have" -le "$2" ] && [ "$waited" -lt 90 ]; do
        sleep 1
        waited=$((waited + 1))
        have="$(awk -F'\t' '$3 == 0 && $7 == "infrastructure"' "$stop/fuzz/state/windows.tsv" 2>/dev/null | wc -l | tr -d ' ')"
    done
}
# Wait up to 90 s for FILE to hold a line matching PATTERN; fail with NAME and the journal if not.
stop_wait_for_line() { # NAME FILE PATTERN
    waited=0
    until grep -q "$3" "$2" 2>/dev/null || [ "$waited" -ge 90 ]; do
        sleep 1
        waited=$((waited + 1))
    done
    grep -q "$3" "$2" 2>/dev/null || { kill "$stop_sup" 2>/dev/null || true; fail "$1: no '$3' in $2 ($(cat "$stop/journal"))"; }
}

# The host reads quiet for every stop case unless one says otherwise; the load average is a file
# so that no case depends on the load of the machine that runs it.
printf '0.00 0.00 0.00 1/100 1\n' > "$stop/loadavg"

stop_start sleep
stop_wait_for_stub
kill -TERM "$stop_sup"
stop_wait_for_exit "stop by TERM"
stop_check_clean "stop by TERM"

# The same stop with a build that takes two seconds to exit after the signal: the check must wait
# for it rather than call it a leak (#4753).
stop_exit_delay=2
stop_start sleep
stop_wait_for_stub
kill -TERM "$stop_sup"
stop_wait_for_exit "stop by TERM, slow build exit"
stop_check_clean "stop by TERM, slow build exit"
stop_exit_delay=

stop_start sleep
stop_wait_for_stub
# Everything below the supervisor and the supervisor itself, at once. The list is a snapshot, and
# the supervisor's tick `sleep` and its command substitutions come and go, so a process listed
# here may exit before the signal reaches it. kill then answers "No such process" and status 1
# after signaling the rest, as systemd's stop of a control group skips a process already gone.
# That answer alone is not a failure; any other is. The supervisor is signaled first and the rest
# from the top down, as its own stop does, so a shell that waits on a child notes the stop before
# the child's end can carry it on to a verdict (nifeos/nife#5261).
# shellcheck disable=SC2046  # a list of pids
if ! stop_kill=$(kill -TERM "$stop_sup" $(ps -A -o pid= -o ppid= | awk -v root="$stop_sup" '
    { parent[$1] = $2 }
    END {
        depth[root] = 0
        grow = 1
        while (grow) {
            grow = 0
            for (p in parent) if (!(p in depth) && (parent[p] in depth)) {
                depth[p] = depth[parent[p]] + 1
                grow = 1
            }
        }
        for (p in depth) if (p != root) print depth[p], p
    }' | sort -n -k1,1 -k2,2 | awk '{ print $2 }') 2>&1); then
    if printf '%s\n' "$stop_kill" | grep -v 'No such process' | grep -q .; then
        fail "stop of the whole tree: kill: $stop_kill"
    fi
fi
stop_wait_for_exit "stop of the whole tree"
stop_check_clean "stop of the whole tree"

# Five failed windows in a row still end the supervisor with 1, and each is recorded.
stop_start fail
stop_wait_for_exit "five failures"
[ "$stop_rc" -eq 1 ] || fail "five failures: exit $stop_rc, wanted 1 ($(cat "$stop/journal"))"
printf '%s' "$(cat "$stop/journal")" | grep -q '5 failed windows in a row' || fail "five failures: no message ($(cat "$stop/journal"))"
want "five failures rows" "$(wc -l < "$stop/fuzz/state/windows.tsv" | tr -d ' ')" 5

# A held budget expiry waits for its replay; the cases below hook it into stop_start.
stop_seed_held() { stop_hold 20000000000; }

# A running window is not evicted by the drain. The held budget expiry waits while the slot's
# build is running (the stub cargo holds until released, and the supervisor's first replay look
# waits for that build's pid), so the supervisor sets the drain with the window provably running.
# The window's row must appear before any replay verdict, or the drain would have cut a window
# short and lost the row and its seed. Then the replay runs and the supervisor starts again.
stop_prepare=stop_seed_held
stop_backoff=3
stop_hold_release="$stop/window-hold"
stop_start sleep-fail
stop_wait_for_line "a drain, a running window" "$stop/journal" 'waits for its quiet replay'
[ -s "$stop/cargo-pid" ] \
    || { kill "$stop_sup" 2>/dev/null || true; fail "a drain, a running window: the build had not started when the drain was announced ($(cat "$stop/journal"))"; }
grep -q 'quiet-replay' "$stop/fuzz/state/windows.tsv" 2>/dev/null \
    && { kill "$stop_sup" 2>/dev/null || true; fail "a drain, a running window: a replay verdict was written while the window ran"; }
sleep 3
grep -q 'quiet-replay' "$stop/fuzz/state/windows.tsv" 2>/dev/null \
    && { kill "$stop_sup" 2>/dev/null || true; fail "a drain, a running window: the drain did not wait for the running window"; }
: > "$stop/window-hold"
stop_wait_for_line "a drain, a running window: its row" "$stop/fuzz/state/windows.tsv" 'infrastructure'
stop_wait_for_line "a drain, a running window: its replay" "$stop/fuzz/state/windows.tsv" 'quiet-replay'
# The supervisor is restarting; wait for it to start a window before the stop reaches it.
stop_wait_more_rows "a drain, a running window: restarted" 1
kill -TERM "$stop_sup"
stop_wait_for_exit "a drain, a running window"
stop_prepare=
stop_backoff=
stop_hold_release=
[ "$stop_rc" -eq 0 ] || fail "a drain, a running window: exit $stop_rc, wanted 0 ($(cat "$stop/journal"))"
want "a drain, a running window: its row" \
    "$(awk -F'	' '$3 == 0 && $4 == 10000000000 { print $4 "	" $7 }' "$stop/fuzz/state/windows.tsv")" \
    "10000000000	infrastructure"
[ "$(cat "$stop/fuzz/state/next-0")" -gt 10000000000 ] \
    || fail "a drain, a running window: the slot did not move past the seed it ran"
want "a drain, a running window: the verdict" \
    "$(awk -F'\t' '$3 == "quiet-replay" { print $2, $4, $5, $7 }' "$stop/fuzz/state/windows.tsv")" \
    "kernel-thread 20000000000 0 replay-unconfirmed"
want "a drain, a running window: one drain" "$(grep -c 'waits for its quiet replay' "$stop/journal")" 1
want "a drain, a running window: the window row comes first" \
    "$(awk -F'\t' '($3 == "quiet-replay" || ($3 == 0 && $4 == 10000000000)) { print $3 "	" $4 "	" $7; exit }' "$stop/fuzz/state/windows.tsv")" \
    "0	10000000000	infrastructure"

# A window waits: the supervisor drains its one slot, replays it (the stub build fails, so
# replay-unconfirmed), and starts again from its commit, which installs the toolchain a second
# time; then five failed windows end it as before. The back-off keeps the slot from failing five
# times before the loop's first look.
stop_prepare=stop_seed_held
stop_backoff=3
stop_start fail
stop_wait_for_exit "a replay drain"
stop_prepare=
stop_backoff=
[ "$stop_rc" -eq 1 ] || fail "a replay drain: exit $stop_rc, wanted 1 ($(cat "$stop/journal"))"
want "a replay drain: drains" "$(grep -c 'waits for its quiet replay' "$stop/journal")" 1
want "a replay drain: starts again" "$(grep -c 'installing or confirming the pinned toolchain' "$stop/journal")" 2
want "a replay drain: verdict" \
    "$(awk -F'\t' '$3 == "quiet-replay" { print $2, $4, $5, $7 }' "$stop/fuzz/state/windows.tsv")" \
    "kernel-thread 20000000000 0 replay-unconfirmed"
want "a replay drain: its log" "$(ls "$stop/fuzz/logs/quiet-replay" | wc -l | tr -d ' ')" 1

# A stop during a replay writes no verdict: the stub fails in a slot's worktree (the slot's
# window) and sleeps in quiet-replay (the replay's build), so the stop lands inside the replay
# however the supervisor's first look and the worker's start race. Nothing is counted, and the
# pending list is removed.
stop_prepare=stop_seed_held
stop_backoff=3
stop_start fail-slot-sleep-replay
stop_wait_for_stub
kill -TERM "$stop_sup"
stop_wait_for_exit "a stop during a replay"
stop_prepare=
stop_backoff=
[ "$stop_rc" -eq 0 ] || fail "a stop during a replay: exit $stop_rc, wanted 0 ($(cat "$stop/journal"))"
want "a stop during a replay: no verdict" \
    "$(awk -F'\t' '$3 == "quiet-replay"' "$stop/fuzz/state/windows.tsv" | wc -l | tr -d ' ')" 0
[ ! -e "$stop/fuzz/state/quiet-replay-tries" ] || fail "a stop during a replay: a try was counted"
want "a stop during a replay: no log" "$(ls "$stop/fuzz/logs/quiet-replay" 2>/dev/null | wc -l | tr -d ' ')" 0
[ ! -e "$stop/fuzz/state/quiet-replay-pending" ] || fail "a stop during a replay: the pending list was left behind"

# A stop signals the shell that notes it before the process that shell waits for, and its
# descendants from the top down (nifeos/nife#5261). The scratch copy's kill wrapper records the
# order the stop signals pids without depending on when signals are delivered, and the replay's
# stub cargo records its ancestor chain. The replay shell is the top ancestor below the supervisor,
# and the stop must signal it first and then each process down the chain before the one below it.
stop_prepare=stop_seed_held
stop_backoff=3
stop_ancestors="$stop/ancestors"
stop_kill_log="$stop/kill-log"
stop_start fail-slot-sleep-replay
stop_wait_for_stub
kill -TERM "$stop_sup"
stop_wait_for_exit "a stop's order"
stop_prepare=
stop_backoff=
stop_ancestors=
stop_kill_log=
[ "$stop_rc" -eq 0 ] || fail "a stop's order: exit $stop_rc, wanted 0 ($(cat "$stop/journal"))"
[ -f "$stop/kill-log" ] && grep -q -- '^-TERM ' "$stop/kill-log" \
    || fail "a stop's order: no stop signal was recorded ($(cat "$stop/journal"))"
[ -s "$stop/ancestors" ] || fail "a stop's order: the replay's cargo recorded no ancestor chain"
stop_terms="$work/stop-terms"
awk '$1 == "-TERM" { for (i = 2; i <= NF; i++) print $i }' "$stop/kill-log" > "$stop_terms"
stop_order_bad="$(
    awk -v sup="$stop_sup" -v cargo="$(cat "$stop/cargo-pid")" '
        NR == FNR { if (!($0 in pos)) pos[$0] = ++n; next }
        $0 == sup { seen = 1; next }
        seen { next }
        { chain[++len] = $0 }
        END {
            if (!seen) { print "the supervisor is not in the cargo ancestor chain"; exit }
            if (len == 0) { print "no ancestor between the cargo and the supervisor"; exit }
            want = 0
            for (i = len; i >= 1; i--) {
                p = chain[i]
                if (!(p in pos)) { print "the stop never signaled ancestor " p; exit }
                if (pos[p] <= want) { print "the stop signaled " p " before its parent"; exit }
                want = pos[p]
            }
            if (!(cargo in pos)) { print "the stop never signaled the cargo"; exit }
            if (pos[cargo] <= want) { print "the stop signaled the cargo before its parent"; exit }
            if (pos[chain[len]] != 1) { print "the first stop signal was " pos[chain[len]] " in the list, not the replay shell"; exit }
            print ""
        }' "$stop_terms" "$stop/ancestors")"
[ -z "$stop_order_bad" ] || fail "a stop's order: $stop_order_bad"

# The drain a move to main already makes runs the replays too. The first look at main fails; then
# a held budget expiry appears and the stub's next look succeeds, so the move's drain finds the
# replay due and writes its verdict before `apply`.
stop_follow=1
stop_backoff=3
stop_start fail
# Wait for the first look, which fails and says so: the replay look has run by then, so the row
# added next waits for the move's drain and not for one of its own.
stop_wait_for_line "a follow drain with a replay: starts" "$stop/journal" 'staying at'
stop_hold 20000000000
: > "$stop/follow"
stop_wait_for_line "a follow drain with a replay" "$stop/journal" 'is at 0123456789abcdef0123456789abcdef01234567 with its required checks green'
stop_wait_for_line "a follow drain with a replay: the verdict" "$stop/fuzz/state/windows.tsv" 'quiet-replay'
# Let the restarted supervisor take its own stop trap before the stop reaches it.
stop_wait_more_rows "a follow drain with a replay: restarted" 1
kill -TERM "$stop_sup"
stop_wait_for_exit "a follow drain with a replay"
stop_follow=
stop_backoff=
[ "$stop_rc" -eq 0 ] || fail "a follow drain with a replay: exit $stop_rc, wanted 0 ($(cat "$stop/journal"))"
want "a follow drain with a replay: verdict" \
    "$(awk -F'\t' '$3 == "quiet-replay" { print $2, $4, $5, $7 }' "$stop/fuzz/state/windows.tsv")" \
    "kernel-thread 20000000000 0 replay-unconfirmed"
want "a follow drain with a replay: one move" "$(grep -c 'with its required checks green' "$stop/journal")" 1

echo "continuous-fuzz-selftest: ok"
