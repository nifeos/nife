#!/bin/sh
# helpers/verify-stub-selftest.sh: a stubbed `script/verify` run never touches the machine's Kani pool.
#
# script/verify waits for Kani units before it runs a harness (helpers/heavy_slot.py, "The Kani
# pool"). A stub `cargo` proves nothing and needs no memory, so a lint section that drives
# script/verify over one must turn the pool off (NIFE_KANI_POOL=off), or it idles at 0 percent CPU
# for as long as another lane's real proof holds the pool. This file is that section and its
# regression test at once:
#
#   1. extra arguments: `script/verify --only queue_lock --harness X` hands `--harness X` to
#      `cargo kani` (once dropped by an option-parsing `set --`, found 2026-10-05).
#   2. the pool is held in full by a fake holder, taken with the tool's own mechanism in a scratch
#      NIFE_HEAVY_SLOT_DIR, and the stubbed run still finishes under a deadline. Fails if the
#      stubbed run waits for Kani units. A stubbed run with the pool left on is also run under the
#      same deadline and must NOT finish, so the holder is proved to hold (a pass of stage 2 means
#      something).
#   3. a row in KANI_APART proves in two passes: `--exact` over every listed harness but the one held
#      apart, then that one alone; and a held-apart name the row no longer has fails the run. The
#      passes run from the package directory, where Kani reads `[package.metadata.kani]`, so they
#      carry no flag; the listing, which does not read it, is given the manifest's `unstable` keys
#      as `-Z` flags (boot_ladder's `-Z stubbing`), and a manifest with no such
#      table gives it none.
#   4. `--help` and `-h`, first or after other arguments, print the usage, exit 0 and call no `cargo`
#      at all: a run that got past the help would install the pinned Kani over the one every worktree
#      shares.
#
# Every stage uses the scratch slot directory, so none waits on, nor takes a unit of, a real job.
# Run by script/lint.
set -eu
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/nife-verify-stub-selftest.XXXXXX")"
holder=""
pid=""
cleanup() {
	# Every process that can write under $tmp must be gone before rm -rf, or it recreates entries
	# mid-removal ("Directory not empty") or after it (a leaked scratch tree). The holder is waited
	# here, and so is a run a signal left bounded waiting on; bounded reaps the others.
	for left in $pid $holder; do
		kill "$left" 2>/dev/null || true
		wait "$left" 2>/dev/null || true
	done
	rm -rf "$tmp"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
fail() { echo "verify-stub-selftest: $*" >&2; exit 1; }

mkdir -p "$tmp/bin" "$tmp/slots"
cat >"$tmp/bin/cargo" <<'STUB'
#!/bin/sh
# Stub: `cargo kani --version` succeeds; any other call is recorded. For stage 3, `cargo metadata`
# places queue_lock in a scratch directory and `cargo kani list` writes three harnesses, as Kani
# 0.69.0 does: under target/kani unless --output names a directory.
[ "$1" = kani ] && [ "$2" = "--version" ] && { echo "cargo-kani $(cat .kani-version)"; exit 0; }
if [ "$1" = metadata ]; then
	printf '{"packages": [{"name": "queue_lock", "manifest_path": "%s/row/Cargo.toml"}, {"name": "boot_ladder", "manifest_path": "%s/row/Cargo.toml"}]}\n' "$VERIFY_STUB_DIR" "$VERIFY_STUB_DIR"
	exit 0
fi
if [ "$1 $2" = "kani list" ]; then
	printf '%s\n' "$*" >>"$VERIFY_STUB_LOG"
	out=target/kani
	while [ $# -gt 0 ]; do
		[ "$1" = --output ] && out=$2
		shift
	done
	mkdir -p "$out"
	echo '{"standard-harnesses": {"src/lib.rs": ["verification::c", "verification::a", "verification::b"]}}' >"$out/kani-list.json"
	exit 0
fi
printf '%s\n' "$*" >>"$VERIFY_STUB_LOG"
STUB
chmod +x "$tmp/bin/cargo"

unset LINT_NO_CARGO GITHUB_ACTIONS NIFE_KANI_POOL NIFE_KANI_UNITS
NIFE_HEAVY_SLOT_DIR="$tmp/slots"
NIFE_HEAVY_SLOTS=16
export NIFE_HEAVY_SLOT_DIR NIFE_HEAVY_SLOTS PATH="$tmp/bin:$PATH"

# A two-unit pool, held in full by a holder that takes both units and sleeps. heavy_slot.py runs
# the holder's command only once it holds the units and a heavy-job slot together, so the marker
# file means the pool is held. --status cannot say that: it lists the units while heavy_slot.py
# holds them alone, and heavy_slot.py lets them go again while it waits for the slot.
NIFE_KANI_UNITS=2
export NIFE_KANI_UNITS
python3 helpers/heavy_slot.py --pool kani --units 2 verify-stub-selftest-holder -- \
	sh -c ': >"$1" && exec sleep 600' sh "$tmp/held" &
holder=$!
i=0
until [ -e "$tmp/held" ]; do
	i=$((i + 1))
	[ "$i" -le 100 ] || fail "the fake holder never took the pool"
	sleep 0.1
done

# bounded <seconds> <command...>: run an external command with its output discarded; exit 124 when
# it is still running at the deadline. The command must be external, not a shell function: a
# function runs in a forked subshell, and killing that subshell orphans the script/verify under it,
# which keeps waiting for the pool and, once cleanup kills the holder, writes its ledger entry into
# $tmp/slots. An external command keeps one pid through script/verify's exec into
# helpers/heavy_slot.py, so the kill below reaches the waiter and the wait reaps it.
bounded() {
	secs="$1"
	shift
	"$@" >/dev/null 2>&1 &
	pid=$!
	n=0
	while kill -0 "$pid" 2>/dev/null; do
		n=$((n + 1))
		if [ "$n" -gt $((secs * 10)) ]; then
			kill "$pid" 2>/dev/null || true
			wait "$pid" 2>/dev/null || true
			pid=""
			return 124
		fi
		sleep 0.1
	done
	ended=0
	wait "$pid" || ended=$?
	# Reaped: cleanup must not signal a pid the system may hand to another process.
	pid=""
	return "$ended"
}

# The control: with the pool left on, the same run waits behind the holder. If this finished, the
# holder holds nothing and the stage below proves nothing.
: >"$tmp/log"
rc=0
bounded 3 env VERIFY_STUB_LOG="$tmp/log" script/verify --only queue_lock --harness lint_probe_harness || rc=$?
[ "$rc" -eq 124 ] || fail "control: a stubbed run with the pool on finished (exit $rc) though the pool is held in full"

# 1 and 2. The pool off, as the lint section runs it: finishes in seconds and hands --harness on.
: >"$tmp/log"
rc=0
bounded 60 env NIFE_KANI_POOL=off VERIFY_STUB_LOG="$tmp/log" script/verify --only queue_lock \
	--harness lint_probe_harness || rc=$?
[ "$rc" -ne 124 ] || fail "a stubbed run with the pool off waited for the held Kani pool"
if ! grep -q '^kani -p queue_lock .*--harness lint_probe_harness' "$tmp/log" 2>/dev/null; then
	echo "verify-stub-selftest: script/verify --only queue_lock --harness X did not hand --harness X to cargo kani:" >&2
	sed 's/^/  /' "$tmp/log" >&2 2>/dev/null || echo "  (stub cargo was never called)" >&2
	exit 1
fi
echo "script/verify: extra arguments reach cargo kani, and a stubbed run takes no Kani unit"

# 3. A row held apart. The pool is off; the table names a fixture row, so no real crate is read.
mkdir -p "$tmp/row"
apart() {
	VERIFY_STUB_LOG="$tmp/log" VERIFY_STUB_DIR="$tmp" NIFE_KANI_POOL=off NIFE_KANI_APART="$1" \
		script/verify --only queue_lock >"$tmp/apart.out" 2>&1
}
: >"$tmp/log"
apart "$(printf 'queue_lock\tverification::b')" || { sed 's/^/  /' "$tmp/apart.out" >&2; fail "a row held apart failed"; }
grep -q '^kani -p queue_lock --harness verification::a --harness verification::c --exact ' "$tmp/log" ||
	{ sed 's/^/  /' "$tmp/log" >&2; fail "the first pass was not every other harness, --exact"; }
grep -q '^kani -p queue_lock --harness verification::b --exact ' "$tmp/log" ||
	{ sed 's/^/  /' "$tmp/log" >&2; fail "the held-apart harness did not prove alone"; }
[ ! -e "$tmp/row/kani-list.json" ] || fail "the listing was left in the crate directory"
: >"$tmp/log"
if apart "$(printf 'queue_lock\tverification::gone')"; then fail "a stale held-apart name passed"; fi
grep -q 'no longer has: verification::gone' "$tmp/apart.out" || fail "a stale held-apart name failed without naming it"
grep -q '^kani -p queue_lock --harness' "$tmp/log" && fail "a stale held-apart name still ran a proof"
[ ! -e "$tmp/row/kani-list.json" ] || fail "a failed listing was left in the crate directory"
# The row's own flag (`-Z stubbing`) lives in the crate's manifest, which the real runs read from the
# package directory and `kani list` does not. So the listing is given the manifest's unstable
# features, from a fixture manifest here, and the passes carry no flag of their own.
: >"$tmp/log"
printf '[package]\nname = "boot_ladder"\n\n[package.metadata.kani]\nunstable = { stubbing = true, unstable-options = false }\n' >"$tmp/row/Cargo.toml"
VERIFY_STUB_LOG="$tmp/log" VERIFY_STUB_DIR="$tmp" NIFE_KANI_POOL=off \
	NIFE_KANI_APART="$(printf 'boot_ladder\tverification::b')" \
	script/verify --only boot_ladder >"$tmp/apart.out" 2>&1 ||
	{ sed 's/^/  /' "$tmp/apart.out" >&2; fail "a held-apart row with a manifest flag failed"; }
grep -q '^kani list -Z stubbing --format json' "$tmp/log" ||
	{ sed 's/^/  /' "$tmp/log" >&2; fail "the listing did not carry the manifest's -Z stubbing"; }
grep -q 'unstable-options' "$tmp/log" && fail "the listing carried a key whose value is false"
grep -q '^kani -p boot_ladder --harness verification::a --harness verification::c --exact ' "$tmp/log" ||
	{ sed 's/^/  /' "$tmp/log" >&2; fail "the first pass was not every other harness, --exact, with no flag of its own"; }
grep -q '^kani -p boot_ladder --harness verification::b --exact ' "$tmp/log" ||
	{ sed 's/^/  /' "$tmp/log" >&2; fail "the held-apart pass was not the one harness, --exact, with no flag of its own"; }
# A manifest with no `unstable` table: the listing carries no -Z.
: >"$tmp/log"
printf '[package]\nname = "boot_ladder"\n' >"$tmp/row/Cargo.toml"
VERIFY_STUB_LOG="$tmp/log" VERIFY_STUB_DIR="$tmp" NIFE_KANI_POOL=off \
	NIFE_KANI_APART="$(printf 'boot_ladder\tverification::b')" \
	script/verify --only boot_ladder >"$tmp/apart.out" 2>&1 ||
	{ sed 's/^/  /' "$tmp/apart.out" >&2; fail "a held-apart row with no unstable table failed"; }
grep -q '^kani list --format json' "$tmp/log" ||
	{ sed 's/^/  /' "$tmp/log" >&2; fail "the listing of a manifest with no unstable table was not plain"; }
grep -q -- '-Z' "$tmp/log" && fail "a manifest with no unstable table still gave the listing a -Z"
rm -f "$tmp/row/Cargo.toml"
echo "script/verify: a row held apart proves the rest, then each held harness alone, reads the row's flags from its manifest, and refuses a stale name"

# 4. Help is answered before anything runs. Both `cargo` and `cargo-kani` here record every call and
# fail it, `--version` included, so a run that gets past the help stops at the install and never
# reaches the real cargo. VERIFY_CARGO_KANI would name a prover outside these stubs, so it is unset.
unset VERIFY_CARGO_KANI
mkdir -p "$tmp/help-bin"
cat >"$tmp/help-bin/cargo" <<'STUB'
#!/bin/sh
# Stub: every call is recorded and fails.
printf '%s\n' "$*" >>"$VERIFY_STUB_LOG"
exit 1
STUB
cp "$tmp/help-bin/cargo" "$tmp/help-bin/cargo-kani"
chmod +x "$tmp/help-bin/cargo" "$tmp/help-bin/cargo-kani"
for args in --help -h '--only queue_lock --help'; do
	: >"$tmp/log"
	rc=0
	# Unquoted on purpose: each word of $args is one argument.
	# shellcheck disable=SC2086
	bounded 60 env PATH="$tmp/help-bin:$PATH" NIFE_KANI_POOL=off VERIFY_STUB_LOG="$tmp/log" \
		sh -c 'out=$1; shift; exec script/verify "$@" >"$out" 2>&1' sh "$tmp/help.out" $args || rc=$?
	[ "$rc" -eq 0 ] || { sed 's/^/  /' "$tmp/help.out" >&2; fail "script/verify $args exited $rc, not 0"; }
	grep -q 'usage: script/verify' "$tmp/help.out" ||
		{ sed 's/^/  /' "$tmp/help.out" >&2; fail "script/verify $args did not print its usage"; }
	[ ! -s "$tmp/log" ] || { sed 's/^/  /' "$tmp/log" >&2; fail "script/verify $args called cargo"; }
done
echo "script/verify: --help and -h, in any position, print the usage and call no cargo"
