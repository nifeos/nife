#!/bin/sh
#
# Selftest for helpers/apt-install.sh, run by script/lint. A stub `apt-get` and a scratch apt
# directory stand in for a runner image, so this needs no network and no root. It holds the case of
# run 48369081293: an image with no Ubuntu archive source the helper recognizes must get a source for
# the second mirror, not an `apt-get update` against nothing.

set -eu
helper="$(cd "$(dirname "$0")" && pwd)/apt-install.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

fail() { echo "apt-install-selftest: $*" >&2; exit 1; }

mkdir "$work/bin"
cat > "$work/bin/apt-get" <<'STUB'
#!/bin/sh
echo "apt-get $*" >> "$CALLS"
exit 0
STUB
cat > "$work/bin/sudo" <<'STUB'
#!/bin/sh
exec "$@"
STUB
chmod +x "$work/bin/apt-get" "$work/bin/sudo"
printf 'NAME="Ubuntu"\nVERSION_CODENAME=resolute\n' > "$work/os-release"

# run NAME: run the helper against $work/NAME/apt; sets $out, $rc.
run() {
    : > "$work/calls"
    set +e
    out=$(PATH="$work/bin:$PATH" CALLS="$work/calls" APT_INSTALL_DIR="$work/$1/apt" \
        APT_INSTALL_OS_RELEASE="$work/os-release" APT_INSTALL_KEYRING=/k/ubuntu-archive-keyring.gpg \
        "$helper" clang 2>&1)
    rc=$?
    set -e
}

# 1. deb822 image, only a Microsoft source: a deb822 mirror source is written.
mkdir -p "$work/deb822/apt/sources.list.d"
printf 'Types: deb\nURIs: https://packages.microsoft.com/ubuntu/26.04/prod\nSuites: resolute\n' \
    > "$work/deb822/apt/sources.list.d/microsoft.sources"
run deb822
[ "$rc" -eq 0 ] || fail "deb822: exit $rc ($out)"
printf '%s' "$out" | grep -q "no Ubuntu archive source found" || fail "deb822: no plain message ($out)"
printf '%s' "$out" | grep -q "unreachable" && fail "deb822: blamed an unreachable archive ($out)"
f="$work/deb822/apt/sources.list.d/ci-ubuntu-fallback.sources"
[ -f "$f" ] || fail "deb822: no source written ($out)"
grep -qx 'URIs: http://mirrors.edge.kernel.org/ubuntu/' "$f" || fail "deb822: wrong URIs"
grep -qx 'Suites: resolute resolute-updates resolute-security' "$f" || fail "deb822: wrong suites"
grep -qx 'Signed-By: /k/ubuntu-archive-keyring.gpg' "$f" || fail "deb822: not signed"
[ "$(grep -c ' update$' "$work/calls")" -ge 1 ] || fail "deb822: no update after writing"

# 2. one-line image, no Ubuntu source: a one-line source is written.
mkdir -p "$work/oneline/apt"
echo 'deb https://example.invalid/debian stable main' > "$work/oneline/apt/sources.list"
run oneline
[ "$rc" -eq 0 ] || fail "oneline: exit $rc ($out)"
f="$work/oneline/apt/sources.list.d/ci-ubuntu-fallback.list"
[ -f "$f" ] || fail "oneline: no source written ($out)"
grep -qx 'deb \[signed-by=/k/ubuntu-archive-keyring.gpg\] http://mirrors.edge.kernel.org/ubuntu/ resolute-security main universe restricted multiverse' "$f" \
    || fail "oneline: wrong entry"

# 3. an image with an Ubuntu source it recognizes is rewritten, and nothing is added.
mkdir -p "$work/known/apt"
echo 'deb http://azure.archive.ubuntu.com/ubuntu resolute main' > "$work/known/apt/sources.list"
run known
printf '%s' "$out" | grep -q "no Ubuntu archive source found" && fail "known: claimed no source ($out)"
[ ! -e "$work/known/apt/sources.list.d/ci-ubuntu-fallback.list" ] || fail "known: wrote a source it did not need"

# 4. no codename: refuse loudly.
printf 'NAME="Ubuntu"\n' > "$work/os-release"
mkdir -p "$work/nocode/apt"
run nocode
[ "$rc" -ne 0 ] || fail "nocode: exit 0"
printf '%s' "$out" | grep -q "no VERSION_CODENAME" || fail "nocode: no message ($out)"

echo "apt-install-selftest: ok"
