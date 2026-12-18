# shellcheck shell=sh
# helpers/live-process.sh: tell a process that is running from one that has exited. Sourced, not run.
#
#     . helpers/live-process.sh
#     process_is_live PID
#     process_is_live_after SECONDS PID
#
# The engine is vendored at vendor/crate-workflows (pinned), where the reasons and the `BUGS`
# section live; every crate repository runs the same copy. This file keeps the path nife's selftests
# source.

root="$(CDPATH='' cd -- "$(dirname "$0")/.." && pwd)"
. "$root/vendor/crate-workflows/helpers/live-process.sh"
