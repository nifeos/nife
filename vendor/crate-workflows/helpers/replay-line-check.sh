#!/bin/sh
#
# helpers/replay-line-check.sh: refuse public text that carries a reproducer.
#
#     helpers/replay-line-check.sh --seed-prefix PREFIX < message-or-body
#     helpers/replay-line-check.sh --seed-prefix PREFIX --range BASE..TIP
#     helpers/replay-line-check.sh --seed-prefix PREFIX --selftest
#
# `REPLAY_LINE_SEED_PREFIX` sets the prefix instead of `--seed-prefix`.
#
# Name: provisional, minted 2026-11-03 (UTC) by lane/fix-lanes-read-the-advisory and shared from
# 2026-12-18 (UTC) for nifeos/record#619 step 4. `replay-line-check` says what it refuses. calef
# has not named it.
#
# A seed, a crash input and a replay line stay out of public text until the fix for the finding is
# on main. A repository's fuzz drivers print a seed in two forms, and a person pastes one of them
# into a commit message or a pull request body without thinking. This refuses both:
#
#   1. A replay line: a line whose first words are `replay:`, in any case, after any quoting,
#      list or indentation marks (`>`, `*`, `-`, a backtick, a quote). The drivers print
#      `replay: <assignment>`.
#   2. A seed assignment: the caller's prefix, a name, then `SEED` or `SEEDS`, then `=`, anywhere
#      in a line, so `export <PREFIX>_X_SEEDS=...` and a quoted one are caught. The assignment
#      form with a star in the name, which prose uses to name the family, is not an assignment and
#      passes. To mention the variable in a message, leave out the equals sign.
#
# The seed prefix is the repository's data, passed by `--seed-prefix` or
# `REPLAY_LINE_SEED_PREFIX`; it holds letters, digits and underscores so the match is literal.
#
# It reads text, not the tree: notes and code that document the forms are not its business. A
# message that trips it is rewritten to name the invariant that broke and nothing that reproduces it.
# Exit 0 clean; exit 1 with the offending line numbers (never the lines: the check must not copy a
# seed into a log); exit 2 for a usage error.

set -e
seed_prefix="${REPLAY_LINE_SEED_PREFIX:-}"
while [ "$#" -gt 0 ]; do
    case "$1" in
        --seed-prefix)
            [ "$#" -ge 2 ] || { echo "replay-line-check: --seed-prefix wants a value" >&2; exit 2; }
            seed_prefix="$2"
            shift 2
            ;;
        --seed-prefix=*)
            seed_prefix="${1#*=}"
            shift
            ;;
        --)
            shift
            break
            ;;
        *)
            break
            ;;
    esac
done
case "$seed_prefix" in
    *[!A-Za-z0-9_]*)
        echo "replay-line-check: seed prefix '$seed_prefix' may hold only letters, digits and underscores" >&2
        exit 2
        ;;
esac

tmp="$(mktemp "${TMPDIR:-/tmp}/replay-line-check.XXXXXX")"
trap 'rm -f "$tmp"' EXIT

# One scan: reads standard input, prints "line N: <rule>" per offense, no text.
scan() {
    awk -v prefix="$seed_prefix" '
        { line = $0 }
        tolower(line) ~ /^[ \t>*`"'"'"'-]*replay:/ { printf "line %d: a replay line\n", NR; bad = 1 }
        {
            rest = line
            hit = 0
            while (prefix != "" && (at = index(rest, prefix)) > 0) {
                tail = substr(rest, at + length(prefix))
                if (tail ~ /^[A-Za-z0-9_]*SEEDS?[ \t]*=/) { hit = 1; break }
                rest = substr(rest, at + 1)
            }
            if (hit) { printf "line %d: a seed assignment\n", NR; bad = 1 }
        }
        END { exit bad ? 1 : 0 }
    '
}

if [ "${1:-}" = "--selftest" ]; then
    export REPLAY_LINE_SEED_PREFIX="${seed_prefix:-TEST_}"
    exec sh "$(dirname "$0")/replay-line-check-selftest.sh"
fi

if [ -z "$seed_prefix" ]; then
    echo "replay-line-check: give --seed-prefix PREFIX or set REPLAY_LINE_SEED_PREFIX" >&2
    exit 2
fi

if [ "${1:-}" = "--range" ]; then
    [ -n "${2:-}" ] || { echo "replay-line-check: --range wants BASE..TIP" >&2; exit 2; }
    status=0
    for c in $(git rev-list --no-merges "$2"); do
        if ! git log -n 1 --format=%B "$c" | scan > "$tmp" 2>&1; then
            echo "replay-line-check: commit $(git rev-parse --short "$c") carries a reproducer:" >&2
            sed 's/^/  /' "$tmp" >&2
            status=1
        fi
    done
    exit "$status"
fi

[ "$#" -eq 0 ] || { echo "usage: replay-line-check.sh [--seed-prefix PREFIX] [--range BASE..TIP | --selftest] < text" >&2; exit 2; }
if scan >"$tmp" 2>&1; then
    exit 0
fi
echo "replay-line-check: the text carries a reproducer:" >&2
sed 's/^/  /' "$tmp" >&2
exit 1
