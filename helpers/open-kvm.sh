#!/bin/sh
# helpers/open-kvm.sh: make /dev/kvm usable by the runner user. The engine is vendored at
# vendor/crate-workflows (pinned); this file keeps the call site's path.
#
#     helpers/open-kvm.sh
#
# KVM_DEVICE names another device path.

set -eu
root="$(CDPATH='' cd -- "$(dirname "$0")/.." && pwd)"
exec sh "$root/vendor/crate-workflows/helpers/open-kvm.sh" "$@"
