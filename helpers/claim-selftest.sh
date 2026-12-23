#!/bin/sh
#
# Selftest for script/claim's refusals, run by script/lint-fleet. Every case here must be refused before
# script/claim touches git, the disk or the network. `git` and `gh` are stubs on PATH that record
# being called and fail, so a refusal that regresses fails this test instead of making a real claim
# (the first falsification of this file, run without the stubs, opened draft #1898 and pushed its
# branch, 2026-10-10 UTC). The cases after the `--continue` ones run a copy of the script in a
# scratch clone with a local bare origin, where a claim can go through: they hold what a claim
# makes, and how a stopped one is resumed. The refusals are the point: a claim that
# accepts an unclassified lane looks the same as one that cannot (calef's ruling R1 on #1894,
# 2026-10-10 UTC: exactly one of --debt-paydown or --new-work; nifeos/record:notes/debt-paydown.md).
#
# Name: provisional, 2026-10-10 (UTC), after the other helpers/*-selftest.sh.

set -eu
root="$(cd "$(dirname "$0")/.." && pwd)"
claim="$root/script/claim"
work=$(mktemp -d)
work=$(cd "$work" && pwd -P)
trap 'rm -rf "$work"' EXIT
export NIFE_WORKTREES="$work/worktrees"
# The claim commit's trailer follows NIFE_CLAIM_MODEL and the caller's agent variables, so the cases
# below fix both rather than read the caller's environment.
export NIFE_CLAIM_MODEL='Claude Opus 5.5'
# The lane owner follows NIFE_CLAIM_OWNER, this machine's host and the harness (CLAUDECODE,
# OPENCODE or HERMES_SESSION_ID), so these are fixed too (nifeos/agent_workflow#22).
host="$(hostname | cut -d. -f1 | tr '[:upper:]' '[:lower:]')"
export NIFE_CLAIM_OWNER="claude-code@$host/selftest"
export CLAUDECODE=1
unset OPENCODE OPENCODE_SESSION_ID HERMES_SESSION_ID
real_git=$(command -v git)
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE
mkdir "$work/bin"
for tool in git gh; do
    printf '#!/bin/sh\necho "%s $*" >> "%s/called"\nexit 97\n' "$tool" "$work" > "$work/bin/$tool"
    chmod +x "$work/bin/$tool"
done
PATH="$work/bin:$PATH"
branch="maintainer/claim-selftest-$$"

fail() { echo "claim-selftest: $*" >&2; exit 1; }

# expect NAME WANT_EXIT WANT_TEXT ARGS...: run script/claim, check its exit and its output.
expect() {
    name=$1 want=$2 text=$3
    shift 3
    set +e
    out=$(sh "$claim" "$@" 2>&1)
    got=$?
    set -e
    [ ! -e "$work/called" ] || fail "$name: reached $(cat "$work/called") before refusing"
    [ "$got" -eq "$want" ] || fail "$name: exit $got, wanted $want ($out)"
    printf '%s' "$out" | grep -q -- "$text" || fail "$name: output lacks '$text' ($out)"
}

expect "no classification" 2 "add --debt-paydown or --new-work" "$branch"
expect "a continue and a classification" 2 "both given" "$branch" --continue --new-work
expect "a continue with no issue" 2 "name it with --issue" "$branch" --continue
expect "both classifications" 2 "both given" "$branch" --debt-paydown --new-work
expect "both, other order" 2 "both given" --new-work "$branch" --debt-paydown
expect "help names both" 0 "(--debt-paydown | --new-work)" --help
# An issue that is not N or owner/repo#N, or an issue with --no-claim, is refused before gh runs.
expect "issue not a number" 2 "takes N or owner/repo#N" "$branch" --new-work --issue 12x
expect "issue, three slashes" 2 "takes N or owner/repo#N" "$branch" --new-work --issue a/b/c#1
expect "issue without a draft" 2 "with --no-claim" "$branch" --new-work --issue 12 --no-claim
# Classified, but the name is a milestone near-miss: the shape refusal still fires.
expect "classified, bad name" 1 "does not parse" milestone-1-x --debt-paydown
# The claim commit names a model: an agent with none, the tool's name, or a model with no row in the
# table is refused before git runs.
(NIFE_CLAIM_MODEL=; CLAUDECODE=1; export NIFE_CLAIM_MODEL CLAUDECODE; expect "agent with no model" 2 "set NIFE_CLAIM_MODEL" "$branch" --new-work) || exit 1
(NIFE_CLAIM_MODEL=; CLAUDECODE=; OPENCODE=1; export NIFE_CLAIM_MODEL CLAUDECODE OPENCODE; expect "opencode with no model" 2 "set NIFE_CLAIM_MODEL" "$branch" --new-work) || exit 1
(NIFE_CLAIM_MODEL='claude code'; export NIFE_CLAIM_MODEL; expect "the tool, not a model" 2 "names the tool" "$branch" --new-work) || exit 1
(NIFE_CLAIM_MODEL='Free Models Router'; export NIFE_CLAIM_MODEL; expect "a model with no row" 2 "not in script/claim's table" "$branch" --new-work) || exit 1
(NIFE_CLAIM_MODEL='Free Models Router <noreply@anthropic.com>'; export NIFE_CLAIM_MODEL; expect "a row-less name under another address" 2 "not in script/claim's table" "$branch" --new-work) || exit 1
(NIFE_CLAIM_MODEL='Claude Opus 5.5 <noreply@deepseek.com>'; export NIFE_CLAIM_MODEL; expect "a row's name with another address" 2 "not in script/claim's table" "$branch" --new-work) || exit 1
(NIFE_CLAIM_MODEL='Claude Opus 5.6 <noreply@deepseek.com>'; export NIFE_CLAIM_MODEL; expect "a new row's name with another address" 2 "not in script/claim's table" "$branch" --new-work) || exit 1
(NIFE_CLAIM_MODEL='Claude Opus 9'; export NIFE_CLAIM_MODEL; expect "a Claude name with no row" 2 "not in script/claim's table" "$branch" --new-work) || exit 1
# The lane owner is named too: an agent with none, a malformed one, another host's, or one for
# another harness is refused before git runs.
(NIFE_CLAIM_OWNER=; export NIFE_CLAIM_OWNER; expect "claude code with no owner" 2 "set NIFE_CLAIM_OWNER" "$branch" --new-work) || exit 1
(NIFE_CLAIM_OWNER=; CLAUDECODE=; OPENCODE=1; export NIFE_CLAIM_OWNER CLAUDECODE OPENCODE; expect "opencode with no owner" 2 "OPENCODE_SESSION_ID" "$branch" --new-work) || exit 1
(NIFE_CLAIM_OWNER=not-an-owner; export NIFE_CLAIM_OWNER; expect "a malformed owner" 2 "not-an-owner" "$branch" --new-work) || exit 1
(NIFE_CLAIM_OWNER=claude-code@another-host/a1; export NIFE_CLAIM_OWNER; expect "another host's owner" 2 "another-host" "$branch" --new-work) || exit 1
(NIFE_CLAIM_OWNER="opencode@$host/a1"; OPENCODE=; export NIFE_CLAIM_OWNER OPENCODE; expect "a harness mismatch" 2 "harness" "$branch" --new-work) || exit 1
# A hermes owner needs HERMES_SESSION_ID in this shell, and an owner for another harness is refused
# under Hermes alone. The fixed per-agent uuid is the string a Hermes lane passes.
hermes_uuid=79d53cf9-ed3d-4823-a5a2-96ded2b3f82e
(NIFE_CLAIM_OWNER="hermes@$host/$hermes_uuid"; CLAUDECODE='' HERMES_SESSION_ID=''; export NIFE_CLAIM_OWNER CLAUDECODE HERMES_SESSION_ID; expect "a hermes owner without the session variable" 2 "HERMES_SESSION_ID" "$branch" --new-work) || exit 1
(NIFE_CLAIM_OWNER="opencode@$host/a1"; CLAUDECODE='' OPENCODE='' HERMES_SESSION_ID=ses_selftest; export NIFE_CLAIM_OWNER CLAUDECODE OPENCODE HERMES_SESSION_ID; expect "an opencode owner under hermes alone" 2 "opencode harness" "$branch" --new-work) || exit 1

# A milestone number an open pull request holds is refused before git is touched. `gh pr list`
# answers from $work/prs; every other gh call, and every git call, still records and fails. #1901's
# shape: branch cut as 868, title renumbered to milestone 871 (a sixth outsider pass attacks the
# confinement claim), so 871 is held and 868 is not.
export NIFE_SMELTER=
printf '#!/bin/sh\nif [ "$1 $2" = "pr list" ]; then cat "%s/prs"; exit 0; fi\necho "gh $*" >> "%s/called"\nexit 97\n' \
    "$work" "$work" > "$work/bin/gh"
printf '1901\tmilestone/868-a-sixth-pass\tmilestone 871 (a sixth outsider pass attacks the confinement claim)\n1897\tmilestone/592-uart-drain\tdrain the UART\n' \
    > "$work/prs"
expect "held by a title" 1 "#1901 milestone 871" milestone/871-another-thing --new-work
expect "held by a branch" 1 "#1897 drain the UART" milestone/0592-a-thing --new-work
# A free number gets past the check, and the next thing it reaches is git (the stub's exit 97).
set +e
out=$(sh "$claim" milestone/868-a-new-thing --new-work 2>&1)
set -e
grep -q '^git ' "$work/called" || fail "free number: never reached git ($out)"
printf '%s' "$out" | grep -q "already held" && fail "free number: refused ($out)"
rm -f "$work/called"
# --no-claim makes no commit, so an agent with no model is not refused for it and reaches git.
set +e
out=$(NIFE_CLAIM_MODEL='' CLAUDECODE=1 sh "$claim" milestone/868-a-new-thing --new-work --no-claim 2>&1)
set -e
grep -q '^git ' "$work/called" || fail "no-claim with no model: never reached git ($out)"
printf '%s' "$out" | grep -q "NIFE_CLAIM_MODEL" && fail "no-claim with no model: refused for the model ($out)"
rm -f "$work/called"
# Nor is it refused for the owner: a branch alone has no draft to name one.
set +e
out=$(NIFE_CLAIM_OWNER='' CLAUDECODE=1 sh "$claim" milestone/868-a-new-thing --new-work --no-claim 2>&1)
set -e
grep -q '^git ' "$work/called" || fail "no-claim with no owner: never reached git ($out)"
printf '%s' "$out" | grep -q "NIFE_CLAIM_OWNER" && fail "no-claim with no owner: refused for the owner ($out)"
rm -f "$work/called"

# A relative --worktree means the caller's directory, wherever the script lives. git answers
# `fetch` and records the path `worktree add` was handed, then fails, so nothing is created.
printf '#!/bin/sh\ncase "$3 $4" in "fetch origin") exit 0 ;; "worktree add") echo "$5" > "%s/added" ;; esac\necho "git $*" >> "%s/called"\nexit 97\n' \
    "$work" "$work" > "$work/bin/git"
mkdir -p "$work/caller"
set +e
out=$(cd "$work/caller" && sh "$claim" "maintainer/claim-selftest-rel-$$" --new-work --worktree ../lanes/rel 2>&1)
set -e
[ "$(cat "$work/added" 2>/dev/null)" = "$work/caller/../lanes/rel" ] \
    || fail "relative --worktree: git was handed '$(cat "$work/added" 2>/dev/null)', wanted it under $work/caller ($out)"
rm -f "$work/called" "$work/added"

# --repo-dir cuts the lane from another checkout (a record lane with nife's copy of this script):
# the fetch and the worktree add run in that checkout, the default worktree root is beside it, and
# a checkout with no GitHub origin is refused before git runs. The stub git answers the reads the
# target resolution makes with the real git and records the rest, then fails.
mkdir -p "$work/rec/record"
"$real_git" -C "$work/rec/record" init -q
"$real_git" -C "$work/rec/record" remote add origin git@github.com:acme/record.git
printf '#!/bin/sh\ncase "$*" in *"remote get-url"*|*"--show-toplevel"*|*git-common-dir*) exec "%s" "$@" ;; esac\necho "git $*" >> "%s/called"\ncase "$*" in *"fetch origin") exit 0 ;; esac\nexit 97\n' \
    "$real_git" "$work" > "$work/bin/git"
rm -f "$work/called"
set +e
out=$(sh "$claim" "maintainer/claim-selftest-rd-$$" --new-work --repo-dir "$work/rec/record" 2>&1)
set -e
grep -q "^git -C $work/rec/record worktree add $work/rec/record-worktrees/claim-selftest-rd-$$ " "$work/called" \
    || fail "--repo-dir: worktree add was not cut in the target beside it ($(cat "$work/called" 2>/dev/null) / $out)"
grep -q "^git -C $root " "$work/called" && fail "--repo-dir: git ran in this script's own checkout ($(cat "$work/called"))"
rm -f "$work/called"
# The lane root of another repository ignores $NIFE_WORKTREES (the run above had it set), a
# milestone branch there skips nife's open-pull-request check, and a checkout of this repository
# given by another path is not foreign: that check runs.
mkdir -p "$work/lnk" && ln -s "$root" "$work/lnk/self"
printf '#!/bin/sh\necho "gh $*" >> "%s/called"\nexit 97\n' "$work" > "$work/bin/gh"
sh "$claim" milestone/9999-claim-selftest --new-work --repo-dir "$work/rec/record" >/dev/null 2>&1 || true
grep -q '^gh pr list' "$work/called" 2>/dev/null && fail "--repo-dir: another repository was checked against nife's milestones"
rm -f "$work/called"
sh "$claim" milestone/9999-claim-selftest --new-work --repo-dir "$work/lnk/self" >/dev/null 2>&1 || true
grep -q '^gh pr list' "$work/called" 2>/dev/null || fail "--repo-dir: this repository, by a symlink, was treated as another"
rm -f "$work/called"
# A separate clone of this repository (its own .git, the same origin) is not foreign either: nife's
# milestone check runs for it. A clone with another origin stays foreign (the record run above).
own_url="$("$real_git" -C "$root" remote get-url origin 2>/dev/null || true)"
# Only where this checkout's origin names a GitHub repository (a mirror or a path origin has no
# repository to match against, and such a clone stays foreign).
if [ -n "$own_url" ] && (unset GH_REPO; python3 "$root/helpers/queue_conflicts.py" repository --repo-dir "$root" >/dev/null 2>&1); then
    mkdir -p "$work/sep/clone" && "$real_git" -C "$work/sep/clone" init -q &&
        "$real_git" -C "$work/sep/clone" remote add origin "$own_url"
    sh "$claim" milestone/9999-claim-selftest --new-work --repo-dir "$work/sep/clone" >/dev/null 2>&1 || true
    grep -q '^gh pr list' "$work/called" 2>/dev/null || fail "--repo-dir: a separate clone of this repository was treated as another"
    rm -f "$work/called"
    # The same repository under another spelling of its name (GitHub ignores case) matches too.
    upper_url="$(printf '%s' "$own_url" | sed 's/nifeos/NifeOS/; s/nife\.git/Nife.git/; s/nife$/Nife/')"
    "$real_git" -C "$work/sep/clone" remote set-url origin "$upper_url"
    sh "$claim" milestone/9999-claim-selftest --new-work --repo-dir "$work/sep/clone" >/dev/null 2>&1 || true
    grep -q '^gh pr list' "$work/called" 2>/dev/null || fail "--repo-dir: a clone whose origin differs only in case was treated as another"
    rm -f "$work/called"
fi
# A bare --issue N with --repo-dir asks about the target repository's issue (the stub gh answers
# only that path, so naming nife's would be refused as a different call).
printf '#!/bin/sh\ncase "$*" in\n"api repos/nifeos/nife/git/matching-refs/"*) echo "[]"; exit 0 ;;\n"api -X POST repos/nifeos/nife/git/commits"*) cat >/dev/null; echo '"'"'{"sha":"a"}'"'"'; exit 0 ;;\n"api user --jq .login") echo someone; exit 0 ;;\n"api repos/nifeos/nife") echo '"'"'{"node_id":"R"}'"'"'; exit 0 ;;\n"api repos/acme/record/issues/12") echo '"'"'{"state":"open","assignees":[{"login":"someone"}],"labels":[]}'"'"'; exit 0 ;;\n"api --paginate"*) exit 0 ;;\n"api graphql"*) echo '"'"'{"data":{"repository":{"issue":{"closedByPullRequestsReferences":{"nodes":[]}}}}}'"'"'; exit 0 ;;\nesac\necho "gh $*" >> "%s/called"\nexit 97\n' "$work" > "$work/bin/gh"
"$real_git" -C "$work/rec/record" remote set-url origin git@github.com:acme/record.git
set +e; out=$(GH_REPO=nifeos/nife sh "$claim" "$branch" --new-work --issue 12 --repo-dir "$work/rec/record" 2>&1); set -e
printf '%s' "$out" | grep -q "assigned to @someone" || fail "--repo-dir: a bare --issue was not the target's issue ($out)"
set +e; out=$(sh "$claim" "$branch" --new-work --repo-dir "" 2>&1); [ $? = 2 ] || fail "--repo-dir with an empty value was accepted ($out)"; set -e
"$real_git" -C "$work/rec/record" remote set-url origin https://example.com/github.com/acme/record.git
expect "repo-dir without a GitHub origin" 2 "cannot tell the repository" "$branch" --new-work --repo-dir "$work/rec/record"
expect "repo-dir that is not a checkout" 2 "not a git checkout" "$branch" --new-work --repo-dir "$work/caller"
[ ! -e "$work/called" ] || fail "--repo-dir refusals reached git ($(cat "$work/called"))"
printf '#!/bin/sh\necho "git $*" >> "%s/called"\nexit 97\n' "$work" > "$work/bin/git"

# An issue someone holds is refused before git runs. The stub gh answers the three reads
# helpers/issue_claim.py makes (the issue, assigned to someone; no comments; no pull request) and
# records anything else, such as a claim comment, which must never be posted here.
printf '#!/bin/sh\ncase "$*" in\n"api repos/nifeos/nife/git/matching-refs/"*) echo "[]"; exit 0 ;;\n"api -X POST repos/nifeos/nife/git/commits"*) cat >/dev/null; echo '"'"'{"sha":"a"}'"'"'; exit 0 ;;\n"api user --jq .login") echo someone; exit 0 ;;\n"api repos/nifeos/nife") echo '"'"'{"node_id":"R"}'"'"'; exit 0 ;;\n"api repos/o/r/issues/12") echo '"'"'{"state":"open","assignees":[{"login":"someone"}],"labels":[]}'"'"'; exit 0 ;;\n"api --paginate"*) exit 0 ;;\n"api graphql"*) echo '"'"'{"data":{"repository":{"issue":{"closedByPullRequestsReferences":{"nodes":[]}}}}}'"'"'; exit 0 ;;\nesac\necho "gh $*" >> "%s/called"\nexit 97\n' \
    "$work" > "$work/bin/gh"
printf '#!/bin/sh\necho "git $*" >> "%s/called"\nexit 97\n' "$work" > "$work/bin/git"
expect "issue held by an assignee" 1 "assigned to @someone" "maintainer/claim-selftest-issue-$$" --new-work --issue o/r#12

# --continue takes the handed-off branch from origin, opens nothing, and links the draft the
# claim names. A draft of another repository than the checkout gives the issue back. python3 is a stub here: the claim's own rules
# are helpers/issue_claim.py --selftest's.
rm -f "$work/called"
"$real_git" init -q --bare "$work/o/r.git"
"$real_git" clone -q "$work/o/r.git" "$work/clone" 2>/dev/null
"$real_git" -C "$work/clone" -c user.name=t -c user.email=t@example.com commit -q --allow-empty -m one
"$real_git" -C "$work/clone" push -q origin HEAD:main
"$real_git" -C "$work/clone" -c user.name=t -c user.email=t@example.com commit -q --allow-empty -m two
"$real_git" -C "$work/clone" push -q origin HEAD:lane/handed
handed=$("$real_git" -C "$work/clone" rev-parse HEAD)
mkdir "$work/clone/script" "$work/clone/helpers"
cp "$claim" "$work/clone/script/claim"
cp "$root/helpers/branch-name-check.sh" "$root/helpers/stash-block.sh" "$root/helpers/issue_claim.py" "$work/clone/helpers/"
printf '#!/bin/sh\n' > "$work/clone/helpers/smelter-token"; chmod +x "$work/clone/helpers/smelter-token"
printf '#!/bin/sh\nexec "%s" "$@"\n' "$real_git" > "$work/bin/git"
printf '#!/bin/sh\nshift\necho "$*" >> "%s/steps"\n[ "$1" != claim ] || { echo 55; cat "%s/url"; }\n' "$work" "$work" > "$work/bin/python3"
chmod +x "$work/bin/python3"
printf '#!/bin/sh\necho "gh $*" >> "%s/called"\nexit 97\n' "$work" > "$work/bin/gh"
echo https://github.com/o/r/pull/7 > "$work/url"
sh "$work/clone/script/claim" lane/handed --continue --issue 12 --worktree "$work/continued" >"$work/out" 2>&1 \
    || fail "--continue failed ($(cat "$work/out"))"
[ "$("$real_git" -C "$work/continued" rev-parse HEAD)" = "$handed" ] || fail "--continue is not at the handed-off commit"
[ "$("$real_git" -C "$work/continued" symbolic-ref --short HEAD)" = lane/handed ] || fail "--continue is not on its branch"
[ ! -e "$work/called" ] || fail "--continue reached $(cat "$work/called")"
grep -q -- "claim --issue 12 --branch lane/handed --continue yes" "$work/steps" || fail "--continue did not claim as one"
grep -q "link --issue 12 --comment 55 --pull-request https://github.com/o/r/pull/7" "$work/steps" || fail "--continue did not link the draft"
grep -q drop "$work/steps" && fail "--continue took its claim back"
step_of() { grep -n -- "$1" "$work/steps" | sed -n 1p | cut -d: -f1; }
check_at="$(step_of "owner-check --pull-request https://github.com/o/r/pull/7 --owner $NIFE_CLAIM_OWNER")"
take_at="$(step_of "owner-take --pull-request https://github.com/o/r/pull/7 --owner $NIFE_CLAIM_OWNER")"
link_at="$(step_of "link --issue 12")"
[ -n "$check_at" ] && [ -n "$take_at" ] && [ -n "$link_at" ] && [ "$check_at" -lt "$take_at" ] && [ "$take_at" -lt "$link_at" ] \
    || fail "--continue did not check, take, then link the owner line ($(cat "$work/steps"))"
[ "$("$real_git" -C "$work/continued" config --worktree lane.owner)" = "$NIFE_CLAIM_OWNER" ] \
    || fail "--continue did not record the owner in the worktree"
"$real_git" -C "$work/clone" worktree remove "$work/continued"
echo https://github.com/o/other/pull/7 > "$work/url"; : > "$work/steps"
sh "$work/clone/script/claim" lane/handed --continue --issue 12 --worktree "$work/continued" >"$work/out" 2>&1 \
    && fail "--continue took another repository's draft"
grep -q "drop --issue 12 --comment 55" "$work/steps" || fail "--continue refused and kept the claim"
[ ! -e "$work/continued" ] || fail "--continue refused and left a worktree"
echo https://github.com/o/r/pull/7 > "$work/url"
"$real_git" -C "$work/clone" branch -q -f lane/handed origin/main
sh "$work/clone/script/claim" lane/handed --continue --issue 12 --worktree "$work/continued" >"$work/out" 2>&1 \
    && fail "--continue took a local branch that is behind"
grep -q "not at origin's" "$work/out" || fail "a local branch behind origin: $(cat "$work/out")"
# A helper stopped after it printed both lines: the claim goes back by its id alone.
printf '#!/bin/sh\nshift\necho "$*" >> "%s/steps"\n[ "$1" = claim ] || exit 0\necho 56\necho https://github.com/o/r/pull/7\nexit 130\n' "$work" > "$work/bin/python3"
sh "$work/clone/script/claim" lane/handed --continue --issue 12 --worktree "$work/continued" >/dev/null 2>&1 \
    && fail "--continue passed a stopped claim"
grep -qx "drop --issue 12 --comment 56" "$work/steps" || fail "a stopped --continue did not drop its claim ($(tail -2 "$work/steps"))"
# Another live owner on the draft: the claim is refused, given back, and no worktree is left.
rm -rf "$work/continued"
"$real_git" -C "$work/clone" worktree prune
"$real_git" -C "$work/clone" branch -q -f lane/handed "$handed" 2>/dev/null || true
printf '#!/bin/sh\nshift\necho "$*" >> "%s/steps"\ncase "$1" in claim) echo 55; cat "%s/url" ;; owner-check) exit 1 ;; esac\n' "$work" "$work" > "$work/bin/python3"
: > "$work/steps"
sh "$work/clone/script/claim" lane/handed --continue --issue 12 --worktree "$work/continued" >"$work/out" 2>&1 \
    && fail "--continue went on under another owner"
grep -q "drop --issue 12 --comment 55" "$work/steps" || fail "an owned draft kept the issue claim ($(cat "$work/steps"))"
[ ! -e "$work/continued" ] || fail "an owned draft left a worktree"
# An owner line that cannot be taken: refused, and the issue claim goes back.
printf '#!/bin/sh\nshift\necho "$*" >> "%s/steps"\ncase "$1" in claim) echo 55; cat "%s/url" ;; owner-take) exit 1 ;; esac\n' "$work" "$work" > "$work/bin/python3"
: > "$work/steps"
sh "$work/clone/script/claim" lane/handed --continue --issue 12 --worktree "$work/continued" >"$work/out" 2>&1 \
    && fail "--continue went on without the owner line"
grep -q "removed worktree $work/continued" "$work/out" || fail "the refusal does not say what was removed ($(cat "$work/out"))"
grep -q "could not take the owner line" "$work/out" || fail "no owner-take refusal ($(cat "$work/out"))"
grep -q "drop --issue 12 --comment 55" "$work/steps" || fail "a failed owner-take kept the issue claim ($(cat "$work/steps"))"
# The worktree is gone, from the disk and from git's list; the local branch was there before, so it stays.
[ ! -e "$work/continued" ] || fail "a failed owner-take left the worktree on disk"
"$real_git" -C "$work/clone" worktree list --porcelain | grep -q "continued" && fail "a failed owner-take left the worktree in git's list"
"$real_git" -C "$work/clone" rev-parse --verify --quiet refs/heads/lane/handed >/dev/null \
    || fail "a failed owner-take deleted a branch it did not create"
# A branch this run creates goes with the worktree.
"$real_git" -C "$work/clone" branch -q -D lane/handed
: > "$work/steps"
sh "$work/clone/script/claim" lane/handed --continue --issue 12 --worktree "$work/continued" >"$work/out" 2>&1 \
    && fail "--continue went on without the owner line, branch created"
[ ! -e "$work/continued" ] || fail "a failed owner-take left the worktree on disk, branch created"
"$real_git" -C "$work/clone" worktree list --porcelain | grep -q "continued" && fail "a failed owner-take left the worktree in git's list, branch created"
"$real_git" -C "$work/clone" rev-parse --verify --quiet refs/heads/lane/handed >/dev/null \
    && fail "a failed owner-take left the branch it created"
rm "$work/bin/python3"

# The claim commit is signed with the caller's model, never the tool. gh is the stub, so each run
# fails at the draft after the commit; the commit is what is read.
signed() {
    n=$1 model=$2 agent=$3 opencode=$4 owner=$5 want=$6 hermes=${7:-}
    set +e
    (GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.com GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.com \
        NIFE_CLAIM_MODEL=$model CLAUDECODE=$agent OPENCODE=$opencode OPENCODE_SESSION_ID=${opencode:+ses_selftest} \
        HERMES_SESSION_ID=$hermes NIFE_CLAIM_OWNER=$owner \
        sh "$work/clone/script/claim" "lane/signed-$n" --new-work --worktree "$work/signed-$n" >"$work/out" 2>&1)
    st=$?
    set -e
    # The stub gh fails at the draft, so every case ends nonzero; a run that never reached gh
    # stopped earlier (a rejected push, say) and holds no draft to read. Say which, so a case does
    # not blame the owner line for a run that never got that far.
    [ "$st" -ne 0 ] || fail "signed $n: the claim exited 0; the stub gh fails at the draft ($(cat "$work/out"))"
    [ -e "$work/called" ] || fail "signed $n: the claim stopped before the draft, exit $st ($(cat "$work/out"))"
    "$real_git" -C "$work/signed-$n" log -1 --format=%B > "$work/msg" || fail "signed $n: no claim commit ($(cat "$work/out"))"
    head -1 "$work/msg" | grep -q '^claim: ' || fail "signed $n: HEAD is not the claim commit ($(cat "$work/msg"))"
    grep -q "Claude Code" "$work/msg" && fail "signed $n: the message names the tool ($(cat "$work/msg"))"
    # gh fails at the draft, so the draft's first line is read from the arguments the stub recorded.
    grep -qF "**Lane:** \`lane/signed-$n\` · **Owner:** \`$want\` since " "$work/called" \
        || fail "signed $n: the draft's first line does not name owner $want ($(cat "$work/called"))"
    rm -f "$work/called"
    "$real_git" -C "$work/clone" worktree remove --force "$work/signed-$n"
    "$real_git" -C "$work/clone" branch -D "lane/signed-$n" >/dev/null
    # The case's branch goes from the scratch origin as well, so a case never inherits another's
    # pushed commit: a branch left there refuses the next run on that name as a non-fast-forward,
    # and the case then fails before the draft it means to read.
    "$real_git" -C "$work/clone" push -q origin --delete "lane/signed-$n" >/dev/null 2>&1 || true
}
signed 1 'Claude Opus 5.5' 1 '' "$NIFE_CLAIM_OWNER" "$NIFE_CLAIM_OWNER"
[ "$(grep . "$work/msg" | tail -1)" = "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>" ] || fail "signed 1: wrong trailer ($(cat "$work/msg"))"
signed 2 'GLM 5.3 <noreply@z.ai>' 1 '' "$NIFE_CLAIM_OWNER" "$NIFE_CLAIM_OWNER"
[ "$(grep . "$work/msg" | tail -1)" = "Co-Authored-By: GLM 5.3 <noreply@z.ai>" ] || fail "signed 2: wrong trailer ($(cat "$work/msg"))"
signed 3 '' '' '' '' none
grep -q "Co-Authored-By" "$work/msg" && fail "signed 3: a person's claim has a trailer ($(cat "$work/msg"))"
# opencode derives its owner from the session id its shell sets.
signed 4 'GLM 5.3 <noreply@z.ai>' '' 1 '' "opencode@$host/ses_selftest"
[ "$(grep . "$work/msg" | tail -1)" = "Co-Authored-By: GLM 5.3 <noreply@z.ai>" ] || fail "signed 4: wrong trailer ($(cat "$work/msg"))"
signed 5 'DeepSeek V4.1 Flash' '' 1 '' "opencode@$host/ses_selftest"
[ "$(grep . "$work/msg" | tail -1)" = "Co-Authored-By: DeepSeek V4.1 Flash <noreply@deepseek.com>" ] || fail "signed 5: wrong trailer ($(cat "$work/msg"))"
signed 6 'OpenRouter Free Models Router <noreply@openrouter.ai>' '' 1 '' "opencode@$host/ses_selftest"
[ "$(grep . "$work/msg" | tail -1)" = "Co-Authored-By: OpenRouter Free Models Router <noreply@openrouter.ai>" ] || fail "signed 6: wrong trailer ($(cat "$work/msg"))"
# A Hermes lane passes its fixed per-agent owner, and a session id is the fallback when it names none.
# These take 9 and 10 because the top-level session case below keeps the 7 it has always had: two
# cases on one number share a branch, and the second one's push to the scratch origin is refused.
signed 9 'DeepSeek V4.1 Flash' '' '' "hermes@$host/$hermes_uuid" "hermes@$host/$hermes_uuid" ses_fixed
[ "$(grep . "$work/msg" | tail -1)" = "Co-Authored-By: DeepSeek V4.1 Flash <noreply@deepseek.com>" ] || fail "signed 9: wrong trailer ($(cat "$work/msg"))"
signed 10 'DeepSeek V4.1 Flash' '' '' '' "hermes@$host/ses_hermes" ses_hermes
[ "$(grep . "$work/msg" | tail -1)" = "Co-Authored-By: DeepSeek V4.1 Flash <noreply@deepseek.com>" ] || fail "signed 10: wrong trailer ($(cat "$work/msg"))"
# The opencode launcher supplies the snapshot trailer, whole or by its name alone.
signed 11 'DeepSeek V4.1 Flash 1214 <noreply@deepseek.com>' '' 1 '' "opencode@$host/ses_selftest"
[ "$(grep . "$work/msg" | tail -1)" = "Co-Authored-By: DeepSeek V4.1 Flash 1214 <noreply@deepseek.com>" ] || fail "signed 11: wrong trailer ($(cat "$work/msg"))"
signed 12 'DeepSeek V4.1 Flash 1214' '' 1 '' "opencode@$host/ses_selftest"
[ "$(grep . "$work/msg" | tail -1)" = "Co-Authored-By: DeepSeek V4.1 Flash 1214 <noreply@deepseek.com>" ] || fail "signed 12: wrong trailer ($(cat "$work/msg"))"
# Each Claude 5.6 row, named alone, signs its whole trailer (nife#5181).
signed 13 'Claude Opus 5.6' 1 '' "$NIFE_CLAIM_OWNER" "$NIFE_CLAIM_OWNER"
[ "$(grep . "$work/msg" | tail -1)" = "Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>" ] || fail "signed 13: wrong trailer ($(cat "$work/msg"))"
signed 14 'Claude Sonnet 5.6' 1 '' "$NIFE_CLAIM_OWNER" "$NIFE_CLAIM_OWNER"
[ "$(grep . "$work/msg" | tail -1)" = "Co-Authored-By: Claude Sonnet 5.6 <noreply@anthropic.com>" ] || fail "signed 14: wrong trailer ($(cat "$work/msg"))"
rm -f "$work/called"
# A top-level session's owner string names its session as the id.
signed 7 'Claude Opus 5.5' 1 '' "claude-code@$host/session-0b1c2d3e-4f50-4a6b-8c7d-9e0f1a2b3c4d" "claude-code@$host/session-0b1c2d3e-4f50-4a6b-8c7d-9e0f1a2b3c4d"
[ "$(grep . "$work/msg" | tail -1)" = "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>" ] || fail "signed 7: wrong trailer ($(cat "$work/msg"))"

# A repository whose label set lacks debt-paydown no longer stops the claim (nife#4932): the label
# is asked about before git, and the draft opens without it, with a warning. The cases from here to
# H run a copy of the script in the scratch clone, where a claim can go through. gh is a stub over
# $work/labels and $work/called, `git` on PATH is the real one, and `python3` is real except in H.
cat > "$work/bin/gh" <<'GH_STUB'
#!/bin/sh
work=$(cd "$(dirname "$0")/.." && pwd)
case "$1 $2" in
"label list")
    cat "$work/labels"
    exit 0 ;;
"pr create")
    echo "gh $*" >> "$work/called"
    prev=
    for a in "$@"; do
        if [ "$prev" = --label ] && ! grep -qxF -- "$a" "$work/labels"; then
            echo "could not add label: '$a' not found" >&2
            exit 1
        fi
        prev=$a
    done
    if [ -e "$work/pr-fail" ]; then rm -f "$work/pr-fail"; exit 1; fi
    echo https://github.com/o/r/pull/9
    exit 0 ;;
esac
echo "gh $*" >> "$work/called"
exit 97
GH_STUB
chmod +x "$work/bin/gh"

claim_case() {
    GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.com \
        GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.com \
        sh "$work/clone/script/claim" "$@"
}
drop_case() {
    "$real_git" -C "$work/clone" worktree remove --force "$work/$1" >/dev/null 2>&1 || true
    "$real_git" -C "$work/clone" branch -D "lane/$1" >/dev/null 2>&1 || true
}

# A, a repository with no label: the draft opens without it.
printf 'bug\n' > "$work/labels"
: > "$work/called"
set +e; out=$(claim_case lane/nolabel --debt-paydown --worktree "$work/nolabel" 2>&1); st=$?; set -e
[ "$st" -eq 0 ] || fail "A: a repository without the label exited $st ($out)"
printf '%s' "$out" | grep -q "has no debt-paydown label" || fail "A: no warning about the missing label ($out)"
draft="$(grep '^gh pr create ' "$work/called" 2>/dev/null || true)"
[ -n "$draft" ] || fail "A: no draft was opened ($out)"
printf '%s' "$draft" | grep -q -- '--label' && fail "A: the draft asked for a label ($draft)"
drop_case nolabel

# B, a repository with the label: the draft asks for it.
printf 'debt-paydown\n' > "$work/labels"
: > "$work/called"
set +e; out=$(claim_case lane/withlabel --debt-paydown --worktree "$work/withlabel" 2>&1); st=$?; set -e
[ "$st" -eq 0 ] || fail "B: the claim exited $st ($out)"
printf '%s' "$out" | grep -q "has no debt-paydown label" && fail "B: warned about a label the repository has ($out)"
grep -q -- '--label debt-paydown' "$work/called" || fail "B: the draft did not ask for the label ($(cat "$work/called"))"
drop_case withlabel

# C, the draft failed, run again: the worktree is resumed, with no second claim commit.
printf 'debt-paydown\n' > "$work/labels"
: > "$work/called"
touch "$work/pr-fail"
set +e; out=$(claim_case lane/draftfail --debt-paydown --worktree "$work/draftfail" 2>&1); st=$?; set -e
[ "$st" -ne 0 ] || fail "C: a failed draft exited 0 ($out)"
marker="$("$real_git" -C "$work/draftfail" rev-parse --absolute-git-dir)/nife-claim-pending"
[ "$(cat "$marker" 2>/dev/null)" = lane/draftfail ] || fail "C: no marker naming the branch at $marker"
c_before="$("$real_git" -C "$work/draftfail" rev-parse HEAD)"
set +e; out=$(claim_case lane/draftfail --debt-paydown --worktree "$work/draftfail" 2>&1); st=$?; set -e
[ "$st" -eq 0 ] || fail "C: the second run exited $st ($out)"
printf '%s' "$out" | grep -q "resuming the claim" || fail "C: the second run did not say it resumed ($out)"
[ "$("$real_git" -C "$work/draftfail" rev-parse HEAD)" = "$c_before" ] || fail "C: the second run made another claim commit"
[ "$("$real_git" -C "$work/draftfail" rev-list --count refs/remotes/origin/main..HEAD)" = 1 ] \
    || fail "C: the branch is not one commit beyond origin/main"
[ "$("$real_git" --git-dir "$work/o/r.git" rev-parse refs/heads/lane/draftfail)" = "$c_before" ] \
    || fail "C: origin's branch is not the claim commit"
[ "$(grep -c '^gh pr create ' "$work/called" || true)" = 2 ] || fail "C: drafts opened: $(grep -c '^gh pr create ' "$work/called" || true), wanted 2"
[ ! -e "$marker" ] || fail "C: the marker survived the open draft"
drop_case draftfail

# D, the push failed, run again: the commit it left is pushed, not remade.
printf '#!/bin/sh\nexit 1\n' > "$work/o/r.git/hooks/pre-receive"
chmod +x "$work/o/r.git/hooks/pre-receive"
printf 'debt-paydown\n' > "$work/labels"
: > "$work/called"
set +e; out=$(claim_case lane/pushfail --new-work --worktree "$work/pushfail" 2>&1); st=$?; set -e
[ "$st" -ne 0 ] || fail "D: a refused push exited 0 ($out)"
grep -q '^gh pr create ' "$work/called" && fail "D: a draft was opened after the push failed"
[ "$("$real_git" -C "$work/pushfail" rev-list --count refs/remotes/origin/main..HEAD)" = 1 ] \
    || fail "D: the worktree does not hold one claim commit"
d_before="$("$real_git" -C "$work/pushfail" rev-parse HEAD)"
rm -f "$work/o/r.git/hooks/pre-receive"
set +e; out=$(claim_case lane/pushfail --new-work --worktree "$work/pushfail" 2>&1); st=$?; set -e
[ "$st" -eq 0 ] || fail "D: the second run exited $st ($out)"
[ "$("$real_git" -C "$work/pushfail" rev-parse HEAD)" = "$d_before" ] || fail "D: the second run made another commit"
[ "$("$real_git" -C "$work/pushfail" rev-list --count refs/remotes/origin/main..HEAD)" = 1 ] \
    || fail "D: the branch is not one commit beyond origin/main"
[ "$("$real_git" --git-dir "$work/o/r.git" rev-parse refs/heads/lane/pushfail)" = "$d_before" ] \
    || fail "D: origin's branch is not HEAD"
[ "$(grep -c '^gh pr create ' "$work/called" || true)" = 1 ] || fail "D: drafts opened: $(grep -c '^gh pr create ' "$work/called" || true), wanted 1"
drop_case pushfail

# E, more than a claim commit: refused, and nothing is removed.
touch "$work/pr-fail"
set +e; out=$(claim_case lane/extra --debt-paydown --worktree "$work/extra" 2>&1); st=$?; set -e
[ "$st" -ne 0 ] || fail "E: the first run exited 0 ($out)"
printf 'x\n' > "$work/extra/x"
"$real_git" -C "$work/extra" add x
GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.com GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.com \
    "$real_git" -C "$work/extra" commit -q -m x
e_before="$(grep -c '^gh pr create ' "$work/called" || true)"
set +e; out=$(claim_case lane/extra --debt-paydown --worktree "$work/extra" 2>&1); st=$?; set -e
[ "$st" -eq 1 ] || fail "E: a worktree with work in it exited $st ($out)"
printf '%s' "$out" | grep -q "beyond a claim commit" || fail "E: no refusal naming the extra commits ($out)"
[ "$(grep -c '^gh pr create ' "$work/called" || true)" = "$e_before" ] || fail "E: a draft was opened"
[ -e "$work/extra" ] || fail "E: the worktree was removed"
[ "$("$real_git" -C "$work/extra" rev-list --count refs/remotes/origin/main..HEAD)" = 2 ] || fail "E: the commits were removed"
drop_case extra

# F, one commit that is not the claim's: the subject check refuses it.
"$real_git" -C "$work/clone" worktree add -q "$work/other" -b lane/other origin/main
printf 'y\n' > "$work/other/y"
"$real_git" -C "$work/other" add y
GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.com GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.com \
    "$real_git" -C "$work/other" commit -q -m y
f_marker="$("$real_git" -C "$work/other" rev-parse --absolute-git-dir)/nife-claim-pending"
printf 'lane/other\n' > "$f_marker"
f_before="$(grep -c '^gh pr create ' "$work/called" || true)"
set +e; out=$(claim_case lane/other --new-work --worktree "$work/other" 2>&1); st=$?; set -e
[ "$st" -eq 1 ] || fail "F: a marker over another commit exited $st ($out)"
printf '%s' "$out" | grep -q "not this claim's empty commit" || fail "F: no refusal naming the commit ($out)"
[ "$(grep -c '^gh pr create ' "$work/called" || true)" = "$f_before" ] || fail "F: a draft was opened"
drop_case other

# G, what is refused as before: a dirty worktree, a worktree with no marker, and another branch's.
touch "$work/pr-fail"
set +e; out=$(claim_case lane/dirty --debt-paydown --worktree "$work/dirty" 2>&1); st=$?; set -e
[ "$st" -ne 0 ] || fail "G: the first run exited 0 ($out)"
printf 'z\n' > "$work/dirty/z"
set +e; out=$(claim_case lane/dirty --debt-paydown --worktree "$work/dirty" 2>&1); st=$?; set -e
[ "$st" -eq 1 ] || fail "G: a dirty worktree exited $st ($out)"
printf '%s' "$out" | grep -q "uncommitted changes" || fail "G: no refusal for uncommitted changes ($out)"
set +e; out=$(claim_case lane/nomark --new-work --no-claim --worktree "$work/nomark" 2>&1); st=$?; set -e
[ "$st" -eq 0 ] || fail "G: --no-claim exited $st ($out)"
set +e; out=$(claim_case lane/nomark --new-work --worktree "$work/nomark" 2>&1); st=$?; set -e
[ "$st" -eq 1 ] || fail "G: a worktree with no marker exited $st ($out)"
printf '%s' "$out" | grep -q "already exists" || fail "G: no refusal for a worktree with no marker ($out)"
set +e; out=$(claim_case lane/notdirty --new-work --worktree "$work/dirty" 2>&1); st=$?; set -e
[ "$st" -eq 1 ] || fail "G: another branch's worktree exited $st ($out)"
printf '%s' "$out" | grep -q "already exists" || fail "G: no refusal for another branch's worktree ($out)"
drop_case dirty
drop_case nomark

# H, with an issue, run again: the claim goes back on the first run, and the resumed one links the
# draft. python3 is a stub that records each helper step and answers 55 for a claim.
printf '#!/bin/sh\nshift\necho "$*" >> "%s/steps"\n[ "$1" != claim ] || echo 55\n' "$work" > "$work/bin/python3"
chmod +x "$work/bin/python3"
: > "$work/steps"
touch "$work/pr-fail"
printf 'debt-paydown\n' > "$work/labels"
set +e; out=$(claim_case lane/issued --debt-paydown --issue 12 --worktree "$work/issued" 2>&1); st=$?; set -e
[ "$st" -ne 0 ] || fail "H: a failed draft exited 0 ($out)"
grep -qx "drop --issue 12 --comment 55" "$work/steps" || fail "H: the issue claim was not given back ($(cat "$work/steps"))"
set +e; out=$(claim_case lane/issued --debt-paydown --issue 12 --worktree "$work/issued" 2>&1); st=$?; set -e
[ "$st" -eq 0 ] || fail "H: the second run exited $st ($out)"
[ "$(grep -c '^claim --issue 12 --branch lane/issued' "$work/steps" || true)" = 2 ] \
    || fail "H: the issue was not claimed twice ($(cat "$work/steps"))"
[ "$(grep -c '^link --issue 12 --comment 55 --pull-request https://github.com/o/r/pull/9$' "$work/steps" || true)" = 1 ] \
    || fail "H: the draft was not linked ($(cat "$work/steps"))"
rm -f "$work/bin/python3"
drop_case issued

# I and J, the closing line is qualified only when the issue lives in another repository than the
# draft (nife#5037): GitHub closes a same-repository issue from `#N`, and reads owner/repo#N as a
# link to another repository that closes nothing. The stub git answers each target's origin as a
# GitHub URL while its fetch and push stay on a local bare repository, so the draft is opened and
# recorded by the stub gh above.
printf 'debt-paydown\n' > "$work/labels"
real_python3=$(command -v python3)
cp "$root/helpers/queue_conflicts.py" "$work/clone/helpers/"
"$real_git" init -q --bare "$work/x/y.git"
"$real_git" -C "$work/clone" push -q "$work/x/y.git" origin/main:refs/heads/main
"$real_git" clone -q "$work/o/r.git" "$work/same"
"$real_git" clone -q "$work/x/y.git" "$work/other"
printf '#!/bin/sh\ncase "$*" in\n"-C %s remote get-url origin") echo git@github.com:o/r.git ;;\n"-C %s remote get-url origin") echo git@github.com:x/y.git ;;\n*) exec "%s" "$@" ;;\nesac\n' \
    "$work/same" "$work/other" "$real_git" > "$work/bin/git"
chmod +x "$work/bin/git"
printf '#!/bin/sh\ncase "$1" in\n*issue_claim.py) shift; echo "$*" >> "%s/steps"; [ "$1" != claim ] || echo 55 ;;\n*) exec "%s" "$@" ;;\nesac\n' \
    "$work" "$real_python3" > "$work/bin/python3"
chmod +x "$work/bin/python3"
: > "$work/called"
set +e; out=$(claim_case lane/same-repo --debt-paydown --issue 12 --repo-dir "$work/same" --worktree "$work/same-lane" 2>&1); st=$?; set -e
[ "$st" -eq 0 ] || fail "I: a claim of the target's own issue exited $st ($out)"
draft="$(cat "$work/called" 2>/dev/null || true)"
[ -n "$draft" ] || fail "I: no draft was opened ($out)"
printf '%s' "$draft" | grep -q -- '--repo o/r ' || fail "I: the draft was not opened in the issue's repository ($draft)"
[ "$(printf '%s\n' "$draft" | tail -1)" = "Closes #12" ] \
    || fail "I: the draft's last line is '$(printf '%s\n' "$draft" | tail -1)', wanted 'Closes #12' ($draft)"
"$real_git" -C "$work/same" worktree remove --force "$work/same-lane" >/dev/null 2>&1 || true
"$real_git" -C "$work/same" branch -D lane/same-repo >/dev/null 2>&1 || true
: > "$work/called"
set +e; out=$(claim_case lane/other-repo --debt-paydown --issue o/r#12 --repo-dir "$work/other" --worktree "$work/other-lane" 2>&1); st=$?; set -e
[ "$st" -eq 0 ] || fail "J: a claim of another repository's issue exited $st ($out)"
draft="$(cat "$work/called" 2>/dev/null || true)"
[ -n "$draft" ] || fail "J: no draft was opened ($out)"
printf '%s' "$draft" | grep -q -- '--repo x/y ' || fail "J: the draft was not opened in the target repository ($draft)"
[ "$(printf '%s\n' "$draft" | tail -1)" = "Closes o/r#12" ] \
    || fail "J: the draft's last line is '$(printf '%s\n' "$draft" | tail -1)', wanted 'Closes o/r#12' ($draft)"
"$real_git" -C "$work/other" worktree remove --force "$work/other-lane" >/dev/null 2>&1 || true
"$real_git" -C "$work/other" branch -D lane/other-repo >/dev/null 2>&1 || true
rm -f "$work/bin/python3"

printf '#!/bin/sh\necho "gh $*" >> "%s/called"\nexit 97\n' "$work" > "$work/bin/gh"
chmod +x "$work/bin/gh"
rm -f "$work/called" "$work/labels" "$work/pr-fail"

# A copy of this script in another repository (record carries one, byte for byte) names its lane
# root for its own checkout, with no flag, and a bare --issue N asks about that checkout's origin
# whatever directory the script runs from.
mkdir -p "$work/copy/record"
"$real_git" -C "$work/copy/record" init -q
"$real_git" -C "$work/copy/record" remote add origin git@github.com:acme/record.git
ln -s "$root/script" "$work/copy/record/script"
ln -s "$root/helpers" "$work/copy/record/helpers"
printf '#!/bin/sh\ncase "$*" in *"remote get-url"*|*"--show-toplevel"*|*git-common-dir*) exec "%s" "$@" ;; esac\necho "git $*" >> "%s/called"\ncase "$*" in *"fetch origin") exit 0 ;; esac\nexit 97\n' \
    "$real_git" "$work" > "$work/bin/git"
rm -f "$work/called"
set +e
out=$(unset NIFE_WORKTREES; cd "$work" && sh "$work/copy/record/script/claim" "maintainer/claim-selftest-cp-$$" --new-work 2>&1)
set -e
grep -q "worktree add $work/copy/record-worktrees/claim-selftest-cp-$$ " "$work/called" \
    || fail "a copy in record: the lane root was not record-worktrees ($(cat "$work/called" 2>/dev/null) / $out)"
rm -f "$work/called"
printf '#!/bin/sh\ncase "$*" in\n"api repos/nifeos/nife/git/matching-refs/"*) echo "[]"; exit 0 ;;\n"api -X POST repos/nifeos/nife/git/commits"*) cat >/dev/null; echo '"'"'{"sha":"a"}'"'"'; exit 0 ;;\n"api user --jq .login") echo someone; exit 0 ;;\n"api repos/nifeos/nife") echo '"'"'{"node_id":"R"}'"'"'; exit 0 ;;\n"api repos/acme/record/issues/12") echo '"'"'{"state":"open","assignees":[{"login":"someone"}],"labels":[]}'"'"'; exit 0 ;;\n"api --paginate"*) exit 0 ;;\n"api graphql"*) echo '"'"'{"data":{"repository":{"issue":{"closedByPullRequestsReferences":{"nodes":[]}}}}}'"'"'; exit 0 ;;\nesac\necho "gh $*" >> "%s/called"\nexit 97\n' "$work" > "$work/bin/gh"
set +e
out=$(unset NIFE_WORKTREES GH_REPO; cd "$work" && sh "$work/copy/record/script/claim" "maintainer/claim-selftest-ci-$$" --new-work --issue 12 2>&1)
set -e
printf '%s' "$out" | grep -q "assigned to @someone" || fail "a copy in record: a bare --issue was not its own repository's issue ($out)"
rm -f "$work/called"

"$real_git" -C "$root" rev-parse --verify --quiet "refs/heads/$branch" >/dev/null \
    && fail "a refused claim created branch $branch"
[ ! -e "$NIFE_WORKTREES" ] || fail "a refused claim created $NIFE_WORKTREES"
echo "claim-selftest: ok"
