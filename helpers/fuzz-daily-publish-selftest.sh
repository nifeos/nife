#!/bin/sh
# helpers/fuzz-daily-publish-selftest.sh: the daily publish runs before the supervisor's first window.
#
# A dry run against an empty NIFE_FUZZ_HOME in a scratch directory must exit 0, print the release tag
# and both asset paths, and leave an empty windows.tsv. It fails if the script touches state/windows.tsv
# without creating state/ first, the way the first install behaves when the timer fires before the
# supervisor has written anything. Nothing here runs gh or reads a real home.
#
# A second dry run plants a windows.tsv. Slot 0 holds a replay finding whose held seed is 7777777,
# then runs clean windows from one seed past it, the way the supervisor does. Slot 2 holds a hang,
# then runs clean. Slot 1 runs clean throughout, with one infrastructure window. The table must name
# no range whose first seed less one, or whose last seed, is the held seed; it must leave out every
# range of slots 0 and 2 from the held window on, and keep their earlier ranges and all of slot 1's.
# The seeds are synthetic.
#
# A third dry run plants lines where a row cut short has the next row on its end, as the host's
# windows.tsv held after a full disk. They must be skipped and counted, make no status of their
# pieces, and withhold each slot they name. The Filer cases hold the open-cause line: causes parked
# or to be filed and their held logs, apart from the held logs under causes already filed. The last
# cases read the module's fixture: a quiet replay's verdict row is well formed, is never a clean
# range and counts in no window total, and the report's malformed count matches
# `python3 -I helpers/fuzz_windows.py check` on the same file.
#
# Name: provisional, minted 2026-11-01 (UTC) by lane/fuzz-publish-creates-state.
set -eu

here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/fuzz-daily-publish-selftest.XXXXXX")"
trap 'rm -rf "$work"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

NIFE_FUZZ_HOME="$work/home"
export NIFE_FUZZ_HOME
mkdir -p "$NIFE_FUZZ_HOME"

fail() { echo "fuzz-daily-publish-selftest: $1" >&2; exit 1; }

"$here/fuzz-daily-publish.sh" --dry-run >"$work/stdout" 2>"$work/stderr" \
    || fail "dry run on an empty home exited non-zero: $(cat "$work/stderr")"

today="$(date -u +%Y-%m-%d)"
grep -q "release fuzz-$today on nifeos/nife" "$work/stdout" || fail "the dry run did not print the tag"
grep -q "$NIFE_FUZZ_HOME/out/$today/report.md" "$work/stdout" || fail "the dry run did not list report.md"
grep -q "$NIFE_FUZZ_HOME/out/$today/clean-ranges.tsv" "$work/stdout" || fail "the dry run did not list clean-ranges.tsv"
[ -f "$NIFE_FUZZ_HOME/state/windows.tsv" ] || fail "state/windows.tsv was not created"
[ ! -s "$NIFE_FUZZ_HOME/state/windows.tsv" ] || fail "state/windows.tsv is not empty"
[ ! -e "$NIFE_FUZZ_HOME/state/held" ] || fail "the script created state/held"

NIFE_FUZZ_HOME="$work/planted"
export NIFE_FUZZ_HOME
mkdir -p "$NIFE_FUZZ_HOME/state"
held_seed=7777777
# utc, driver, slot, first, ran, ms, status, commit. Slot 0's held window starts at 7777000 and ran
# 777 seeds before its replay, so the supervisor resumes the slot at 7777778.
{
    row() { printf '2000-01-01T00:00:%02dZ\t%s\t%s\t%s\t%s\t60000\t%s\taaaaaaa\n' "$@"; }
    row 1 kernel-thread 0 7776000 1000 ok
    row 2 confined 1 1000000 500 ok
    row 3 kernel-thread 2 3000000 400 ok
    row 4 kernel-thread 0 7777000 777 held-finding
    row 5 confined 1 1000500 0 infrastructure
    row 6 kernel-thread 2 3000400 0 held-hang
    row 7 kernel-thread 0 7777778 1000 ok
    row 8 confined 1 1000501 500 ok
    row 9 kernel-thread 2 3000401 400 ok
    row 10 kernel-thread 0 7778778 1000 ok
    row 11 confined 1 1001001 500 ok
    row 12 confined 3 5000000 10 held-budget-expired
    row 13 confined 3 5000011 500 ok
} > "$NIFE_FUZZ_HOME/state/windows.tsv"

"$here/fuzz-daily-publish.sh" --dry-run >"$work/stdout" 2>"$work/stderr" \
    || fail "dry run on a planted home exited non-zero: $(cat "$work/stderr")"
ranges="$NIFE_FUZZ_HOME/out/$today/clean-ranges.tsv"

# Columns: driver, first, ran, commit.
located="$(awk -F'\t' -v h="$held_seed" '$2 - 1 == h || $2 + $3 - 1 == h' "$ranges")"
[ -z "$located" ] || fail "a published range locates the held seed: $located"

firsts="$(cut -f2 "$ranges" | sort -n | tr '\n' ' ')"
[ "$firsts" = "1000000 1000501 1001001 3000000 7776000 " ] \
    || fail "published first seeds are '$firsts', want all of slot 1's and the ranges of slots 0 and 2 before their held windows, and none of slot 3 (held-budget-expired is held like the rest)"

# The Filer line: host-local counts and times, read from a stub filer, a stub systemctl and a stub
# ledger. Only the filer's closing tally is kept: the cause lines it prints must not reach the report.
# The stub prints the lines a dry run prints: two parked causes of 4 and 9 held logs, a filed cause
# of 3 (whose count the publisher must not take as open), a cause to file of 2 when the tally says
# one is to file, and a refusal. The signatures and the finding id must not reach the report.
cat > "$work/bin-filer" <<'STUB'
#!/bin/sh
echo "fuzz-filer: finding 0123456789abcdef (held 3d) is refused: no window row names it" >&2
echo "fuzz-filer: cause abcdef123456 (budget): 4 held logs, parked: a budget is filed only when a rule says file"
echo "fuzz-filer: cause abcdef654321 (hang): 9 held logs, parked: a hang is filed only when a rule says file"
echo "fuzz-filer: cause fedcba123456 (replay): 3 held logs, one advisory"
case "$FILER_TALLY" in
    *", 1 to file"*) echo "fuzz-filer: would file finding 76543210fedcba98 (held 2h) for cause 0a1b2c3d4e5f (crash, 2 held logs)" ;;
esac
echo "fuzz-filer: $FILER_TALLY"
STUB
cat > "$work/bin-systemctl" <<'STUB'
#!/bin/sh
case "$1" in
    is-enabled) [ -n "$TIMER_STATE" ] && echo "$TIMER_STATE"; [ "$TIMER_STATE" = enabled ] ;;
    show) echo "LastTriggerUSec=$TIMER_LAST" ;;
esac
STUB
chmod +x "$work/bin-filer" "$work/bin-systemctl"
printf '# comment\n2026-11-07T12:00:00Z\tabcdef0123456789\tfiled\tGHSA-xxxx-xxxx-xxxx\n2026-11-07T12:05:00Z\tfedcba\tcause\tGHSA-xxxx\t3\tabc\n' > "$work/ledger.tsv"

filer_line() { # name, want (the whole line), then environment assignments for env(1)
    name="$1"; want="$2"; shift 2
    rm -rf "$work/fl"; mkdir -p "$work/fl"
    env NIFE_FUZZ_HOME="$work/fl" NIFE_FUZZ_FILER="$work/bin-filer" NIFE_FUZZ_SYSTEMCTL="$work/bin-systemctl" \
        NIFE_FUZZ_FILER_LEDGER="$work/ledger.tsv" "$@" "$here/fuzz-daily-publish.sh" --dry-run >/dev/null 2>&1 \
        || fail "$name: the dry run exited non-zero"
    got="$(grep '^Filer:' "$work/fl/out/$today/report.md")"
    [ "$got" = "Filer: $want" ] || fail "$name: line is '$got', want 'Filer: $want'"
    [ "$(grep -c '^Filer:' "$work/fl/out/$today/report.md")" = 1 ] || fail "$name: not exactly one Filer line"
    ! grep -q 'abcdef\|fedcba\|0a1b2c\|0123456789\|76543210' "$work/fl/out/$today/report.md" || fail "$name: a cause line leaked into the report"
    open="$(grep '^Open causes:' "$work/fl/out/$today/report.md")"
}

# 300 held logs: 13 under the two parked causes, 1 refused, 2 suppressed, so 284 under filed causes;
# with a cause to file, its 2 logs are open too.
ok_tally='300 held logs, 4 causes, 1 filed before, 2 parked, 2 suppressed, 1 refused, none to file'
ok_counts='held=300 causes=4 filed=1 parked=2 unfiled=0 suppressed=2 refused=1 open-logs=13 filed-logs=284'
unknown_counts='held=unknown causes=unknown filed=unknown parked=unknown unfiled=unknown suppressed=unknown refused=unknown open-logs=unknown filed-logs=unknown'
filer_line "healthy" \
    "$ok_counts ledger-newest=2026-11-07T12:05:00Z timer-enabled=yes timer-last-run=2026-11-17T09:30:00Z" \
    FILER_TALLY="$ok_tally" TIMER_STATE=enabled TIMER_LAST="Tue 2026-11-17 09:30:00 UTC"
[ "$open" = "Open causes: 2 (0 unfiled, 2 parked), 13 held logs. Held logs under causes already filed: 284. Inputs are not published until the fix merges." ] \
    || fail "healthy: the open line is '$open'"
filer_line "causes to file" \
    "held=300 causes=5 filed=1 parked=2 unfiled=1 suppressed=2 refused=1 open-logs=15 filed-logs=282 ledger-newest=2026-11-07T12:05:00Z timer-enabled=yes timer-last-run=2026-11-17T09:30:00Z" \
    FILER_TALLY='300 held logs, 5 causes, 1 filed before, 2 parked, 2 suppressed, 1 refused, 1 to file; the dry run sent nothing and wrote nothing' \
    TIMER_STATE=enabled TIMER_LAST="Tue 2026-11-17 09:30:00 UTC"
[ "$open" = "Open causes: 3 (1 unfiled, 2 parked), 15 held logs. Held logs under causes already filed: 282. Inputs are not published until the fix merges." ] \
    || fail "causes to file: the open line is '$open'"
# A tally whose counts cannot add up (fewer held logs than the open causes hold) gives no log split.
filer_line "counts that do not add up" \
    "held=5 causes=4 filed=1 parked=2 unfiled=0 suppressed=2 refused=1 open-logs=unknown filed-logs=unknown ledger-newest=2026-11-07T12:05:00Z timer-enabled=yes timer-last-run=2026-11-17T09:30:00Z" \
    FILER_TALLY='5 held logs, 4 causes, 1 filed before, 2 parked, 2 suppressed, 1 refused, none to file' \
    TIMER_STATE=enabled TIMER_LAST="Tue 2026-11-17 09:30:00 UTC"
filer_line "timer disabled and never run" \
    "$ok_counts ledger-newest=2026-11-07T12:05:00Z timer-enabled=no timer-last-run=never" \
    FILER_TALLY="$ok_tally" TIMER_STATE=disabled TIMER_LAST=n/a
filer_line "systemctl silent" \
    "$ok_counts ledger-newest=2026-11-07T12:05:00Z timer-enabled=unknown timer-last-run=unknown" \
    FILER_TALLY="$ok_tally" TIMER_STATE= TIMER_LAST=
filer_line "no tally" \
    "$unknown_counts ledger-newest=2026-11-07T12:05:00Z timer-enabled=yes timer-last-run=2026-11-17T09:30:00Z" \
    FILER_TALLY='the token is refused' TIMER_STATE=enabled TIMER_LAST="Tue 2026-11-17 09:30:00 UTC"
[ "$open" = "Open causes: unknown; the filer's tally could not be read. Inputs are not published until the fix merges." ] \
    || fail "no tally: the open line is '$open'"
filer_line "no ledger" \
    "$ok_counts ledger-newest=none timer-enabled=yes timer-last-run=2026-11-17T09:30:00Z" \
    FILER_TALLY="$ok_tally" TIMER_STATE=enabled TIMER_LAST="Tue 2026-11-17 09:30:00 UTC" \
    NIFE_FUZZ_FILER_LEDGER="$work/absent.tsv"
filer_line "no filer installed" \
    "$unknown_counts ledger-newest=2026-11-07T12:05:00Z timer-enabled=yes timer-last-run=2026-11-17T09:30:00Z" \
    NIFE_FUZZ_FILER="$work/absent-filer" TIMER_STATE=enabled TIMER_LAST="Tue 2026-11-17 09:30:00 UTC"

# The publish path refuses a missing or stale token by name, before any gh call. A stub gh on PATH
# records each call; every refusal must exit non-zero, name its cause in one line, print no token,
# and call nothing. The last case, a token with an hour left, must reach the stub exactly once.
mkdir -p "$work/bin"
# GH_STUB_RELEASE sets what `gh release view` finds: unset, no release; `same`, the two ruled
# assets; `partial`, report.md alone; `extra`, the two plus one more; `error`, a network failure.
cat > "$work/bin/gh" <<STUB
#!/bin/sh
echo called >> "$work/gh-calls"
echo "\$*" >> "$work/gh-args"
if [ "\$1 \$2" = "release view" ]; then
    case "\${GH_STUB_RELEASE:-}" in
        same) printf 'report.md\\nclean-ranges.tsv\\n' ;;
        partial) echo report.md ;;
        extra) printf 'clean-ranges.tsv\\nreport.md\\nnotes.txt\\n' ;;
        error) echo 'error connecting to api.github.com' >&2; exit 1 ;;
        *) echo 'release not found' >&2; exit 1 ;;
    esac
fi
STUB
chmod +x "$work/bin/gh"

secret=ghs_selftestsecret0123456789
offset_time() { # seconds from now, as the mint helper writes it
    date -u -d "@$(($(date +%s) + $1))" +%Y-%m-%dT%H:%M:%SZ 2>/dev/null \
        || date -u -r "$(($(date +%s) + $1))" +%Y-%m-%dT%H:%M:%SZ
}

refuses() { # name, want (text in the message), then environment assignments for env(1)
    name="$1"; want="$2"; shift 2
    rm -f "$work/gh-calls"
    set +e
    env -u GH_TOKEN -u GH_TOKEN_EXPIRES_AT PATH="$work/bin:$PATH" NIFE_FUZZ_PUBLISH=1 "$@" \
        "$here/fuzz-daily-publish.sh" --publish >"$work/stdout" 2>"$work/stderr"
    status=$?
    set -e
    [ "$status" -ne 0 ] || fail "$name: exited 0"
    grep -q -- "$want" "$work/stderr" || fail "$name: message lacks '$want': $(cat "$work/stderr")"
    [ "$(wc -l < "$work/stderr" | tr -d ' ')" = 1 ] || fail "$name: message is not one line"
    ! grep -q "$secret" "$work/stdout" "$work/stderr" || fail "$name: the token was printed"
    [ ! -e "$work/gh-calls" ] || fail "$name: gh was called"
}

refuses "token unset" "GH_TOKEN is not set; see fuzz-token" \
    GH_TOKEN_EXPIRES_AT="$(offset_time 3600)"
refuses "token empty" "GH_TOKEN is not set; see fuzz-token" \
    GH_TOKEN= GH_TOKEN_EXPIRES_AT="$(offset_time 3600)"
refuses "expiry unset" "GH_TOKEN_EXPIRES_AT is not set" GH_TOKEN="$secret"
refuses "expiry garbage" "GH_TOKEN_EXPIRES_AT is not YYYY" GH_TOKEN="$secret" GH_TOKEN_EXPIRES_AT=tomorrow
refuses "expiry wrong shape" "GH_TOKEN_EXPIRES_AT is not YYYY" GH_TOKEN="$secret" \
    GH_TOKEN_EXPIRES_AT="2026-11-03 14:00:00"
refuses "expiry impossible" "GH_TOKEN_EXPIRES_AT is not YYYY" GH_TOKEN="$secret" \
    GH_TOKEN_EXPIRES_AT=2026-13-45T99:99:99Z
refuses "expired" "expired at" GH_TOKEN="$secret" GH_TOKEN_EXPIRES_AT="$(offset_time -60)"
refuses "inside the margin" "safety margin" GH_TOKEN="$secret" GH_TOKEN_EXPIRES_AT="$(offset_time 120)"

# The NIFE_FUZZ_PUBLISH guard still comes first.
rm -f "$work/gh-calls"
set +e
env -u NIFE_FUZZ_PUBLISH PATH="$work/bin:$PATH" GH_TOKEN="$secret" GH_TOKEN_EXPIRES_AT="$(offset_time 3600)" \
    "$here/fuzz-daily-publish.sh" --publish >/dev/null 2>"$work/stderr"
status=$?
set -e
[ "$status" -ne 0 ] || fail "publish without NIFE_FUZZ_PUBLISH exited 0"
grep -q "NIFE_FUZZ_PUBLISH=1 is not set" "$work/stderr" || fail "the NIFE_FUZZ_PUBLISH guard did not speak"
[ ! -e "$work/gh-calls" ] || fail "gh was called without NIFE_FUZZ_PUBLISH"

# A fresh token reaches gh: one view that finds no release, then one create.
rm -f "$work/gh-calls" "$work/gh-args"
PATH="$work/bin:$PATH" NIFE_FUZZ_PUBLISH=1 GH_TOKEN="$secret" GH_TOKEN_EXPIRES_AT="$(offset_time 3600)" \
    "$here/fuzz-daily-publish.sh" --publish >/dev/null 2>"$work/stderr" \
    || fail "a fresh token was refused: $(cat "$work/stderr")"
[ "$(wc -l < "$work/gh-calls" | tr -d ' ')" = 2 ] || fail "a fresh token did not reach gh exactly twice"
case "$(head -1 "$work/gh-args")" in
    "release view fuzz-$today --repo nifeos/nife "*) ;;
    *) fail "the first gh call is not 'release view fuzz-$today --repo nifeos/nife': $(head -1 "$work/gh-args")" ;;
esac

# The create is the ruled release (nifeos/record:design/roadmap/1026): `gh release create fuzz-<utc date>` on
# nifeos/nife, with report.md and clean-ranges.tsv as its only assets, and the script never pushes.
args="$(tail -1 "$work/gh-args")"
case "$args" in
    "release create fuzz-$today --repo nifeos/nife "*) ;;
    *) fail "gh was not called as 'release create fuzz-$today --repo nifeos/nife': $args" ;;
esac
assets="$(printf '%s\n' "$args" | tr ' ' '\n' | grep '^/' | sed 's|.*/||' | sort -u | tr '\n' ' ')"
[ "$assets" = "clean-ranges.tsv report.md " ] || fail "release assets are '$assets', want report.md and clean-ranges.tsv"
! grep -v '^ *#' "$here/fuzz-daily-publish.sh" | grep -q 'git push' || fail "the publish script calls git push"

# A second run on the same day. The day's release with both assets is success with no create; any
# other set of assets, or a view that fails for another reason, is a loud refusal with no create.
second_run() { # name, want status (0 or 1), want (text in stdout or stderr), GH_STUB_RELEASE value
    name="$1"; want_status="$2"; want="$3"
    rm -f "$work/gh-calls" "$work/gh-args"
    set +e
    env PATH="$work/bin:$PATH" NIFE_FUZZ_PUBLISH=1 GH_TOKEN="$secret" GH_TOKEN_EXPIRES_AT="$(offset_time 3600)" \
        GH_STUB_RELEASE="$4" "$here/fuzz-daily-publish.sh" --publish >"$work/stdout" 2>"$work/stderr"
    status=$?
    set -e
    [ "$status" = "$want_status" ] || fail "$name: exited $status, want $want_status: $(cat "$work/stderr")"
    grep -q -- "$want" "$work/stdout" "$work/stderr" || fail "$name: output lacks '$want'"
    ! grep -q 'release create' "$work/gh-args" || fail "$name: gh release create was called"
    ! grep -q -E 'release (delete|upload|edit)' "$work/gh-args" || fail "$name: the existing release was changed"
    ! grep -q "$secret" "$work/stdout" "$work/stderr" || fail "$name: the token was printed"
}
second_run "release complete" 0 "already exists on nifeos/nife with report.md and clean-ranges.tsv" same
[ ! -s "$work/stderr" ] || fail "release complete: wrote to stderr: $(cat "$work/stderr")"
second_run "release missing an asset" 1 "assets 'report.md', want 'clean-ranges.tsv report.md'" partial
second_run "release with an extra asset" 1 "assets 'clean-ranges.tsv notes.txt report.md'" extra
second_run "view fails" 1 "cannot tell whether release fuzz-$today exists" error

# No held finding appears in either asset: the held seed is absent from the report and the table.
! grep -q "$held_seed" "$NIFE_FUZZ_HOME/out/$today/report.md" "$ranges" \
    || fail "the held seed appears in a published asset"
grep -q 'Held directory: 0 files, oldest 0 days' "$NIFE_FUZZ_HOME/out/$today/report.md" \
    || fail "the report does not state the held directory's count and age"
grep -q '^Malformed rows skipped: 0$' "$NIFE_FUZZ_HOME/out/$today/report.md" \
    || fail "the report does not state that no row was skipped"

# Rows run together. The host's windows.tsv holds lines where a row cut short has the next row on its
# end; both shapes are planted here, with clean windows after them. A malformed line is skipped and
# counted, no status is made of its pieces, and each slot it names publishes no range from it on.
NIFE_FUZZ_HOME="$work/joined"
export NIFE_FUZZ_HOME
mkdir -p "$NIFE_FUZZ_HOME/state"
{
    row() { printf '2000-01-01T00:00:%02dZ\t%s\t%s\t%s\t%s\t60000\t%s\taaaaaaa\n' "$@"; }
    row 1 kernel-thread 0 100 10 ok
    row 2 confined 1 200 10 ok
    row 3 kernel-thread 2 300 10 ok
    printf '2000-01-01T00:00:04Z\tconfined\t1\t210\t0\t60000\tinfrastructur'
    row 5 kernel-thread 0 110 0 held-crash
    printf '2000-01-'
    row 6 confined 3 400 10 ok
    row 7 kernel-thread 0 111 10 ok
    row 8 confined 1 211 10 ok
    row 9 kernel-thread 2 310 10 ok
    row 10 confined 3 410 10 ok
    printf '2000-01-01T00:00:11Z\tconfined\t1\t221\t10\t60000\tok\taaaaaaa\textra\n'
} > "$NIFE_FUZZ_HOME/state/windows.tsv"
"$here/fuzz-daily-publish.sh" >/dev/null 2>"$work/stderr" || fail "joined rows: exited non-zero: $(cat "$work/stderr")"
report="$NIFE_FUZZ_HOME/out/$today/report.md"
firsts="$(cut -f2 "$NIFE_FUZZ_HOME/out/$today/clean-ranges.tsv" | sort -n | tr '\n' ' ')"
[ "$firsts" = "100 200 300 310 " ] \
    || fail "joined rows: published first seeds are '$firsts', want slots 0, 1 and 3 withheld from their joined lines on"
grep -q '^Malformed rows skipped: 3$' "$report" || fail "joined rows: wanted 3 malformed rows skipped: $(cat "$report")"
statuses="$(sed -n '/^Windows by status:/,/^Malformed/p' "$report" | grep -E '^[a-z-]+ [0-9]+$' | tr '\n' ' ')"
[ "$statuses" = "ok 7 " ] || fail "joined rows: statuses are '$statuses', want only the 7 whole ok rows"
grep -q '^| confined | 3 | 30 |$' "$report" || fail "joined rows: the confined total counts a malformed row: $(cat "$report")"
grep -q '^Newest window: 2000-01-01T00:00:10Z$' "$report" || fail "joined rows: the newest window is not the newest whole row"

# The verdict rows. The module's fixture holds the eight window rows and three quiet replays, each
# verdict naming a held-budget-expired row by its first seed. A verdict row is well formed, it is
# never a clean range, and it counts in no window total; a verdict slot with a window status is
# malformed, and it still leaves the table alone.
fixture="$here/fuzz-windows-fixtures/example-rows.tsv"
NIFE_FUZZ_HOME="$work/verdicts"
export NIFE_FUZZ_HOME
mkdir -p "$NIFE_FUZZ_HOME/state"
cp "$fixture" "$NIFE_FUZZ_HOME/state/windows.tsv"
"$here/fuzz-daily-publish.sh" >/dev/null 2>"$work/stderr" || fail "verdict rows: exited non-zero: $(cat "$work/stderr")"
report="$NIFE_FUZZ_HOME/out/$today/report.md"
ranges="$NIFE_FUZZ_HOME/out/$today/clean-ranges.tsv"
clean="$(printf 'kernel-thread\t10000000000\t1000\t0123456789ab')"
grep -q '^Malformed rows skipped: 0$' "$report" || fail "verdict rows: the verdict rows are not well formed: $(cat "$report")"
[ "$(cat "$ranges")" = "$clean" ] || fail "verdict rows: the clean range table is '$(cat "$ranges")', want only the one clean window"
statuses="$(sed -n '/^Windows by status:/,/^Malformed/p' "$report" | grep -E '^[a-z-]+ [0-9]+$' | tr '\n' ' ')"
[ "$statuses" = "held-budget-expired 3 held-crash 1 held-finding 1 held-hang 1 infrastructure 1 ok 1 " ] \
    || fail "verdict rows: statuses are '$statuses', want the eight window rows and no replay"
! printf '%s' "$statuses" | grep -q 'replay-' || fail "verdict rows: a replay status is counted as a window"
grep -q '^Newest window: 2026-12-14T00:07:00Z$' "$report" \
    || fail "verdict rows: the newest window is not the newest window row: $(cat "$report")"
printf '2026-12-14T05:00:00Z\tconfined\tquiet-replay\t11000000001\t0\t1\tok\t0123456789ab\n' >> "$NIFE_FUZZ_HOME/state/windows.tsv"
"$here/fuzz-daily-publish.sh" >/dev/null 2>"$work/stderr" || fail "verdict rows, a window status on the replay slot: exited non-zero: $(cat "$work/stderr")"
grep -q '^Malformed rows skipped: 1$' "$report" \
    || fail "verdict rows: a verdict slot with a window status is not malformed: $(cat "$report")"
[ "$(cat "$ranges")" = "$clean" ] || fail "verdict rows: the malformed line changed the clean range table: $(cat "$ranges")"

# Parity: the report's row check and the module's accept exactly the same lines. The file holds the
# fixture, the five rows the continuous-fuzz selftest refuses, the two lines its check case calls
# malformed, a slot word the module does not allow, and an empty line.
parity="$work/parity"
mkdir -p "$parity/state"
{
    cat "$fixture"
    printf '2026-12-01T00:00:00Z\tconfined\t0\t5\t5\t60000\tbogus\tabcdef1\n'
    printf '2026-12-01T00:00:00Z\tconfined\tquiet-replay\t5\t5\t60000\tok\tabcdef1\n'
    printf '2026-12-01T00:00:00Z\tconfined\t0\t5\t5\t60000\treplay-clean\tabcdef1\n'
    printf '2026-12-01T00:00:00Z\tconfined\t0\t12x\t5\t60000\tok\tabcdef1\n'
    printf '2026-12-01T00:00:00Z\tconfined\t0\t5\t5\t60000\tok\tXYZ\n'
    printf '2026-12-01T00:00:00Z\tconf\n'
    printf '2026-12-14T00:00:00Z\tkernel-thread\t0\t10000000000\t1000\t61000\tok\tabcd\rX\n'
    printf '2026-12-01T00:00:00Z\tconfined\treplay\t5\t5\t60000\tok\tabcdef1\n'
    printf '\n'
} > "$parity/state/windows.tsv"
said="$(python3 -I "$here/fuzz_windows.py" check "$parity/state/windows.tsv")" || true
[ "${said##*, }" = "9 malformed" ] || fail "parity: the module counts '${said##*, }', want '9 malformed'"
NIFE_FUZZ_HOME="$parity"
export NIFE_FUZZ_HOME
"$here/fuzz-daily-publish.sh" >/dev/null 2>"$work/stderr" || fail "parity: exited non-zero: $(cat "$work/stderr")"
[ "$(sed -n 's/^Malformed rows skipped: //p' "$parity/out/$today/report.md")" = 9 ] \
    || fail "parity: the report counts $(sed -n 's/^Malformed rows skipped: //p' "$parity/out/$today/report.md"), the module 9"

echo "fuzz-daily-publish-selftest: ok"
