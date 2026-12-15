#!/bin/sh
# Install the pinned ShellCheck release, after verifying its archive against the published SHA-256.
#
#     helpers/install-shellcheck.sh             install into /usr/local/bin
#     helpers/install-shellcheck.sh DIR         install into DIR
#     helpers/install-shellcheck.sh --version   print the pinned version and exit
#
# Why the pin lives here: the lint gate installed shellcheck from the runner image's apt archive, so
# the binary that judged the tree was whatever version that image served that day and it changed
# with no commit (#4954). The tree passed 0.11.0-2 and failed 0.12.0 on two helper selftests, so the
# gate's verdict depended on the calendar rather than on the diff. The version and each archive's
# checksum sit in this file, and helpers/apt-install.sh calls this instead of asking apt for the
# package, so CI runs the same binary a developer machine runs.
#
# The checksum is the digest GitHub publishes for the release asset (the `digest` field of
# https://api.github.com/repos/koalaman/shellcheck/releases/tags/v0.12.0). A bump changes `version`
# and both checksums together, reads that response, and re-runs the shellcheck section of
# script/lint. Every archive whose checksum is here is one this script can install; anything else
# stops with the release URL, rather than falling back to a package whose version this file does not
# control. macOS is not listed: CI runs Linux, and a Mac developer's package manager carries the
# binary.
#
# Tests: none. The download needs the network, so this runs in CI and by hand, not under script/lint.
#
# Name: provisional, minted by lane/4954-shellcheck-pin.

set -eu

version=0.12.0
sha256_linux_x86_64=28827970d4166f58329182a0593f506ea54b40e34f18414ff43392baff9dc754
sha256_linux_aarch64=ce1d8583a588c1065afc6808ee2d80746d463228323281e625300b3c5df35491

if [ "${1:-}" = --version ]; then
    echo "$version"
    exit 0
fi
if [ $# -gt 1 ]; then
    echo "usage: helpers/install-shellcheck.sh [DIR | --version]" >&2
    exit 2
fi
dir=${1:-${NIFE_SHELLCHECK_DIR:-/usr/local/bin}}

case "$(uname -s)/$(uname -m)" in
    Linux/x86_64)
        arch=x86_64
        sha256=$sha256_linux_x86_64
        ;;
    Linux/aarch64 | Linux/arm64)
        arch=aarch64
        sha256=$sha256_linux_aarch64
        ;;
    *)
        echo "install-shellcheck: no pinned archive for $(uname -s)/$(uname -m); the release is" >&2
        echo "  https://github.com/koalaman/shellcheck/releases/tag/v$version" >&2
        exit 1
        ;;
esac

archive=shellcheck-v$version.linux.$arch.tar.xz
url=https://github.com/koalaman/shellcheck/releases/download/v$version/$archive
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

echo "install-shellcheck: fetching $url"
curl --fail --silent --show-error --location --retry 3 --output "$tmp/$archive" "$url"

# Check the archive against the checksum above. GNU coreutils is what CI has; shasum is what a
# machine without coreutils has.
verify() {
    if command -v sha256sum >/dev/null 2>&1; then
        printf '%s  %s\n' "$sha256" "$tmp/$archive" | sha256sum -c - >/dev/null
    elif command -v shasum >/dev/null 2>&1; then
        printf '%s  %s\n' "$sha256" "$tmp/$archive" | shasum -a 256 -c - >/dev/null
    else
        echo "install-shellcheck: no sha256sum and no shasum on PATH" >&2
        return 1
    fi
}
if ! verify; then
    echo "install-shellcheck: $archive does not match the pinned SHA-256 $sha256; refusing to install it" >&2
    exit 1
fi

tar -xJf "$tmp/$archive" -C "$tmp" "shellcheck-v$version/shellcheck"

as_root=sudo
[ "$(id -u)" -eq 0 ] && as_root=
$as_root mkdir -p "$dir"
$as_root install -m 0755 "$tmp/shellcheck-v$version/shellcheck" "$dir/shellcheck"

installed=$("$dir/shellcheck" --version | awk '/^version:/ {print $2}')
if [ "$installed" != "$version" ]; then
    echo "install-shellcheck: $dir/shellcheck reports $installed, not $version" >&2
    exit 1
fi

# The gate runs whatever `shellcheck` PATH finds first, so say so now rather than let the gate judge
# the tree with another version.
found=$(command -v shellcheck || true)
if [ -n "$found" ] && [ "$found" != "$dir/shellcheck" ]; then
    other=$("$found" --version 2>/dev/null | awk '/^version:/ {print $2}' || true)
    if [ "$other" != "$version" ]; then
        echo "install-shellcheck: $found comes before $dir on PATH and reports ${other:-no version}; put $dir ahead of it" >&2
        exit 1
    fi
fi

echo "install-shellcheck: installed shellcheck $version at $dir/shellcheck"
