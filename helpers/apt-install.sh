#!/bin/sh
# Install apt packages on a GitHub-hosted runner, and fall back to a second Ubuntu mirror when the
# runner's own Ubuntu archive cannot be reached or is too slow.
#
#     helpers/apt-install.sh clang shellcheck device-tree-compiler ruby
#
# Why the fallback exists: a hosted runner's apt sources name Ubuntu's own archive hosts. When those
# names do not resolve, `apt-get update` fails, or warns and leaves the package lists empty, and
# every job that installs a compiler fails with it although nothing in the tree changed. The hosts
# can also resolve and update cleanly, then refuse connections while a package downloads: CI runs
# 46673138092 and 46243247945 lost one `.deb` each that way, after apt had tried every host in the
# runner's mirror list. The hosts can also answer slowly: run 46914396298 took 672
# seconds to fetch 46.6 MB and run 46855616745 took 444 seconds to fetch 78.8 MB, while 13 of 16
# sampled runs of the same two steps took 53 seconds or less, installation included. Other hosts can
# stay reachable meanwhile, so a second mirror is the fallback.
#
# What it does: update against the runner's own sources, with retries. If that update fails, or
# reports a `Temporary failure resolving` for an ubuntu.com host, rewrite the Ubuntu archive and
# security sources to mirrors.edge.kernel.org and update again, then install. Against the runner's
# own sources the packages are downloaded first, within `download_seconds`. If that download fails or runs
# out of time, or the install fails, rewrite the sources the same way, update and install once more;
# apt keeps each package it fetched whole. The second mirror has no time limit. When no
# Ubuntu host the sources name resolves at all, it skips the first update, whose retries would spend
# minutes on DNS timeouts. When the image carries no Ubuntu archive source it recognizes at all (run
# 48369081293 had none), it says so, lists the files it read, and writes a source for the second
# mirror itself: the codename from `/etc/os-release`, `-updates` and `-security` suites, signed by
# the image's `ubuntu-archive-keyring`, in the format the image uses. Without that, `apt-get update`
# ran against no Ubuntu source and every package lookup failed. It reads both source formats: deb822
# (`/etc/apt/sources.list.d/*.sources`, which Ubuntu 26.04 uses) and the classic one-line form
# (`/etc/apt/sources.list`, `*.list`), and the mirror list a `mirror+file:` source names, which is
# how the hosted image points at its archive (`/etc/apt/apt-mirrors.txt`). The rewrite changes only
# the machine it runs on, and a hosted runner is discarded after its job.
#
# Signature verification stays on. The mirror serves Ubuntu's own signed Release files, and apt
# checks them against the archive keys the image already trusts, so a mirror can withhold a package
# but cannot alter one. This script never passes `trusted=yes` or `--allow-unauthenticated`.
#
# One package never comes from apt. `shellcheck` is installed from its upstream release by
# helpers/install-shellcheck.sh, which holds the version and the archive's SHA-256 (#4954): the
# archive's version moves with no commit, and a gate whose binary version is not in the tree changes
# its verdict with no diff. A call that names it passes every other package to apt as before, and a
# call that names only it installs the pin and nothing else.
#
# The workflows that install with apt on hosted runners call this; `git grep apt-install.sh .github`
# lists them.
#
# Tests: helpers/apt-install-selftest.sh, run by script/lint, runs the source-writing logic against a
# scratch directory. NIFE_APT_DIR and NIFE_OS_RELEASE (default /etc/apt and /etc/os-release) and
# NIFE_APT_KEYRING exist for it.
#
# Name: provisional, minted by lane/ci-apt-mirror-fallback.

set -eu

if [ "$#" -eq 0 ]; then
    echo "usage: helpers/apt-install.sh <package>..." >&2
    exit 2
fi

# The `shellcheck` package is the one that does not come from apt (helpers/install-shellcheck.sh
# says why). Take it out of the apt list and let the pin install it at the end.
pinned_shellcheck=no
apt_packages=
for package in "$@"; do
    if [ "$package" = shellcheck ]; then
        pinned_shellcheck=yes
    else
        apt_packages="$apt_packages $package"
    fi
done
# shellcheck disable=SC2086 # a package name holds no space, so the list splits on purpose.
set -- $apt_packages

mirror=http://mirrors.edge.kernel.org/ubuntu/
retries='-o Acquire::Retries=3'
download_seconds=120

as_root=sudo
[ "$(id -u)" -eq 0 ] && as_root=

log=$(mktemp)
trap 'rm -f "$log"' EXIT

# Run `apt-get update`, showing its output, and succeed only if it exited 0 and resolved every
# ubuntu.com host.
update() {
    # shellcheck disable=SC2086 # $retries is two words on purpose.
    if $as_root apt-get $retries update 2>&1 | tee "$log"; then
        status=0
    else
        status=1
    fi
    # Under `sh`, a pipeline's status is tee's; the log tells an apt failure apart.
    if grep -q '^E:' "$log" || grep -q 'Temporary failure resolving .[^ ]*ubuntu\.com' "$log"; then
        status=1
    fi
    return "$status"
}

apt_dir=${NIFE_APT_DIR:-/etc/apt}
os_release=${NIFE_OS_RELEASE:-/etc/os-release}
keyring=${NIFE_APT_KEYRING:-/usr/share/keyrings/ubuntu-archive-keyring.gpg}
sources="$apt_dir/sources.list $apt_dir/sources.list.d/*.list $apt_dir/sources.list.d/*.sources"
ubuntu_uri='https?://([a-z0-9-]+\.)*(archive|security)\.ubuntu\.com/ubuntu'

# The files that hold an Ubuntu archive URI: the source files, and each mirror list a
# `mirror+file:` source names.
# shellcheck disable=SC2086 # $sources holds globs on purpose.
ubuntu_files() {
    for file in $sources $(cat $sources 2>/dev/null | grep -Eo 'mirror\+file:[^ ]+' | sed 's/^mirror+file://' | sort -u); do
        [ -f "$file" ] && grep -Eq "$ubuntu_uri" "$file" && echo "$file"
    done
}

# Succeed when at least one Ubuntu host those files name resolves.
ubuntu_resolves() {
    for host in $(ubuntu_files | xargs cat | grep -Eo "$ubuntu_uri" | sed -E 's#^https?://##; s#/.*##' | sort -u); do
        getent hosts "$host" >/dev/null && return 0
    done
    return 1
}

# Write a source for the second mirror when the image has none that names an Ubuntu archive. The
# codename comes from the os-release file. The image's own format decides the file: deb822 when it
# keeps any `*.sources` file, the one-line form otherwise.
write_fallback_source() {
    codename=$(sed -n 's/^VERSION_CODENAME=//p' "$os_release" 2>/dev/null | tr -d '"' | head -n 1)
    if [ -z "$codename" ]; then
        echo "apt-install: no VERSION_CODENAME in $os_release, so no source can be written for $mirror" >&2
        return 1
    fi
    suites="$codename $codename-updates $codename-security"
    components="main universe restricted multiverse"
    $as_root mkdir -p "$apt_dir/sources.list.d"
    # shellcheck disable=SC2086 # the glob matches several files on purpose.
    if ls $apt_dir/sources.list.d/*.sources >/dev/null 2>&1; then
        target="$apt_dir/sources.list.d/nife-ubuntu-fallback.sources"
        {
            echo "Types: deb"
            echo "URIs: $mirror"
            echo "Suites: $suites"
            echo "Components: $components"
            echo "Signed-By: $keyring"
        } | $as_root tee "$target" >/dev/null
    else
        target="$apt_dir/sources.list.d/nife-ubuntu-fallback.list"
        for suite in $suites; do
            echo "deb [signed-by=$keyring] $mirror $suite $components"
        done | $as_root tee "$target" >/dev/null
    fi
    echo "apt-install: wrote $target for $suites" >&2
}

switched=no
switch_to_mirror() {
    echo "apt-install: $1; switching its sources to $mirror" >&2
    rewritten=no
    for file in $(ubuntu_files); do
        # One expression serves every format: deb822's `URIs:` field, a one-line `deb` entry and a
        # mirror list's line each hold the URI as a single token.
        $as_root sed -Ei "s#$ubuntu_uri/?#$mirror#g" "$file"
        echo "apt-install: rewrote $file" >&2
        rewritten=yes
    done
    if [ "$rewritten" = no ]; then
        no_ubuntu_source
    fi
    switched=yes
    update
}

# Say plainly that no Ubuntu archive source was found, then write one for the second mirror.
no_ubuntu_source() {
    echo "apt-install: no Ubuntu archive source found, so nothing was rewritten; files read:" >&2
    # shellcheck disable=SC2086 # $sources holds globs on purpose.
    for file in $sources; do
        [ -f "$file" ] && echo "apt-install:   $file" >&2
    done
    write_fallback_source
}

install_packages() {
    # shellcheck disable=SC2086 # $retries is two words on purpose.
    $as_root apt-get $retries install -y "$@"
}

# Fetch the packages from the runner's own sources within the limit.
download_packages() {
    # shellcheck disable=SC2086 # $retries is two words on purpose.
    $as_root timeout -k 10 "$download_seconds" apt-get $retries install -y --download-only "$@"
}

if [ "$#" -gt 0 ]; then
    if [ -z "$(ubuntu_files)" ]; then
        switch_to_mirror "the image has no Ubuntu archive source it recognizes"
    elif ! ubuntu_resolves || ! update; then
        switch_to_mirror "the runner's Ubuntu archive is unreachable"
    fi

    if [ "$switched" = yes ]; then
        install_packages "$@"
    elif ! download_packages "$@" || ! install_packages "$@"; then
        switch_to_mirror "the packages could not be fetched from the runner's Ubuntu archive within $download_seconds s, or did not install"
        install_packages "$@"
    fi
fi

if [ "$pinned_shellcheck" = yes ]; then
    "$(dirname "$0")/install-shellcheck.sh"
fi
