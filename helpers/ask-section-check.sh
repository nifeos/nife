#!/bin/sh
#
# helpers/ask-section-check.sh: refuse a pull request body that carries the retired
# `## What I need from you` section.
#
#     helpers/ask-section-check.sh < body
#     helpers/ask-section-check.sh --node < node.json    a pull request node holding `body`
#     helpers/ask-section-check.sh --selftest
#
# Name: provisional, minted 2026-11-11 (UTC) by lane/after-this-merges-asks-nothing.
#
# The ask is one `Ask:` comment on the item, in the fixed form (nifeos/agent_workflow
# `skills/writing/SKILL.md`, "Asking for a ruling"), and a pull request body carries no separate
# section of questions. The merge drain no longer reads a `## What I need from you` heading in a
# body or a comment (helpers/open-question.jq), so that section is retired text that reaches nobody.
# This check refuses a body that still carries one, at a `##` or `###` heading, and names the two
# places the text goes:
#
#   - the decision itself is one `Ask:` comment, which the repository owner reviews;
#   - a task for a person that needs the merge first goes under `## After this merges`.
#
# It reads only its input and no other file: the workflow checks out this helper alone. A line
# quoted mid-line in backticks, such as a comment explaining this rule, is not a heading and passes.
# Exit 0 clean; exit 1 naming the line of each heading; exit 2 for a usage error or an unreadable
# node.
#
# BUGS
#   - Only the body is read. An old-form comment is ignored by every reader, so it is not refused;
#     the reader that would have counted it is gone.
#   - A heading indented inside a fenced block still matches, since the check reads lines, not
#     markdown structure.

set -e
me="$(basename "$0")"

# scan: the heading lines of the body on standard input, each on one line; exit 1 when it finds one.
scan() {
    awk '
        /^##[ \t]*What I need from you/ || /^###[ \t]*What I need from you/ {
            printf "line %d: a `What I need from you` section, which no reader counts\n", NR
            found = 1
        }
        END { exit(found ? 1 : 0) }
    '
}

# check [--node]: the body on standard input, or with --node a node whose `body` is read.
check() {
    if [ "${1:-}" = --node ]; then
        body="$(jq -s -r '.[0] // {} | .body // ""')" || return 2
        printf '%s\n' "$body" | scan
    else
        scan
    fi
}

refuse() {
    cat >&2 <<'MSG'
ask-section-check: a pull request body carries no separate section of questions, and nothing reads
a `## What I need from you` section any more. Post one `Ask:` comment on the item in the fixed form
(nifeos/agent_workflow `skills/writing/SKILL.md`, "Asking for a ruling") instead, and move the text:
  - the decision goes in that one `Ask:` comment;
  - a task for a person once this has merged goes under `## After this merges`.
MSG
}

case "${1:-}" in
"" | --node)
    status=0
    out="$(check "${1:-}")" || status=$?
    if [ "$status" -eq 0 ]; then exit 0; fi
    [ -n "$out" ] && printf '%s\n' "$out" >&2
    if [ "$status" -ne 1 ]; then
        echo "$me: the pull request body could not be read" >&2
        exit 2
    fi
    refuse
    exit 1
    ;;
--selftest)
    fail=0
    expect() { # <name> <want: 0 or 1> <text>
        if printf '%b' "$3" | check >/dev/null; then got=0; else got=1; fi
        [ "$got" = "$2" ] || { echo "$me: selftest: $1: exit $got, wanted $2" >&2; fail=1; }
    }
    expect_node() { # <name> <want> <text>
        if printf '%b' "$3" | jq -Rs '{ body: . }' | check --node >/dev/null; then got=0; else got=1; fi
        [ "$got" = "$2" ] || { echo "$me: selftest: $1: exit $got, wanted $2" >&2; fail=1; }
    }
    expect "no old section" 0 'Summary.\n\n## What this changes\n\nA thing.\n'
    expect "a two-level section" 1 '## What I need from you\n\nShould it merge?\n'
    expect "a section saying Nothing." 1 '## What I need from you\n\nNothing.\n'
    expect "a three-level section" 1 '### What I need from you\n\n**None.**\n'
    expect "CRLF line ends" 1 '## What I need from you\r\n\r\nOne bench session.\r\n'
    expect "two sections" 1 '## What I need from you\n\nA or B?\n\n### What I need from you\n\nA key.\n'
    expect "a heading that names more" 1 '## What I need from you, and a bench\n\nMay it?\n'
    expect "a heading quoted mid-line" 0 'The drain used to read `## What I need from you` headings.\n'
    expect "the post-merge heading" 0 '## After this merges\n\nOne bench session, once this merges.\n'
    expect "a #### heading" 0 '#### What I need from you\n\nA note.\n'
    expect_node "a node carrying the old section" 1 'Summary.\n\n## What I need from you\n\nMay it?\n'
    expect_node "a node without it" 0 'Summary.\n\n## What this changes\n\nA thing.\n'
    [ "$fail" -eq 0 ] || exit 1
    echo "ask-section-check: 12 texts, each refused or passed as expected"
    ;;
*)
    echo "usage: $me [--node | --selftest] < body-or-node" >&2
    exit 2
    ;;
esac
