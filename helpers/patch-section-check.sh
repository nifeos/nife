#!/bin/sh
# helpers/patch-section-check.sh: refuse a `[patch]` section that points anywhere but this tree's
# own vendor/ directory. The engine is vendored at vendor/crate-workflows (pinned); this file keeps
# the call site's path and passes this tree as its root.
#
#     helpers/patch-section-check.sh [<root>]

set -eu
root="$(CDPATH='' cd -- "$(dirname "$0")/.." && pwd)"
if [ "$#" -gt 0 ]; then
    exec sh "$root/vendor/crate-workflows/helpers/patch-section-check.sh" "$@"
fi
exec sh "$root/vendor/crate-workflows/helpers/patch-section-check.sh" "$root"
