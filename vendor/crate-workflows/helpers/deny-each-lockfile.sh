#!/bin/sh
#
# helpers/deny-each-lockfile.sh (provisional name): run cargo-deny once over every committed
# Cargo.lock in the caller's repository.
#
# Why each lockfile gets its own run: cargo-deny reads one dependency graph at a time, so a
# repository that keeps several workspaces needs one run per graph. The runs share one policy file,
# so a license refused in one workspace is refused in all of them.
#
# The caller owns the policy: the config file, the directories to skip, and the checks to allow.
# This engine owns the loop, the pinned-version install and the refusal of a lockfile that has no
# Cargo.toml beside it.
#
#   helpers/deny-each-lockfile.sh [--config FILE] [--skip PREFIX]... [--allow CHECK]...
#                                 [--version-file FILE] [--list]
#
#   --config FILE        the cargo-deny configuration (default deny.toml)
#   --skip PREFIX        skip every lockfile whose directory, followed by "/", starts with PREFIX;
#                        repeatable
#   --allow CHECK        pass `-A CHECK` to cargo-deny; repeatable, in the order given
#   --version-file FILE  the file that pins the cargo-deny version (default .cargo-deny-version)
#   --list               print each kept manifest, run nothing and install nothing
#
# A lockfile with no Cargo.toml beside it is an error (exit 1) even under --list. The first
# cargo-deny run that fails ends the script with that run's own exit status. A usage error or a
# missing version pin is exit 2.

set -e

usage() {
    echo "usage: deny-each-lockfile.sh [--config FILE] [--skip PREFIX]... [--allow CHECK]... [--version-file FILE] [--list]" >&2
    exit 2
}

config="deny.toml"
version_file=".cargo-deny-version"
list=""
skips=""
allows=""
nl='
'

while [ "$#" -gt 0 ]; do
    case "$1" in
        --list) list=1; shift ;;
        --config|--skip|--allow|--version-file)
            [ "$#" -ge 2 ] || usage
            case "$1" in
                --config) config="$2" ;;
                --version-file) version_file="$2" ;;
                --skip) skips="$skips$2$nl" ;;
                --allow) allows="$allows$2$nl" ;;
            esac
            shift 2
            ;;
        *) usage ;;
    esac
done

cd "$(git rev-parse --show-toplevel)" || exit 2

manifests=""
for lock in $(git ls-files '*Cargo.lock'); do
    dir="$(dirname "$lock")"
    skipped=""
    old_ifs="$IFS"
    IFS="$nl"
    for prefix in $skips; do
        case "$dir/" in
            "$prefix"*) skipped=1 ;;
        esac
    done
    IFS="$old_ifs"
    [ -z "$skipped" ] || continue
    if [ ! -f "$dir/Cargo.toml" ]; then
        echo "deny-each-lockfile: $lock has no Cargo.toml beside it, so cargo-deny cannot read its graph;" >&2
        echo "  give it one, or pass --skip with the directory that holds it" >&2
        exit 1
    fi
    manifests="$manifests$dir/Cargo.toml$nl"
done

if [ -n "$list" ]; then
    printf '%s' "$manifests"
    exit 0
fi

pinned=""
if [ -f "$version_file" ]; then
    pinned="$(cat "$version_file")"
fi
if [ -z "$pinned" ]; then
    echo "deny-each-lockfile: no cargo-deny version pinned in $version_file; a gate runs one version everywhere" >&2
    exit 2
fi
installed="$(cargo deny --version 2>/dev/null | awk '{print $2}')"
if [ "$installed" != "$pinned" ]; then
    echo "==> Installing cargo-deny $pinned (have: ${installed:-none})"
    cargo install --locked "cargo-deny@$pinned"
fi

allow_args=""
old_ifs="$IFS"
IFS="$nl"
for check in $allows; do
    allow_args="$allow_args -A $check"
done
IFS="$old_ifs"

IFS="$nl"
for manifest in $manifests; do
    IFS="$old_ifs"
    echo "==> cargo-deny: $manifest"
    # allow_args holds only check names, so word splitting is the intended expansion.
    # shellcheck disable=SC2086
    cargo deny --manifest-path "$manifest" --all-features --config "$config" check $allow_args
    IFS="$nl"
done
IFS="$old_ifs"
