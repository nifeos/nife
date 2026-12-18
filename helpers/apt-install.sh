#!/bin/sh
# helpers/apt-install.sh: install packages from the runner's Ubuntu archive, with the second-mirror
# fallback. The engine is vendored at vendor/crate-workflows (pinned); every crate repository runs
# the same copy. This file keeps the call site's path and the header's reason:
#
#     helpers/apt-install.sh clang shellcheck device-tree-compiler ruby
#
# `git grep apt-install.sh .github` lists the workflow steps that call it.
#
# Name: provisional, minted by lane/ci-apt-mirror-fallback.

set -eu
root="$(CDPATH='' cd -- "$(dirname "$0")/.." && pwd)"
exec sh "$root/vendor/crate-workflows/helpers/apt-install.sh" "$@"
