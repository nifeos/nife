#!/bin/sh
#
# helpers/sparse-skills.sh: leave .claude/skills/ unchecked-out in a lane worktree.
#
#     helpers/sparse-skills.sh <worktree>...       leave .claude/skills/ unchecked-out in each worktree named
#     helpers/sparse-skills.sh --all [--dry-run]   the same for every linked worktree of this repository
#     helpers/sparse-skills.sh --selftest          prove it in a throwaway repository
#
# Why. An agent's skill listing held 84 of its 105 entries as copies of nife's seven skills, one
# set per lane worktree (nifeos/agent_workflow#40). Claude Code loads a `.claude/skills/` directory
# below the session's start directory the first time the session reads or edits a file under it,
# keeps it for the rest of the session, and lists it to every subagent the session starts later.
# Every lane worktree checks out nife's tracked `.claude/skills/` symlinks, so each worktree the
# maintainer reads added seven more entries, about 11k tokens of listing in every agent's context.
#
# How. A sparse checkout per worktree (git 2.36 or newer): `git sparse-checkout set --no-cone '/*'
# '!/.claude/skills/'` leaves the directory out of the working tree and keeps it in the index and in
# history, so `git add -A` stages no deletion, and the main checkout and the other worktrees are
# untouched. `.claude/settings.json` and `.agents/skills/` stay checked out. A lane that edits
# `.claude/skills/` runs `git sparse-checkout disable` first. helpers/agents-index-check.py reads
# the symlinks from the index when the directory is absent; it carries the line
# `SPARSE_AWARE = True`, and this script skips a worktree whose copy lacks it (merge main first),
# since that worktree's script/lint-fleet would fail on the missing symlinks.
#
# One line per worktree, in this order of checks: no such directory, the main checkout, no
# .claude/skills tracked, already sparse, local changes under .claude/skills, an agents-index-check
# that is not sparse-aware, and otherwise the change (or, with --dry-run, "would leave"). Git older
# than 2.36 skips every worktree with one line. 2.36 is the first git whose `sparse-checkout set` in
# a linked worktree keeps core.sparseCheckout in that worktree's own config; before it the setting
# can land in the shared config and reach the main checkout.
#
# Exit 0 when every worktree was handled or skipped. Exit 1 when a `git sparse-checkout set` failed
# (an index lock held by a live lane, for one), after the other worktrees ran, with git's message
# and `sparse-skills: <worktree>: failed` on stderr. Exit 2 on bad usage.
#
# Run by script/claim on every lane it cuts. The senior engineer runs --all once for the lanes that
# exist.
#
# BUGS
#
# - A lane that already had a session open in a worktree keeps the skills that session loaded until
#   it ends; only later sessions and the subagents they start stop seeing the worktree's copy.
# - An edited tracked link under `.claude/skills/` shows in `git status` and stages as usual, but
#   `git add` refuses a new path there until `git sparse-checkout disable` (script/claim's usage
#   says a lane that edits the directory runs it first).
#
# Name: provisional, minted 2026-12-13 (UTC) by lane/worktree-skills-unlisted (nifeos/agent_workflow#40).

git_older_than_2_36() {
    v="$(git --version | sed 's/^git version //')"
    major="${v%%.*}"
    rest="${v#*.}"
    minor="${rest%%.*}"
    case "$major$minor" in *[!0-9]*) return 1 ;; esac
    [ "$major" -lt 2 ] || { [ "$major" -eq 2 ] && [ "$minor" -lt 36 ]; }
}

# Handle one worktree; sets rc to 1 when git failed.
one() {
    w="$1"
    if [ ! -d "$w" ]; then
        echo "sparse-skills: $w: skipped (no such directory)"
        return 0
    fi
    gd="$(git -C "$w" rev-parse --absolute-git-dir 2>/dev/null)"
    cd_="$(git -C "$w" rev-parse --path-format=absolute --git-common-dir 2>/dev/null)"
    if [ -n "$gd" ] && [ "$gd" = "$cd_" ]; then
        echo "sparse-skills: $w: skipped (the main checkout keeps its skills)"
        return 0
    fi
    if [ -z "$(git -C "$w" ls-files -- .claude/skills)" ]; then
        echo "sparse-skills: $w: skipped (no .claude/skills tracked)"
        return 0
    fi
    if [ "$(git -C "$w" config --get core.sparseCheckout)" = true ]; then
        echo "sparse-skills: $w: already sparse"
        return 0
    fi
    if [ -n "$(git -C "$w" status --porcelain -- .claude/skills)" ]; then
        echo "sparse-skills: $w: skipped (local changes under .claude/skills)"
        return 0
    fi
    if ! grep -q '^SPARSE_AWARE = True$' "$w/helpers/agents-index-check.py" 2>/dev/null; then
        echo "sparse-skills: $w: skipped (its agents-index-check reads the symlinks from disk; merge main first)"
        return 0
    fi
    if [ "$dry" = 1 ]; then
        echo "sparse-skills: $w: .claude/skills would leave unchecked-out"
        return 0
    fi
    if git -C "$w" sparse-checkout set --no-cone '/*' '!/.claude/skills/'; then
        echo "sparse-skills: $w: .claude/skills left unchecked-out"
    else
        echo "sparse-skills: $w: failed" >&2
        rc=1
    fi
}

selftest() {
    # A hook exports GIT_DIR; without this the throwaway repository below would be the real one.
    unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX GIT_COMMON_DIR GIT_OBJECT_DIRECTORY
    src="$(cd "$(dirname "$0")" && pwd)"
    work="$(mktemp -d)"
    trap 'rm -rf "$work"' EXIT
    cases=0
    failed=0
    check() { # check <description> <command...>
        desc="$1"
        shift
        cases=$((cases + 1))
        if ! "$@" >/dev/null 2>&1; then
            echo "sparse-skills selftest: FAILED: $desc" >&2
            failed=$((failed + 1))
        fi
    }
    has() { # has <file> <text>: the file holds the text
        grep -qF -- "$2" "$1"
    }
    g() { git -c user.name=t -c user.email=t@t -c init.defaultBranch=main "$@"; }
    die() { echo "sparse-skills selftest: $*" >&2; exit 1; }

    cd "$work" && g init -q repo && cd repo || die "no repository"
    mkdir -p notes/skills/a .claude/skills .agents/skills helpers
    printf -- '---\nname: a\ndescription: Skill a.\n---\n' > notes/skills/a/SKILL.md
    printf '| [`a`](a/SKILL.md) | Skill a. | When. |\n' > notes/skills/README.md
    printf '[a](notes/skills/a/SKILL.md)\n' > AGENTS.md
    ln -s ../../notes/skills/a .claude/skills/a
    ln -s ../../notes/skills/a .agents/skills/a
    echo '{}' > .claude/settings.json
    cp "$src/sparse-skills.sh" "$src/agents-index-check.py" helpers/
    g add -A && g commit -q -m base || die "no commit"
    g worktree add -q -b one ../one 2>/dev/null || die "no worktree one"
    g worktree add -q -b two ../two 2>/dev/null || die "no worktree two"
    g worktree add -q -b old ../old 2>/dev/null || die "no worktree old"
    g worktree add -q -b dirty ../dirty 2>/dev/null || die "no worktree dirty"
    me="$work/repo/helpers/sparse-skills.sh"
    one="$work/one"

    "$me" "$one" > "$work/out1" 2> "$work/err1"
    check "first run prints the left line" has "$work/out1" ".claude/skills left unchecked-out"
    check "the skills directory is gone" test ! -e "$one/.claude/skills"
    check "settings.json stays" test -f "$one/.claude/settings.json"
    check "the index still lists a" has_ls "$one"
    check "git status is clean" test -z "$(g -C "$one" status --porcelain)"
    check "the main checkout keeps a" test -e "$work/repo/.claude/skills/a"
    check "the main checkout config stays unset" test -z "$(g -C "$work/repo" config --get core.sparseCheckout)"

    "$me" "$one" > "$work/out2" 2>&1
    check "a second run says already sparse" has "$work/out2" "already sparse"

    "$me" --dry-run --all > "$work/out3" 2>&1
    check "dry run would leave two" has "$work/out3" "two: .claude/skills would leave unchecked-out"
    check "dry run changed nothing" test -e "$work/two/.claude/skills/a"

    # A worktree whose agents-index-check lacks the marker.
    sed -i.bak '/^SPARSE_AWARE = True$/d' "$work/old/helpers/agents-index-check.py" && rm -f "$work/old/helpers/agents-index-check.py.bak"
    g -C "$work/old" commit -q -am "no marker" || die "no commit in old"
    "$me" "$work/old" > "$work/out4" 2>&1
    check "an old worktree is skipped" has "$work/out4" "old: skipped (its agents-index-check reads the symlinks from disk; merge main first)"
    check "an old worktree keeps its skills" test -e "$work/old/.claude/skills/a"

    "$me" "$work/repo" > "$work/out5" 2>&1
    check "the main checkout is skipped" has "$work/out5" "repo: skipped (the main checkout keeps its skills)"

    # The index branch of agents-index-check, in the sparse worktree.
    check "the index check passes in a sparse worktree" python3 "$one/helpers/agents-index-check.py"
    x="$(printf x | g -C "$one" hash-object -w --stdin)"
    g -C "$one" update-index --cacheinfo "120000,$x,.claude/skills/a"
    if python3 "$one/helpers/agents-index-check.py" >/dev/null 2>&1; then
        check "the index check fails on a changed link" false
    else
        check "the index check fails on a changed link" true
    fi
    g -C "$one" restore --staged -- .claude/skills
    # update-index cleared the skip-worktree bit; reapply puts the sparse state back.
    g -C "$one" sparse-checkout reapply
    check "the link change is undone" test -z "$(g -C "$one" status --porcelain)"

    # The mode check: a regular file holding the right target is not a link.
    r="$(printf '../../notes/skills/a' | g -C "$one" hash-object -w --stdin)"
    g -C "$one" update-index --cacheinfo "100644,$r,.claude/skills/a"
    if python3 "$one/helpers/agents-index-check.py" >/dev/null 2>&1; then
        check "the index check fails on a regular file with the right target" false
    else
        check "the index check fails on a regular file with the right target" true
    fi
    g -C "$one" restore --staged -- .claude/skills
    g -C "$one" sparse-checkout reapply
    check "the mode change is undone" test -z "$(g -C "$one" status --porcelain)"

    # An uncommitted change under .claude/skills.
    rm "$work/dirty/.claude/skills/a" && ln -s ../../elsewhere "$work/dirty/.claude/skills/a"
    "$me" "$work/dirty" > "$work/out6" 2>&1
    check "a dirty worktree is skipped" has "$work/out6" "dirty: skipped (local changes under .claude/skills)"

    if [ "$failed" -ne 0 ]; then
        exit 1
    fi
    echo "sparse-skills selftest: $cases cases pass"
}

has_ls() {
    git -C "$1" ls-files .claude/skills | grep -q 'a$'
}

dry=0
all=0
case "${1:-}" in
--selftest)
    [ $# -eq 1 ] || { echo "usage: helpers/sparse-skills.sh (<worktree>... | --all [--dry-run] | --selftest)" >&2; exit 2; }
    selftest
    exit $?
    ;;
--all | --dry-run)
    # Either order: --all [--dry-run] or --dry-run --all.
    for a in "$@"; do
        case "$a" in
        --all) all=1 ;;
        --dry-run) dry=1 ;;
        *) echo "usage: helpers/sparse-skills.sh (<worktree>... | --all [--dry-run] | --selftest)" >&2; exit 2 ;;
        esac
    done
    [ "$all" = 1 ] || { echo "usage: helpers/sparse-skills.sh (<worktree>... | --all [--dry-run] | --selftest)" >&2; exit 2; }
    ;;
"" | -*)
    echo "usage: helpers/sparse-skills.sh (<worktree>... | --all [--dry-run] | --selftest)" >&2
    exit 2
    ;;
esac

if git_older_than_2_36; then
    echo "sparse-skills: ${1:-all}: skipped (git $(git --version | sed 's/^git version //') is older than 2.36)"
    exit 0
fi

rc=0
if [ "$all" = 1 ]; then
    here="$(cd "$(dirname "$0")/.." && pwd)"
    list="$(git -C "$here" worktree list --porcelain | awk '
        /^worktree / { if (path != "") print path "\t" pr; path = substr($0, 10); pr = "" ; n++; next }
        /^prunable/ { pr = "prunable" }
        END { if (path != "") print path "\t" pr }' | tail -n +2)"
    old_ifs="$IFS"
    IFS='
'
    for line in $list; do
        IFS="$old_ifs"
        path="${line%%	*}"
        pr="${line#*	}"
        if [ "$pr" = prunable ]; then
            echo "sparse-skills: $path: skipped (no such directory)"
        else
            one "$path"
        fi
    done
    IFS="$old_ifs"
else
    for w in "$@"; do
        one "$w"
    done
fi
exit "$rc"
