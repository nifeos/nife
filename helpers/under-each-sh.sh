#!/bin/sh
# helpers/under-each-sh.sh: run a selftest once with `sh` meaning dash and once with `sh` meaning
# bash. The engine is vendored at vendor/crate-workflows (pinned); this file keeps the path
# script/lint-fleet calls.
#
#     helpers/under-each-sh.sh <script> [argument...]

set -eu
root="$(CDPATH='' cd -- "$(dirname "$0")/.." && pwd)"
exec sh "$root/vendor/crate-workflows/helpers/under-each-sh.sh" "$@"
