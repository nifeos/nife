#!/bin/sh
#
# Run a command with a hard time limit, and actually kill it.
#
#     helpers/qemu-bounded.sh 10 qemu-system-aarch64 -machine virt ...
#     helpers/qemu-bounded.sh --pidfile <scratch>/qemu.pids 10 qemu-system-aarch64 ...
#     helpers/qemu-bounded.sh --stop <scratch>/qemu.pids
#
# The engine is vendored at vendor/crate-workflows (pinned), where the reasons, the record format
# and the `BUGS` section live; every crate repository runs the same copy. This file keeps the call
# site's path.

set -eu
root="$(CDPATH='' cd -- "$(dirname "$0")/.." && pwd)"
exec sh "$root/vendor/crate-workflows/helpers/qemu-bounded.sh" "$@"
