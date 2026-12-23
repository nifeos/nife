#!/bin/sh
# helpers/kani-install-selftest.sh: the guards in script/kani-install and the Kani pin in
# helpers/prune_toolchains.py, proved in a temporary HOME over a stub `cargo` and a stub `rustup`.
# Nothing here touches the real ~/.kani or ~/.rustup, and `cargo kani setup` is only ever the stub.
#
#   1. a matching version with no toolchain link runs setup again and says so.
#   2. a matching version whose link into a deleted rustup dangles is removed before setup, setup
#      runs again and says so, and the stub setup refuses a dangling link with `File exists (os
#      error 17)` as the real setup does. The link the stub's setup repairs is then accepted
#      without another setup. The install path removes the link too, as the case after case 3
#      proves.
#   3. a matching version with a link to a directory that has a rustc runs nothing but the version
#      query.
#   4. RUSTUP_HOME set to a private directory is refused with exit 1 before any setup, for both the
#      repair path and the install path; the default $HOME/.rustup is allowed, and
#      NIFE_KANI_SETUP_WITH_PRIVATE_RUSTUP=1 overrides.
#   5. a transient release bundle download failure (curl HTTP 502 or timeout) is retried, on both
#      the install and the repair path, until it clears or the attempts run out; HTTP 404 and any
#      other setup failure are not retried. The stub `cargo kani setup` fails on demand. A retry
#      count or wait that is not a whole number is refused before any setup.
#   6. helpers/prune_toolchains.py --remove keeps the toolchain named in
#      ~/.kani/kani-*/rust-toolchain-version and removes an unpinned dated nightly, and refuses
#      --remove when ~/.kani holds a version directory with no readable pin.
#
# Run by script/lint.
set -eu
root="$(cd "$(dirname "$0")/.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/nife-kani-install-selftest.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
fail() { echo "kani-install-selftest: $*" >&2; exit 1; }

pin="$(tr -d '[:space:]' <"$root/.kani-version")"
mkdir -p "$tmp/tree/script" "$tmp/bin"
cp "$root/script/kani-install" "$tmp/tree/script/kani-install"
cp "$root/.kani-version" "$tmp/tree/.kani-version"
cat >"$tmp/bin/cargo" <<'STUB'
#!/bin/sh
printf '%s\n' "$*" >>"$KANI_STUB_LOG"
if [ "$1" = kani ] && [ "$2" = --version ]; then
    printf 'Kani Rust Verifier %s (cargo plugin)\nCBMC 6.11.0\n' "$KANI_STUB_VERSION"
fi
if [ "$1" = kani ] && [ "$2" = setup ]; then
    if [ "$(grep -c '^kani setup$' "$KANI_STUB_LOG")" -le "${KANI_STUB_SETUP_FAIL_TIMES:-0}" ]; then
        case "$KANI_STUB_SETUP_FAIL" in
        502) printf '%s\n' 'curl: (22) The requested URL returned error: 502' 'Error: Failed to download Kani release bundle' >&2 ;;
        404) printf '%s\n' 'curl: (22) The requested URL returned error: 404' 'Error: Failed to download Kani release bundle' >&2 ;;
        timeout) printf '%s\n' 'curl: (28) Connection timed out' 'Error: Failed to download Kani release bundle' >&2 ;;
        other) echo 'Error: rustup failed for an unrelated reason' >&2 ;;
        esac
        exit 1
    fi
    mkdir -p "$HOME/.rustup/toolchains/nightly-fixed/bin"
    : >"$HOME/.rustup/toolchains/nightly-fixed/bin/rustc"
    chmod +x "$HOME/.rustup/toolchains/nightly-fixed/bin/rustc"
    link="$HOME/.kani/kani-$KANI_STUB_VERSION/toolchain"
    mkdir -p "$HOME/.kani/kani-$KANI_STUB_VERSION"
    if [ -L "$link" ] && [ ! -e "$link" ]; then
        echo 'Error: File exists (os error 17)' >&2
        exit 1
    fi
    ln -sfn "$HOME/.rustup/toolchains/nightly-fixed" "$link"
fi
exit 0
STUB
chmod +x "$tmp/bin/cargo"

# run <name> [VAR=value ...]: kani-install at the pin in HOME=$tmp/home, RUSTUP_HOME unset unless given.
run() {
	name="$1"
	shift
	: >"$tmp/$name.log"
	set +e
	env -u RUSTUP_HOME -u NIFE_KANI_SETUP_WITH_PRIVATE_RUSTUP \
		-u KANI_INSTALL_RETRY_ATTEMPTS -u KANI_INSTALL_RETRY_BACKOFF_SECONDS HOME="$tmp/home" PATH="$tmp/bin:$PATH" \
		KANI_STUB_LOG="$tmp/$name.log" KANI_STUB_VERSION="$pin" "$@" \
		sh "$tmp/tree/script/kani-install" >"$tmp/$name.out" 2>&1
	rc=$?
	set -e
}
setups() { grep -c '^kani setup$' "$tmp/$1.log" || true; }

# 1. no link at all
rm -rf "${tmp:?}/home"
mkdir -p "$tmp/home"
run none
[ "$rc" = 0 ] || fail "no link: exit $rc"
[ "$(setups none)" = 1 ] || fail "no link: setup did not run once"
grep -q "does not resolve" "$tmp/none.out" || fail "no link: the rerun was not announced"

# 2. a dangling link into a deleted rustup is removed before setup, and the repaired link is
# then accepted without another setup
rm -rf "${tmp:?}/home"
mkdir -p "$tmp/home/.kani/kani-$pin" "$tmp/home/.rustup/toolchains/deleted/bin"
: >"$tmp/home/.rustup/toolchains/deleted/bin/rustc"
ln -s "$tmp/home/.rustup/toolchains/deleted" "$tmp/home/.kani/kani-$pin/toolchain"
rm -rf "$tmp/home/.rustup/toolchains/deleted"
run dangling
[ "$rc" = 0 ] || fail "dangling: exit $rc"
[ "$(setups dangling)" = 1 ] || fail "dangling: setup did not run once"
grep -q "removing dangling toolchain link" "$tmp/dangling.out" || fail "dangling: the removal was not announced"
grep -q "does not resolve" "$tmp/dangling.out" || fail "dangling: the rerun was not announced"
run repaired
[ "$rc" = 0 ] || fail "repaired: exit $rc"
[ "$(setups repaired)" = 0 ] || fail "repaired: setup ran with a good link"

# 3. a good link is left alone: only the version query reaches cargo
grep -v '^kani --version$' "$tmp/repaired.log" | grep -q . && fail "good link: cargo ran more than the version query"

# 2, on the install path: the stub reports 0.0.1, so its setup never touches the pin's link, and
# only the script can have removed it
rm -rf "${tmp:?}/home"
mkdir -p "$tmp/home/.kani/kani-$pin"
ln -s "$tmp/home/gone/toolchain" "$tmp/home/.kani/kani-$pin/toolchain"
run danglinginstall KANI_STUB_VERSION=0.0.1
[ "$rc" = 0 ] || fail "dangling (install): exit $rc"
grep -q '^install ' "$tmp/danglinginstall.log" || fail "dangling (install): did not take the install path"
[ ! -L "$tmp/home/.kani/kani-$pin/toolchain" ] || fail "dangling (install): the dangling link was not removed"

# 4. a private RUSTUP_HOME
rm -rf "${tmp:?}/home"
mkdir -p "$tmp/home/.kani/kani-$pin"
ln -s "$tmp/home/gone/toolchain" "$tmp/home/.kani/kani-$pin/toolchain"
run private RUSTUP_HOME="$tmp/private-rustup"
[ "$rc" = 1 ] || fail "private rustup (repair): exit $rc, wanted 1"
[ "$(setups private)" = 0 ] || fail "private rustup (repair): setup ran"
grep -q "NIFE_KANI_SETUP_WITH_PRIVATE_RUSTUP" "$tmp/private.out" || fail "private rustup: the message does not name the override"
[ -L "$tmp/home/.kani/kani-$pin/toolchain" ] || fail "private rustup (repair): the dangling link was removed before the refusal"
run privinstall RUSTUP_HOME="$tmp/private-rustup" KANI_STUB_VERSION=0.0.1
[ "$rc" = 1 ] || fail "private rustup (install): exit $rc, wanted 1"
grep -q '^install ' "$tmp/privinstall.log" && fail "private rustup (install): cargo install ran"
run default RUSTUP_HOME="$tmp/home/.rustup"
[ "$rc" = 0 ] || fail "default RUSTUP_HOME refused: exit $rc"
rm "$tmp/home/.kani/kani-$pin/toolchain"
ln -s "$tmp/home/gone/toolchain" "$tmp/home/.kani/kani-$pin/toolchain"
run override RUSTUP_HOME="$tmp/private-rustup" NIFE_KANI_SETUP_WITH_PRIVATE_RUSTUP=1
[ "$rc" = 0 ] || fail "override: exit $rc"
[ "$(setups override)" = 1 ] || fail "override: setup did not run"

# 5. a transient bundle download is retried, nothing else is
# fresh_home: an empty HOME for the next case.
fresh_home() {
	rm -rf "${tmp:?}/home"
	mkdir -p "$tmp/home"
}
# retry <name> [VAR=value ...]: the install path (the stub reports 0.0.1) with no backoff sleep.
retry() {
	name="$1"
	shift
	fresh_home
	run "$name" KANI_STUB_VERSION=0.0.1 KANI_INSTALL_RETRY_BACKOFF_SECONDS=0 "$@"
}
installed() { grep -q '^install ' "$tmp/$1.log" || fail "$1: did not take the install path"; }

retry retry502 KANI_STUB_SETUP_FAIL=502 KANI_STUB_SETUP_FAIL_TIMES=1
[ "$rc" = 0 ] || fail "retry502: exit $rc"
installed retry502
[ "$(setups retry502)" = 2 ] || fail "retry502: setup ran $(setups retry502) times, wanted 2"
grep -q '^curl: (22) The requested URL returned error: 502$' "$tmp/retry502.out" || fail "retry502: setup's output was not streamed"
grep -q 'attempt 1 of 4' "$tmp/retry502.out" || fail "retry502: the retry was not announced"

fresh_home
mkdir -p "$tmp/home/.kani/kani-$pin"
ln -s "$tmp/home/gone/toolchain" "$tmp/home/.kani/kani-$pin/toolchain"
run repair502 KANI_INSTALL_RETRY_BACKOFF_SECONDS=0 KANI_STUB_SETUP_FAIL=502 KANI_STUB_SETUP_FAIL_TIMES=1
[ "$rc" = 0 ] || fail "repair502: exit $rc"
[ "$(setups repair502)" = 2 ] || fail "repair502: setup ran $(setups repair502) times, wanted 2"
[ -x "$tmp/home/.kani/kani-$pin/toolchain/bin/rustc" ] || fail "repair502: the link does not resolve"

retry timeout KANI_STUB_SETUP_FAIL=timeout KANI_STUB_SETUP_FAIL_TIMES=1
[ "$rc" = 0 ] || fail "timeout: exit $rc"
installed timeout
[ "$(setups timeout)" = 2 ] || fail "timeout: setup ran $(setups timeout) times, wanted 2"

retry allfail KANI_INSTALL_RETRY_ATTEMPTS=3 KANI_STUB_SETUP_FAIL=502 KANI_STUB_SETUP_FAIL_TIMES=9 GITHUB_ACTIONS=1
[ "$rc" = 1 ] || fail "allfail: exit $rc, wanted 1"
installed allfail
[ "$(setups allfail)" = 3 ] || fail "allfail: setup ran $(setups allfail) times, wanted 3"
grep -q 'failed 3 of 3 attempts' "$tmp/allfail.out" || fail "allfail: the exhaustion was not reported"
grep -q '::error title=Kani bundle download::' "$tmp/allfail.out" || fail "allfail: no error annotation"

retry notfound KANI_STUB_SETUP_FAIL=404 KANI_STUB_SETUP_FAIL_TIMES=9
[ "$rc" = 1 ] || fail "notfound: exit $rc, wanted 1"
installed notfound
[ "$(setups notfound)" = 1 ] || fail "notfound: setup ran $(setups notfound) times, wanted 1"
grep -q 'not retrying' "$tmp/notfound.out" || fail "notfound: did not say it is not retrying"

retry other KANI_STUB_SETUP_FAIL=other KANI_STUB_SETUP_FAIL_TIMES=9
[ "$rc" = 1 ] || fail "other: exit $rc, wanted 1"
installed other
[ "$(setups other)" = 1 ] || fail "other: setup ran $(setups other) times, wanted 1"
grep -q 'not retrying' "$tmp/other.out" || fail "other: did not say it is not retrying"

retry badattempts KANI_INSTALL_RETRY_ATTEMPTS=three
[ "$rc" = 1 ] || fail "badattempts: exit $rc, wanted 1"
installed badattempts
[ "$(setups badattempts)" = 0 ] || fail "badattempts: setup ran"
grep -q 'KANI_INSTALL_RETRY_ATTEMPTS' "$tmp/badattempts.out" || fail "badattempts: the variable was not named"

retry badbackoff KANI_INSTALL_RETRY_BACKOFF_SECONDS=1.5
[ "$rc" = 1 ] || fail "badbackoff: exit $rc, wanted 1"
installed badbackoff
[ "$(setups badbackoff)" = 0 ] || fail "badbackoff: setup ran"
grep -q 'KANI_INSTALL_RETRY_BACKOFF_SECONDS' "$tmp/badbackoff.out" || fail "badbackoff: the variable was not named"

retry octalbackoff KANI_INSTALL_RETRY_BACKOFF_SECONDS=08
[ "$rc" = 1 ] || fail "octalbackoff: exit $rc, wanted 1"
installed octalbackoff
[ "$(setups octalbackoff)" = 0 ] || fail "octalbackoff: setup ran"
grep -q 'KANI_INSTALL_RETRY_BACKOFF_SECONDS' "$tmp/octalbackoff.out" || fail "octalbackoff: the variable was not named"

# 6. the prune keeps Kani's toolchain
rm -rf "${tmp:?}/home" "${tmp:?}/repo"
mkdir -p "$tmp/home/.kani/kani-$pin" "${tmp:?}/repo"
echo nightly-2020-01-01 >"$tmp/home/.kani/kani-$pin/rust-toolchain-version"
cat >"$tmp/bin/rustup" <<'STUB'
#!/bin/sh
if [ "$1 $2" = "toolchain list" ]; then
    printf '%s\n' nightly-2020-01-01-x86_64-unknown-linux-gnu nightly-2020-02-02-x86_64-unknown-linux-gnu stable-x86_64-unknown-linux-gnu
elif [ "$1 $2" = "toolchain uninstall" ]; then
    printf '%s\n' "$3" >>"$RUSTUP_STUB_LOG"
fi
STUB
chmod +x "$tmp/bin/rustup"
: >"$tmp/rustup.log"
(cd "$tmp/repo" && HOME="$tmp/home" PATH="$tmp/bin:$PATH" RUSTUP_STUB_LOG="$tmp/rustup.log" \
	python3 -I "$root/helpers/prune_toolchains.py" --remove >"$tmp/prune.out" 2>&1) || fail "prune: failed: $(cat "$tmp/prune.out")"
grep -q "KEEP nightly-2020-01-01" "$tmp/prune.out" || fail "prune: did not keep Kani's toolchain"
grep -q '^nightly-2020-01-01' "$tmp/rustup.log" && fail "prune: uninstalled Kani's toolchain"
grep -q '^nightly-2020-02-02' "$tmp/rustup.log" || fail "prune: did not remove the unpinned nightly"
rm "$tmp/home/.kani/kani-$pin/rust-toolchain-version"
if (cd "$tmp/repo" && HOME="$tmp/home" PATH="$tmp/bin:$PATH" RUSTUP_STUB_LOG="$tmp/rustup.log" \
	python3 -I "$root/helpers/prune_toolchains.py" --remove >"$tmp/prune2.out" 2>&1); then
	fail "prune: --remove went ahead with an unreadable Kani pin"
fi

echo "kani-install-selftest: ok"
