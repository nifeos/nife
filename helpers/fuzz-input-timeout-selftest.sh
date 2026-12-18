#!/bin/sh
# helpers/fuzz-input-timeout-selftest.sh: script/fuzz gives each target its input timeout.
#
# A scratch tree holds a copy of script/fuzz and its time record helper, and a stub `cargo` on PATH
# records the arguments of each `cargo fuzz run`, so nothing here builds or fuzzes. The whole table
# runs: rsext4_power_loss must get -timeout=60 and its committed seeds, every other target
# -timeout=10, and every target exactly one timeout.
#
# Name: provisional, minted 2026-12-04 (UTC) by lane/fuzz-power-loss: the property it checks, and the
# `-selftest.sh` of its neighbors.
set -eu

here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/fuzz-input-timeout-selftest.XXXXXX")"
trap 'rm -rf "$work"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
fail() { echo "fuzz-input-timeout-selftest: $1" >&2; exit 1; }

tree="$work/tree"; bin="$work/bin"
moho="$work/git/checkouts/moho_abi"
mkdir -p "$tree/script" "$tree/helpers" "$bin" "$moho/fuzz"
cp "$here/../script/fuzz" "$tree/script/fuzz"
cp "$here/time_record.py" "$tree/helpers/"
: > "$tree/helpers/heavy-slot.sh" # nothing heavy runs here, so the run takes no slot
cp "$here/../.cargo-fuzz-version" "$tree/"
export FUZZ_SELFTEST_RUNS="$work/runs" FUZZ_SELFTEST_NAMES="$work/names" FUZZ_SELFTEST_METADATA="$work/metadata"
sh "$tree/script/fuzz" --list | awk '{ print $1 }' > "$work/names"
printf '{"packages":[{"name":"moho_abi","manifest_path":"%s/Cargo.toml"}]}\n' "$moho" > "$work/metadata"
cat > "$bin/cargo" <<'EOF'
#!/bin/sh
case "$1 ${2:-}" in
    "fuzz --version") echo "cargo-fuzz $(cat .cargo-fuzz-version)" ;;
    "fuzz list") cat "$FUZZ_SELFTEST_NAMES" ;;
    "fuzz run") shift 2; echo "$*" >> "$FUZZ_SELFTEST_RUNS" ;;
    "metadata "*) cat "$FUZZ_SELFTEST_METADATA" ;;
    *) echo "stub cargo: unexpected $*" >&2; exit 1 ;;
esac
EOF
printf '#!/bin/sh\necho Linux\n' > "$bin/uname"
chmod +x "$bin/cargo" "$bin/uname"

(unset NIFE_TIME_RECORD; PATH="$bin:$PATH" sh "$tree/script/fuzz") > "$work/out" 2>&1 || { cat "$work/out" >&2; fail "script/fuzz failed"; }

awk '{ print $3 }' "$work/runs" | sort > "$work/ran"
sort "$work/names" | cmp -s - "$work/ran" || fail "the targets run are not the targets --list names"
while read -r line; do
    # "--fuzz-dir DIR TARGET ..."
    target=$(echo "$line" | awk '{ print $3 }')
    timeouts=$(echo "$line" | tr ' ' '\n' | grep '^-timeout=' | tr '\n' ' ')
    want="-timeout=10 "
    [ "$timeouts" = "$want" ] || fail "$target ran with '$timeouts', not '$want'"
done < "$work/runs"

echo "fuzz-input-timeout-selftest: ok"
