#!/bin/sh
#
# helpers/replay-line-check.sh: refuse public text that carries a reproducer.
#
#     helpers/replay-line-check.sh < message-or-body
#     helpers/replay-line-check.sh --range BASE..TIP      each commit message in the range
#     helpers/replay-line-check.sh --selftest
#
# Name: provisional, minted 2026-11-03 (UTC) by lane/fix-lanes-read-the-advisory.
#
# The engine is vendored at vendor/crate-workflows (pinned), where the rule and its selftest live;
# every crate repository runs the same copy. This file keeps the call site's path and supplies
# nife's seed prefix, `NIFE_`: the fuzz drivers print `replay: <assignment>` and
# `NIFE_*_SEED(S)=` assignments.
#
# A seed, a crash input and a replay line stay out of public text until the fix for the finding is
# on main (fuzz-findings-without-a-person, step 5). The fuzz drivers print a seed in exactly two
# forms in this tree, and a person pastes one of them into a commit message or a pull request body
# without thinking. This refuses both:
#
#   1. A replay line: a line whose first words are `replay:`, in any case, after any quoting,
#      list or indentation marks (`>`, `*`, `-`, a backtick, a quote). The drivers print
#      `replay: <assignment>`.
#   2. A seed assignment: `NIFE_`, a name, then `SEED` or `SEEDS`, then `=`, anywhere in a line,
#      so `export NIFE_X_SEEDS=...` and a quoted one are caught. The assignment form with a star in
#      the name, which prose uses to name the family, is not an assignment and passes. To mention
#      the variable in a message, leave out the equals sign.
#
# It reads text, not the tree: notes and code that document the forms are not its business. A
# message that trips it is rewritten to name the invariant that broke and nothing that reproduces it.
# Exit 0 clean; exit 1 with the offending line numbers (never the lines: the check must not copy a
# seed into a log); exit 2 for a usage error.

set -eu
root="$(CDPATH='' cd -- "$(dirname "$0")/.." && pwd)"
exec sh "$root/vendor/crate-workflows/helpers/replay-line-check.sh" --seed-prefix NIFE_ "$@"
