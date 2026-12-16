#!/bin/sh
# helpers/rustup-retry.sh: run `rustup "$@"`, retrying a download failure. The engine is vendored at
# vendor/crate-workflows (pinned), where the retry, the classifier and the attempt count live; this
# file keeps the call site's path.
#
#     helpers/rustup-retry.sh toolchain install
#
# RUSTUP_RETRY_ATTEMPTS and RUSTUP_RETRY_BACKOFF are the engine's, read as it documents.

set -eu
root="$(CDPATH='' cd -- "$(dirname "$0")/.." && pwd)"
exec sh "$root/vendor/crate-workflows/helpers/rustup-retry.sh" "$@"
