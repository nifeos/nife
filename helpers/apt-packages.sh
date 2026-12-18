#!/bin/sh
# helpers/apt-packages.sh: print the apt packages of one group in helpers/apt-packages.txt, or of
# every group, one per line and without repeats. The engine is vendored at vendor/crate-workflows
# (pinned); every crate repository runs the same copy. This file keeps the call site's path and
# points the engine at nife's list.
#
#     helpers/apt-packages.sh                 every package
#     helpers/apt-packages.sh qemu-runtime    one group's packages
#
# script/ci-qemu and script/bootstrap read the list through this, so what they install is one list.

set -eu
root="$(CDPATH='' cd -- "$(dirname "$0")/.." && pwd)"
exec sh "$root/vendor/crate-workflows/helpers/apt-packages.sh" \
    --list "$root/helpers/apt-packages.txt" "$@"
