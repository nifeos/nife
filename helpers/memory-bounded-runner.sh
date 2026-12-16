#!/bin/sh
# helpers/memory-bounded-runner.sh: run one host test binary under a hard memory ceiling. The engine
# is vendored at vendor/crate-workflows (pinned), with the measurement that chose its default and
# its caveats; this file keeps the path script/mutation points CARGO_TARGET_<HOST>_RUNNER at.
#
#     helpers/memory-bounded-runner.sh <test-binary> [args...]
#
# MUTATION_MEMORY_LIMIT_KB sets the ceiling in kibibytes. `0` runs the binary bare.

set -eu
root="$(CDPATH='' cd -- "$(dirname "$0")/.." && pwd)"
exec sh "$root/vendor/crate-workflows/helpers/memory-bounded-runner.sh" "$@"
