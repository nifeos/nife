#!/bin/sh
#
# helpers/push-requeue-selftest.sh: `script/push --requeue` and helpers/arm.sh against a stub `gh` and
# a stub `git` on PATH. No network, no real repository (lane/push-requeue, 2026-11-04 UTC).
#
# The stub `gh` keeps one pull request's state in files: queued, auto-merge, labels, draft. Its
# `dequeuePullRequest` clears `queued`; its `pr merge` sets `queued` (a CLEAN pull request enqueues
# directly, so `autoMergeRequest` stays null) unless STUB_MERGE_NOOP is set, which makes the re-arm a
# no-op and is the falsification: with it set, the re-arm cases must fail. Every call is logged to
# $tmp/log so the order (dequeue, push, merge) can be asserted. The head is always `h1`. Its `lint`
# check runs come from $tmp/lint (default: one passed run). The queue removals come from $tmp/removals,
# the GraphQL reply that helpers/arm.sh's own `--jq` filter then reads, so a case proves which removal
# it picks. `runs` is the group's merge-group runs, `jobs` the jobs of run 7, and `joblog-<id>` a
# job's log.

here="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
root="$(dirname "$here")"
me="$(basename "$0")"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/push-requeue-selftest.XXXXXX")" || exit 1
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin"

cat >"$tmp/bin/gh" <<'STUB'
#!/bin/sh
d="$STUB_DIR"
echo "gh $*" >>"$d/log"
get() { cat "$d/$1" 2>/dev/null; }
pr() {
	jq -n --arg q "$(get queued)" --arg a "$(get auto)" --arg dr "$(get draft)" --arg labels "$(get labels)" --arg body "$(get body)" --arg merged "$(get merged)" '
		{number: 42, id: "PR_42", state: (if $merged == "true" then "MERGED" else "OPEN" end),
		 mergeCommit: (if $merged == "true" then {oid: "abc1234def"} else null end), isDraft: ($dr == "true"), headRefOid: "h1",
		 mergeQueueEntry: (if $q == "true" then {state: "QUEUED"} else null end),
		 autoMergeRequest: (if $a == "true" then {enabledAt: "x"} else null end),
		 labels: {nodes: ($labels | split(" ") | map(select(. != "") | {name: .}))},
		 body: $body, baseRepository: {nameWithOwner: "nifeos/nife"}}'
}
case "$*" in
*dequeuePullRequest*) echo false >"$d/queued" ;;
*check-runs*)
	[ -z "$STUB_CHECKS_FAIL" ] || exit 1
	case "$*" in */commits/h1/*) ;; *) echo "stub gh: check runs asked for another head: $*" >&2; exit 1 ;; esac
	get lint || echo '[{"id":1,"status":"completed","conclusion":"success"}]'
	;;
"api repos/"*"/actions/runs?head_sha=g1"*) get runs || echo '{"workflow_runs":[{"id":7,"conclusion":"failure"},{"id":8,"conclusion":"success"}]}' ;;
"api repos/"*"/actions/runs/7/jobs"*)
	f=.; prev=; for a in "$@"; do [ "$prev" = --jq ] && f=$a; prev=$a; done
	get jobs | jq -r "$f" ;;
"api repos/"*"/actions/jobs/"*"/logs"*)
	# A job's log: $d/joblog-<job_id>. With STUB_OLD_GH set, the stub refuses --allow-escape-sequences
	# as a gh older than the flag does.
	case "$*" in *--allow-escape-sequences*) [ -z "$STUB_OLD_GH" ] || { echo "unknown flag: --allow-escape-sequences" >&2; exit 1; } ;; esac
	id="$(printf '%s' "$2" | sed -n 's#.*/actions/jobs/\([0-9][0-9]*\)/logs$#\1#p')"
	get "joblog-$id" ;;
"api repos/"*"/actions/workflows/"*)
	# A workflow's runs at a head: $d/workflow-runs-<workflow_id> holds the JSON; absent exits 1.
	id="$(printf '%s' "$2" | sed -n 's#.*/actions/workflows/\([0-9][0-9]*\)/runs.*#\1#p')"
	[ -n "$id" ] && [ -e "$d/workflow-runs-$id" ] || exit 1
	f=.; prev=; for a in "$@"; do [ "$prev" = --jq ] && f=$a; prev=$a; done
	jq -r "$f" <"$d/workflow-runs-$id" ;;
"api repos/"*"/actions/runs/"*)
	# One workflow run: $d/run-<run_id> holds the JSON; absent exits 1.
	id="$(printf '%s' "$2" | sed -n 's#.*/actions/runs/\([0-9][0-9]*\)$#\1#p')"
	[ -n "$id" ] && [ -e "$d/run-$id" ] || exit 1
	f=.; prev=; for a in "$@"; do [ "$prev" = --jq ] && f=$a; prev=$a; done
	jq -r "$f" <"$d/run-$id" ;;
*timelineItems*)
	f=.; prev=; for a in "$@"; do [ "$prev" = --jq ] && f=$a; prev=$a; done
	# GitHub returns only the newest `last:N` removals, so the stub does too.
	n="$(printf '%s' "$*" | sed -n 's/.*timelineItems(last:\([0-9]*\).*/\1/p')"
	{ get removals || echo '{"data":{"repository":{"pullRequest":{"timelineItems":{"nodes":[]}}}}}'; } |
		jq --argjson n "${n:-100}" '.data.repository.pullRequest.timelineItems.nodes |= .[-$n:]' | jq -r "$f" ;;
"api repos/"*"/issues/"*) # a Held on target: $d/issue-<owner>-<repo>-<n> holds its JSON
	t="${2#repos/}"; f="$d/issue-$(printf '%s' "$t" | sed 's#/issues/#-#; s#/#-#g')"
	[ -e "$f" ] || exit 1
	jq -r "$4" <"$f" ;;
"api graphql"*)
	[ -z "$STUB_GRAPHQL_FAIL" ] || exit 1
	if [ -e "$d/noPR" ]; then
		echo '{"data":{"repository":{"pullRequest":null,"pullRequests":{"nodes":[]}}}}'
	else
		jq -n --argjson p "$(pr)" '{data:{repository:{pullRequest:$p,pullRequests:{nodes:[$p]}}}}'
	fi
	;;
"pr merge"*) if [ -n "$STUB_MERGE_IMMEDIATE" ]; then echo true >"$d/merged"; else [ -n "$STUB_MERGE_NOOP" ] || echo true >"$d/queued"; fi ;;
"pr comment"*) [ -z "$STUB_COMMENT_FAIL" ] || exit 1 ;;
*) echo "stub gh: unexpected: $*" >&2; exit 1 ;;
esac
STUB

cat >"$tmp/bin/git" <<'STUB'
#!/bin/sh
d="$STUB_DIR"
case "$1" in
symbolic-ref) echo lane/x ;;
rev-parse)
	case "$*" in
	*--show-toplevel*) echo "$d" ;;
	*--git-path*) echo "$d/hook" ;;
	*) echo aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa ;;
	esac
	;;
--exec-path) echo "$d/bin" ;;
remote)
	case "$*" in
	"remote get-url origin") echo "${STUB_ORIGIN:-git@github.com:nifeos/nife.git}" ;;
	*) echo "$d/origin" ;;
	esac
	;;
config) exit 1 ;;
push) echo "git $*" >>"$d/log" ;;
ls-remote) printf '%s\trefs/heads/lane/x\n' "${STUB_REMOTE:-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa}" ;;
*) echo "stub git: unexpected: $*" >&2; exit 1 ;;
esac
STUB
chmod +x "$tmp/bin/gh" "$tmp/bin/git"

# helpers/arm.sh runs script/queue-conflicts. Every case but 10 replaces it with one that finds
# nothing, so no case reaches the network; case 10 runs the real check against a local fixture.
printf '#!/bin/sh\nexit 0\n' >"$tmp/check-clean"
printf '#!/bin/sh\necho "queue-conflicts: could not read the queue (offline); nothing was checked."\nexit 2\n' >"$tmp/check-unknown"
chmod +x "$tmp/check-clean" "$tmp/check-unknown"
ARM_QUEUE_CHECK="$tmp/check-clean"
export ARM_QUEUE_CHECK
# The lint over the queue (script/preflight-queue --arm-check) is stubbed the same way: green unless a
# case says otherwise. helpers/preflight-arm-check-selftest.sh runs the real one against a fixture.
printf '#!/bin/sh\necho "arm-check $*" >>"$STUB_DIR/log"\nexit 0\n' >"$tmp/lint-green"
printf '#!/bin/sh\necho "arm-check $*" >>"$STUB_DIR/log"\necho "#$1 makes lint red: the prose ratchet"\nexit 1\n' >"$tmp/lint-red"
printf '#!/bin/sh\necho "could not tell: the lint could not be run"\nexit 2\n' >"$tmp/lint-unknown"
printf '#!/bin/sh\nexit 127\n' >"$tmp/lint-missing"
printf '#!/bin/sh\necho "preflight-queue --arm-check: could not tell: lint was killed by SIGTERM (exit 143)"\nexit 4\n' >"$tmp/lint-killed"
printf '#!/bin/sh\necho "preflight-queue --arm-check: the stack is red without #$1 too, in: a section"\nexit 3\n' >"$tmp/lint-redstack"
printf '#!/bin/sh\necho "preflight-queue --arm-check: does not apply: this repository has no script/lint to run over the queue"\nexit 0\n' >"$tmp/lint-na"
chmod +x "$tmp/lint-killed" "$tmp/lint-na" "$tmp/lint-green" "$tmp/lint-red" "$tmp/lint-unknown" "$tmp/lint-missing" "$tmp/lint-redstack"
ARM_STACK_LINT="$tmp/lint-green"
export ARM_STACK_LINT

fail=0
# run <name> <want: 0|nonzero> <fragment of output or ''> -- args...   state comes from the caller
# A case's stub settings go after `--` through env(1), never as `NAME=value run ...`, because bash
# 3.2's sh (macOS) keeps an assignment made before a function call after the function returns, and
# the setting then leaks into every later case.
run() {
	name="$1"; want="$2"; frag="$3"; shift 4
	out="$(PATH="$tmp/bin:$PATH" STUB_DIR="$tmp" ARM_VERIFY_SLEEP=0 ARM_VERIFY_TRIES=2 NIFE_SKIP_QUEUE_CHECK=1 "$@" 2>&1)"
	got=$?
	if { [ "$want" = 0 ] && [ "$got" != 0 ]; } || { [ "$want" != 0 ] && [ "$got" = 0 ]; }; then
		echo "$me: $name: exit $got (want $want): $out" >&2; fail=1; return
	fi
	if [ -n "$frag" ] && ! printf '%s' "$out" | grep -qF -- "$frag"; then
		echo "$me: $name: output lacks '$frag': $out" >&2; fail=1
	fi
}
state() { # queued auto labels draft
	rm -f "$tmp/log" "$tmp/noPR"
	printf '%s\n' "$1" >"$tmp/queued"; printf '%s\n' "$2" >"$tmp/auto"
	printf '%s\n' "$3" >"$tmp/labels"; printf '%s\n' "$4" >"$tmp/draft"
	rm -f "$tmp/merged" "$tmp/lint" "$tmp/removals" "$tmp/body" "$tmp"/issue-* "$tmp"/run-* "$tmp"/workflow-runs-*
}
logged() { grep -qF -- "$1" "$tmp/log" 2>/dev/null; }
check() { # name command-that-must-succeed
	name="$1"; shift
	"$@" || { echo "$me: $name" >&2; fail=1; }
}
STUB_MERGE_IMMEDIATE='' STUB_MERGE_NOOP='' STUB_GRAPHQL_FAIL='' STUB_COMMENT_FAIL='' STUB_CHECKS_FAIL=''
export STUB_MERGE_IMMEDIATE STUB_MERGE_NOOP STUB_GRAPHQL_FAIL STUB_COMMENT_FAIL STUB_CHECKS_FAIL
unset STUB_REMOTE

# 1. A queued pull request: dequeue, push, arm, in that order, and armed at the end.
state true false "ci" false
run "queued: --requeue re-arms" 0 "armed" -- "$root/script/push" --requeue
check "queued: dequeue, then push, then merge" awk '/dequeuePullRequest/{d=NR} /git push/{p=NR} /pr merge/{m=NR} END{exit !(d && d<p && p<m)}' "$tmp/log"
check "queued: pushed" logged "git push origin HEAD:refs/heads/lane/x"
check "queued: armed again" logged "pr merge 42 --auto --merge"
check "queued: ends queued" test "$(cat "$tmp/queued")" = true

# 1b. A pre-push hook runs before the dequeue, with the queued-branch refusal waived for that run
# alone (the pull request is still queued), so a failing check leaves it in the queue.
printf '#!/bin/sh\ncat >/dev/null\necho "hook queued-waived=$NIFE_PUSH_QUEUED" >>"%s/log"\n[ ! -e "%s/refuse" ]\n' "$tmp" "$tmp" >"$tmp/hook"
chmod +x "$tmp/hook"
state true false "ci" false
run "hook: --requeue re-arms" 0 "armed" -- "$root/script/push" --requeue
check "hook: hook, then dequeue, then push" awk '/^hook /{h=NR} /dequeuePullRequest/{d=NR} /git push/{p=NR} END{exit !(h && h<d && d<p)}' "$tmp/log"
check "hook: queued refusal waived for the early run" logged "hook queued-waived=1"
state true false "ci" false
: >"$tmp/refuse"
run "hook refuses: nothing dequeued" nonzero "NOT PUSHED" -- "$root/script/push" --requeue
check "hook refuses: no dequeue, no push" sh -c "! grep -q -e dequeuePullRequest -e 'git push' '$tmp/log'"
check "hook refuses: still queued" test "$(cat "$tmp/queued")" = true
rm -f "$tmp/hook" "$tmp/refuse"

# 2. Falsification: the re-arm step is a no-op, so the lane must hear it was NOT armed.
state true false "" false
run "no-op re-arm fails loudly" nonzero "NOT ARMED" -- env STUB_MERGE_NOOP=1 "$root/script/push" --requeue

# 3. Every hold refuses, names the label, and never calls merge.
for hold in needs-architect held-by-lane held-for-red-trunk; do
	state true false "ci $hold" false
	run "hold $hold refuses" nonzero "$hold" -- "$root/script/push" --requeue
	check "hold $hold: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
done

# 4. Auto-merge on, not queued: re-armed. Not armed at all: stays unarmed.
state false true "" false
run "auto-merge on is kept armed" 0 "already armed" -- "$root/script/push" --requeue
state false false "" false
run "unarmed stays unarmed" 0 "stays unarmed" -- "$root/script/push" --requeue
check "unarmed: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"

# 5. The push does not land: no re-arm, and the lane is told.
state true false "" false
run "unlanded push does not re-arm" nonzero "NOT armed" -- env STUB_REMOTE=bbbb "$root/script/push" --requeue
check "unlanded: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"

# 6. Without the flag nothing touches the pull request.
state true false "" false
run "no flag, no dequeue" 0 "" -- "$root/script/push"
check "no flag: gh never called" sh -c "! grep -q '^gh' '$tmp/log'"

# 6b. GitHub cannot be asked: --requeue pushes nothing and says so.
state true false "" false
run "unreadable state stops before the push" nonzero "nothing was pushed" -- env STUB_GRAPHQL_FAIL=1 "$root/script/push" --requeue
check "unreadable: no push" sh -c "! grep -q 'git push' '$tmp/log'"

# 7. No pull request for the branch.
state false false "" false
: >"$tmp/noPR"
run "no pull request" 0 "no open pull request" -- "$root/script/push" --requeue

# 8. arm.sh alone: a draft is refused, an armed one is left alone.
state false false "" true
run "draft refused" nonzero "draft" -- "$root/helpers/arm.sh" 42
state true false "" false
run "already armed" 0 "already armed" -- "$root/helpers/arm.sh" 42
run "bad argument" nonzero "usage" -- "$root/helpers/arm.sh" nope

# 8b. The repository is the current checkout's origin, or the one -R names, and every call and the
# conflict check carry it. A checkout of another repository (nifeos/record) must never read nife's
# pull request of the same number, which armed it without its conflict check.
printf '#!/bin/sh\necho "check $*" >>"$STUB_DIR/log"\nenv | grep "^GH_REPO=" >>"$STUB_DIR/log"\nexit 0\n' >"$tmp/check-log"
chmod +x "$tmp/check-log"
state false false "" false
run "origin ssh url" 0 "armed" -- env STUB_ORIGIN=git@github.com:nifeos/record.git ARM_QUEUE_CHECK="$tmp/check-log" "$root/helpers/arm.sh" 42
check "origin ssh: check told the repository" logged "check --pr 42 --repo nifeos/record"
check "origin ssh: gh told the repository" logged "GH_REPO=nifeos/record"
state false false "" false
run "origin https url" 0 "armed" -- env STUB_ORIGIN=https://github.com/nifeos/record.git ARM_QUEUE_CHECK="$tmp/check-log" "$root/helpers/arm.sh" 42
check "origin https: check told the repository" logged "check --pr 42 --repo nifeos/record"
state false false "" false
run "origin ssh:// url" 0 "armed" -- env STUB_ORIGIN=ssh://git@github.com/nifeos/record.git ARM_QUEUE_CHECK="$tmp/check-log" "$root/helpers/arm.sh" 42
check "origin ssh://: check told the repository" logged "check --pr 42 --repo nifeos/record"
state false false "" false
run "origin https with a user and a trailing slash" 0 "armed" -- env STUB_ORIGIN=https://tok@github.com/nifeos/record.git/ ARM_QUEUE_CHECK="$tmp/check-log" "$root/helpers/arm.sh" 42
check "origin https user: check told the repository" logged "check --pr 42 --repo nifeos/record"
state false false "" false
run "origin on another host is refused" nonzero "could not tell which GitHub repository" -- env STUB_ORIGIN=git@gitlab.com:nifeos/record.git ARM_QUEUE_CHECK="$tmp/check-log" "$root/helpers/arm.sh" 42
state false false "" false
run "an exported GH_REPO does not override origin" 0 "armed" -- env GH_REPO=someone/else STUB_ORIGIN=git@github.com:nifeos/record.git ARM_QUEUE_CHECK="$tmp/check-log" "$root/helpers/arm.sh" 42
check "exported GH_REPO: check told origin's repository" logged "check --pr 42 --repo nifeos/record"
state false false "" false
run "-R wins over origin" 0 "armed" -- env STUB_ORIGIN=git@github.com:nifeos/nife.git ARM_QUEUE_CHECK="$tmp/check-log" "$root/helpers/arm.sh" -R nifeos/record 42
check "-R: check told the repository" logged "check --pr 42 --repo nifeos/record"
state false false "" false
run "origin that is not GitHub is refused" nonzero "Pass -R" -- env STUB_ORIGIN=/srv/git/x.git ARM_QUEUE_CHECK="$tmp/check-log" "$root/helpers/arm.sh" 42
check "no repository: merge never called" sh -c "! grep -qs 'pr merge' '$tmp/log'"
run "bad -R" nonzero "owner>/<repo" -- "$root/helpers/arm.sh" 42 -R nonsense

# 9. The holds are one definition: the drain sources hold-labels.sh and the jq list agrees.
check "merge-drain sources the hold labels" grep -q 'hold-labels.sh' "$root/helpers/merge-drain.sh"
check "merge-drain no longer defines them" sh -c "! grep -q '^HELD_LABEL=' '$root/helpers/merge-drain.sh'"
. "$here/hold-labels.sh"
want="[\"$HELD_LABEL\", \"$LANE_HELD_LABEL\", \"$RED_TRUNK_LABEL\"]"
got="$(sed -n 's/^def nm_held: \(.*\);$/\1/p' "$here/needs-orchestrator.jq")"
check "needs-orchestrator.jq nm_held is $want" test "$got" = "$want"

# 10. arm.sh refuses a pull request that conflicts with an entry ahead, milestone 1054 (an entry
# that conflicts with the queue is caught before it). The check is the real script/queue-conflicts,
# run with the real git against a local fixture: a bare origin with
# `main`, entry #7 ahead in the queue that rewrites line 2 of `shared`, a pull request head that
# rewrites the same line (conflict) and one that changes another file (clean). The wrapper takes
# the head from FIXTURE_HEAD and ignores the arguments arm.sh passes, since the fixture is not on
# GitHub.
fx="$tmp/fixture"
fxgit() { GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.invalid \
	GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.invalid git -C "$fx/work" "$@" >/dev/null 2>&1; }
fxcommit() { # branch file text -> prints the commit, pushed to the fixture origin as that branch
	fxgit checkout -q -B "$1" "$fxbase" && printf '%s' "$3" >"$fx/work/$2" && fxgit add -A &&
		fxgit commit -q -m "$1" && fxgit push -q origin "$1:refs/heads/$1" &&
		git -C "$fx/work" rev-parse HEAD
}
fxok=0
if mkdir -p "$fx" && git init -q --bare -b main "$fx/origin.git" >/dev/null 2>&1 &&
	git init -q -b main "$fx/work" >/dev/null 2>&1 &&
	printf 'one\ntwo\nthree\n' >"$fx/work/shared" && printf 'x\n' >"$fx/work/other" &&
	fxgit add -A && fxgit commit -q -m base && fxgit remote add origin "$fx/origin.git" &&
	fxgit push -q origin main && fxbase="$(git -C "$fx/work" rev-parse HEAD)" &&
	ahead="$(fxcommit ahead shared 'one
ahead
three
')" && conflicting="$(fxcommit mine shared 'one
mine
three
')" && clean="$(fxcommit clean other 'y
')"; then
	jq -n --arg h "$ahead" '{data:{repository:{mergeQueue:{entries:{nodes:[{position:1,state:"QUEUED",pullRequest:{number:7,headRefOid:$h}}]}}}}}' >"$fx/queue.json" && fxok=1
fi
if [ "$fxok" = 1 ]; then
	cat >"$tmp/check-fixture" <<CHECK
#!/bin/sh
cd "$fx/work" && PATH="$PATH" exec "$root/script/queue-conflicts" --pr 42 --head "\$FIXTURE_HEAD" \\
	--entries-json "$fx/queue.json" --remote "$fx/origin.git" --repo-dir "$fx/work/.git"
CHECK
	chmod +x "$tmp/check-fixture"
	state false false "" false
	run "conflict refused" nonzero "NOT ARMED" -- env FIXTURE_HEAD="$conflicting" ARM_QUEUE_CHECK="$tmp/check-fixture" "$root/helpers/arm.sh" 42
	check "conflict: names the file" sh -c "printf '%s' \"\$1\" | grep -q 'shared  (changed by #7)'" _ "$out"
	check "conflict: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
	check "conflict: still unarmed" test "$(cat "$tmp/queued")" = false
	state false false "" false
	run "clean passes" 0 "armed" -- env FIXTURE_HEAD="$clean" ARM_QUEUE_CHECK="$tmp/check-fixture" "$root/helpers/arm.sh" 42
	check "clean: merge called" logged "pr merge 42 --auto --merge"
	state false false "" false
	run "override arms" 0 "armed" -- env FIXTURE_HEAD="$conflicting" ARM_QUEUE_CHECK="$tmp/check-fixture" "$root/helpers/arm.sh" 42 --despite-conflict "entry 7 is being dequeued"
	check "override: reason commented, then merge" awk '/pr comment 42/{c=NR} /entry 7 is being dequeued/{w=NR} /pr merge 42/{m=NR} END{exit !(c && w && c<m)}' "$tmp/log"
	check "override: ends queued" test "$(cat "$tmp/queued")" = true
	state false false "" false
	run "override, comment fails" nonzero "could not post" -- env FIXTURE_HEAD="$conflicting" ARM_QUEUE_CHECK="$tmp/check-fixture" STUB_COMMENT_FAIL=1 "$root/helpers/arm.sh" 42 --despite-conflict "why"
	check "override, comment fails: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
	state true false "" false
	run "requeue over a conflict is not re-armed" nonzero "NOT re-armed" -- env FIXTURE_HEAD="$conflicting" ARM_QUEUE_CHECK="$tmp/check-fixture" "$root/script/push" --requeue
	check "requeue over a conflict: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
else
	echo "$me: case 10: could not build the git fixture" >&2; fail=1
fi
state false false "" false
run "override needs a reason" nonzero "needs the reason" -- "$root/helpers/arm.sh" 42 --despite-conflict " "
run "unknown argument" nonzero "usage" -- "$root/helpers/arm.sh" 42 --force
state false false "" false
run "check could not tell: refused, and says why" nonzero "NOT ARMED. the queue conflict check could not tell" -- env ARM_QUEUE_CHECK="$tmp/check-unknown" "$root/helpers/arm.sh" 42
check "check could not tell: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
run "check could not tell: --despite-conflict does not cover it" nonzero "does not cover this" -- env ARM_QUEUE_CHECK="$tmp/check-unknown" "$root/helpers/arm.sh" 42 --despite-conflict "x"
check "check could not tell, despite: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
printf '#!/bin/sh\nexit 127\n' >"$tmp/check-missing"; chmod +x "$tmp/check-missing"
run "check missing (127): refused too" nonzero "NOT ARMED. the queue conflict check could not tell (exit 127)" -- env ARM_QUEUE_CHECK="$tmp/check-missing" "$root/helpers/arm.sh" 42
check "check missing: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"

# 12. Two ways into the queue that per-pull-request CI cannot see (the proposal "lint fails in the
# queue after passing on the pull request"). First the lint check on the head: a draft's run skips
# `lint` and GitHub counts the skip as passed, so arming refuses until a real lint has passed.
lint() { printf '%s\n' "$1" >"$tmp/lint"; }
S='{"id":1,"status":"completed","conclusion":"skipped"}'
state false false "" false; lint "[$S]"
run "lint skipped refused" nonzero "is skipped" -- "$root/helpers/arm.sh" 42
check "lint skipped: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
state false false "" false; lint "[$S,{\"id\":2,\"status\":\"in_progress\",\"conclusion\":null}]"
run "lint running after a skip refused" nonzero "still running" -- "$root/helpers/arm.sh" 42
check "lint running after a skip: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
state false false "" false; lint "[$S,{\"id\":2,\"status\":\"completed\",\"conclusion\":\"failure\"}]"
run "lint failed refused" nonzero "is failure" -- "$root/helpers/arm.sh" 42
state false false "" false; lint "[$S,{\"id\":2,\"status\":\"completed\",\"conclusion\":\"success\"}]"
run "lint passed after the skip arms" 0 "armed" -- "$root/helpers/arm.sh" 42
# Falsification of the order: the newest run decides, not the first. A pass followed by a skip refuses.
state false false "" false; lint '[{"id":1,"status":"completed","conclusion":"success"},{"id":2,"status":"completed","conclusion":"skipped"}]'
run "the newest lint decides" nonzero "is skipped" -- "$root/helpers/arm.sh" 42
# A head with no lint yet, or lint running with no skip beside it, arms: GitHub waits for the
# check, and that is how script/push --requeue re-arms right after its push.
state false false "" false; lint '[]'
run "no lint yet arms" 0 "armed" -- "$root/helpers/arm.sh" 42
state false false "" false; lint '[{"id":2,"status":"queued","conclusion":null}]'
run "lint running, no skip, arms" 0 "armed" -- "$root/helpers/arm.sh" 42
state true false "" false; lint '[]'
run "requeue after a push still re-arms" 0 "armed" -- "$root/script/push" --requeue
# A cancelled newest lint check is not a verdict when a later run of the same workflow exists at the
# same head (issue #4982): it arms along the no-lint-yet path and names the run that supersedes it.
# With no later run at the head, or a failed lookup, it still refuses.
C='{"id":21,"status":"completed","conclusion":"cancelled","details_url":"https://github.com/nifeos/nife/actions/runs/500/job/900"}'
state false false "" false; lint "[$C]"
printf '{"id":500,"workflow_id":77}\n' >"$tmp/run-500"
printf '{"workflow_runs":[{"id":400,"head_sha":"h1"},{"id":500,"head_sha":"h1"},{"id":600,"head_sha":"h1"}]}\n' >"$tmp/workflow-runs-77"
run "cancelled lint, a later run at the same head arms" 0 "run 600 at the same head supersedes it" -- "$root/helpers/arm.sh" 42
check "cancelled lint, later run: merge called" logged "pr merge 42 --auto --merge"
check "cancelled lint, later run: read the cancelled run" logged "api repos/{owner}/{repo}/actions/runs/500"
check "cancelled lint, later run: listed the workflow's runs at this head" logged "actions/workflows/77/runs?head_sha=h1&per_page=100"
state false false "" false; lint "[$C]"
printf '{"id":500,"workflow_id":77}\n' >"$tmp/run-500"
printf '{"workflow_runs":[{"id":400,"head_sha":"h1"},{"id":500,"head_sha":"h1"}]}\n' >"$tmp/workflow-runs-77"
run "cancelled lint, no later run at the head refused" nonzero "is cancelled" -- "$root/helpers/arm.sh" 42
check "cancelled lint, no later run: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
state false false "" false; lint "[$C]"
printf '{"id":500,"workflow_id":77}\n' >"$tmp/run-500"
run "cancelled lint, the workflow-runs lookup fails refused" nonzero "NOT ARMED. could not read workflow 77" -- "$root/helpers/arm.sh" 42
check "cancelled lint, lookup fails: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
# 13. A `Held on` line holds arming until every target merged, in this repository or another; the
# check is the vendored one the required `architect hold` runs.
state false false "" false; printf 'x\nHeld on nifeos/record#132\n' >"$tmp/body"
echo '{"state":"open","pull_request":{"merged_at":null}}' >"$tmp/issue-nifeos-record-132"
run "held on an open pull request in another repository refused" nonzero "nifeos/record#132 HOLDS: still open" -- "$root/helpers/arm.sh" 42
check "held on: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
state false false "" false; printf 'Held on #7\n' >"$tmp/body"
echo '{"state":"closed","pull_request":{"merged_at":null}}' >"$tmp/issue-nifeos-nife-7"
run "held on a pull request closed unmerged refused" nonzero "nifeos/nife#7 HOLDS: closed without merging" -- "$root/helpers/arm.sh" 42
state false false "" false; printf 'Held on #7\n' >"$tmp/body"
echo '{"state":"closed","pull_request":{"merged_at":"2026-11-29T00:00:00Z"}}' >"$tmp/issue-nifeos-nife-7"
run "held on a merged pull request arms" 0 "armed" -- "$root/helpers/arm.sh" 42
state false false "" false; printf 'Held on #8\n' >"$tmp/body"
run "held on an unreadable target refused" nonzero "nifeos/nife#8 HOLDS: could not read it" -- "$root/helpers/arm.sh" 42

state false false "" false
run "unreadable lint refuses" nonzero "could not read the lint check" -- env STUB_CHECKS_FAIL=1 "$root/helpers/arm.sh" 42

# Then the queue removals: failed checks at this same head refuse, even when a later removal of the
# same head was by hand; at an older head, or for another reason only, arming goes ahead.
# --despite-failed-checks posts its reason first. Each argument is one removal, oldest first:
# "reason group-commit built-head".
removal() {
	for r in "$@"; do printf '%s\n' "$r"; done | jq -R -s -c '
		{data: {repository: {pullRequest: {timelineItems: {nodes: [split("\n")[] | select(. != "") | split(" ")
		 | {reason: .[0], createdAt: "2026-11-29T03:50:28Z", beforeCommit: {oid: .[1], parents: {nodes: [{oid: .[2]}]}}}]}}}}}' >"$tmp/removals"
}
state false false "" false; removal "failed_checks g1 h1"
run "re-arm at a failed head refused" nonzero "same head" -- "$root/helpers/arm.sh" 42
check "failed head: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
state false false "" false; removal "FAILED_CHECKS g1 h1"
run "the reason's case does not matter" nonzero "same head" -- "$root/helpers/arm.sh" 42
state true false "" false; removal "failed_checks g1 h1"
run "requeue at a failed head is not re-armed" nonzero "NOT re-armed" -- "$root/script/push" --requeue
state false false "" false; removal "failed_checks g1 h0"
run "failed at an older head arms" 0 "armed" -- "$root/helpers/arm.sh" 42
# A known flake re-arms without the override: a failed group job's log matches a signature. The list
# is a fixture, so the cases do not depend on what helpers/known-flakes.tsv holds today.
printf '# fixture\nprogenitor-oom\tthe progenitor is out of memory\tnotes/swish-check-flake.md\n' >"$tmp/flakes"
steps_ok_then_fail='[{"conclusion":"success","started_at":"2026-12-18T23:00:00Z","completed_at":"2026-12-18T23:01:00Z"},{"conclusion":"failure","started_at":"2026-12-18T23:01:00Z","completed_at":"2026-12-18T23:06:00Z"}]'
one_failed_job() { printf '{"jobs":[{"id":9,"name":"%s","conclusion":"failure","steps":%s}]}' "$1" "$steps_ok_then_fail" >"$tmp/jobs"; }
state false false "" false; removal "failed_checks g1 h1"; one_failed_job swish-check
echo "2026-12-18T23:05:00.0000000Z swish-check: could not spawn (the progenitor is out of memory)" >"$tmp/joblog-9"
run "failed head, a known flake: armed" 0 "known flake progenitor-oom" -- env ARM_KNOWN_FLAKES="$tmp/flakes" "$root/helpers/arm.sh" 42
check "known flake: the group's failed job log was read" logged "api repos/{owner}/{repo}/actions/jobs/9/logs"
check "known flake: merge called" logged "pr merge 42 --auto --merge"
state false false "" false; removal "failed_checks g1 h1"; one_failed_job swish-check
echo "2026-12-18T23:05:00.0000000Z an assertion failed in vm_test" >"$tmp/joblog-9"
run "failed head, no flake matches: refused" nonzero "NOT ARMED" -- env ARM_KNOWN_FLAKES="$tmp/flakes" "$root/helpers/arm.sh" 42
check "no flake matches: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
state false false "" false; removal "failed_checks g1 h1"; one_failed_job swish-check
echo "2026-12-18T23:05:00.0000000Z the progenitor is out of memory" >"$tmp/joblog-9"
run "failed head, no list: refused" nonzero "NOT ARMED" -- env ARM_KNOWN_FLAKES="$tmp/no-such-list" "$root/helpers/arm.sh" 42
printf '{"workflow_runs":[{"id":7,"conclusion":"cancelled"}]}' >"$tmp/runs"
state false false "" false; removal "failed_checks g1 h1"; one_failed_job swish-check
echo "2026-12-18T23:05:00.0000000Z swish-check: could not spawn (the progenitor is out of memory)" >"$tmp/joblog-9"
run "a known flake in a cancelled run: armed" 0 "known flake progenitor-oom" -- env ARM_KNOWN_FLAKES="$tmp/flakes" "$root/helpers/arm.sh" 42
printf '{"workflow_runs":[{"id":7,"conclusion":null}]}' >"$tmp/runs"
state false false "" false; removal "failed_checks g1 h1"; one_failed_job swish-check
echo "2026-12-18T23:05:00.0000000Z swish-check: could not spawn (the progenitor is out of memory)" >"$tmp/joblog-9"
run "a known flake in an unfinished run: armed" 0 "known flake progenitor-oom" -- env ARM_KNOWN_FLAKES="$tmp/flakes" "$root/helpers/arm.sh" 42
rm -f "$tmp/runs"
state false false "" false; removal "failed_checks g1 h1"; one_failed_job swish-check
printf '2026-12-18T23:00:30.0000000Z the progenitor is out of memory\n2026-12-18T23:05:00.0000000Z an assertion failed in vm_test\n' >"$tmp/joblog-9"
run "a flake line in a step that passed: refused" nonzero "NOT ARMED" -- env ARM_KNOWN_FLAKES="$tmp/flakes" "$root/helpers/arm.sh" 42
state false false "" false; removal "failed_checks g1 h1"; one_failed_job swish-check
printf '2026-12-18T23:05:00.0000000Z the progenitor \033[31mis out of memory\033[0m\n' >"$tmp/joblog-9"
run "a flake line in color: armed" 0 "known flake progenitor-oom" -- env ARM_KNOWN_FLAKES="$tmp/flakes" "$root/helpers/arm.sh" 42
state false false "" false; removal "failed_checks g1 h1"; one_failed_job swish-check
echo "2026-12-18T23:05:00.0000000Z swish-check: could not spawn (the progenitor is out of memory)" >"$tmp/joblog-9"
run "a gh without --allow-escape-sequences: armed" 0 "known flake progenitor-oom" -- env STUB_OLD_GH=1 ARM_KNOWN_FLAKES="$tmp/flakes" "$root/helpers/arm.sh" 42
# A job the runner killed has a cancelled step, so --log-failed prints nothing for it; the job's whole
# log is read instead, led by the job name, and a signature scoped to the job name matches it.
printf 'kani-shutdown\t^prove \\(shard [0-9]+/[0-9]+\\)[[:space:]].*##\\[error\\]The runner has received a shutdown signal\tnotes/swish-check-flake.md\n' >"$tmp/flakes-scoped"
printf '{"jobs":[{"id":9,"name":"prove (shard 2/5)","conclusion":"failure","steps":[{"conclusion":"success","started_at":"2026-12-18T23:00:00Z","completed_at":"2026-12-18T23:01:00Z"},{"conclusion":"cancelled","started_at":"2026-12-18T23:01:00Z","completed_at":"2026-12-18T23:06:00Z"}]},{"id":10,"name":"verify (Kani proofs)","conclusion":"failure","steps":[{"conclusion":"failure","started_at":"2026-12-18T23:01:00Z","completed_at":"2026-12-18T23:06:00Z"}]}]}' >"$tmp/jobs"
printf '2026-12-18T23:05:00.0000000Z ##[error]The runner has received a shutdown signal. This can happen when the runner service is stopped.\n' >"$tmp/joblog-9"
state false false "" false; removal "failed_checks g1 h1"
run "killed prove shard: armed" 0 "known flake kani-shutdown" -- env ARM_KNOWN_FLAKES="$tmp/flakes-scoped" "$root/helpers/arm.sh" 42
check "killed prove shard: the job's whole log was read" logged "api repos/{owner}/{repo}/actions/jobs/9/logs"
printf '{"jobs":[{"id":9,"name":"mutation shard","conclusion":"failure","steps":[{"conclusion":"cancelled","started_at":"2026-12-18T23:01:00Z","completed_at":"2026-12-18T23:06:00Z"}]}]}' >"$tmp/jobs"
state false false "" false; removal "failed_checks g1 h1"
run "killed job that is not a prove shard: refused" nonzero "NOT ARMED" -- env ARM_KNOWN_FLAKES="$tmp/flakes-scoped" "$root/helpers/arm.sh" 42
state false false "" false; removal "failed_checks g1 h1"; one_failed_job "swish-check-x86_64 (the interactive shell, x86_64 under KVM)"
echo "2026-12-18T23:05:00.0000000Z fatal: unable to access 'https://github.com/nifeos/user_mode_runtime/': Connection timed out after 300038 milliseconds" >"$tmp/joblog-9"
run "the cargo fetch signature matches a nifeos/* timeout: armed" 0 "known flake cargo-git-fetch-cli" -- env ARM_KNOWN_FLAKES="$here/known-flakes.tsv" "$root/helpers/arm.sh" 42
state false false "" false; removal "failed_checks g1 h1"; one_failed_job "swish-check-x86_64 (the interactive shell, x86_64 under KVM)"
echo "2026-12-18T23:05:00.0000000Z ##[error]fatal: unable to access 'https://github.com/nifeos/nife/': Failed to connect to github.com port 443 after 26 ms: Could not connect to server" >"$tmp/joblog-9"
run "a checkout of nifeos/nife is not a cargo fetch: refused" nonzero "NOT ARMED" -- env ARM_KNOWN_FLAKES="$here/known-flakes.tsv" "$root/helpers/arm.sh" 42
rm -f "$tmp/runs" "$tmp/jobs" "$tmp"/joblog-*
state true false "" false; removal "failed_checks g1 h1"; one_failed_job swish-check
echo "2026-12-18T23:05:00.0000000Z an assertion failed in vm_test" >"$tmp/joblog-9"
run "requeue that leaves the failed head: not re-armed" nonzero "NOT re-armed" -- env ARM_KNOWN_FLAKES="$tmp/flakes" "$root/script/push" --requeue
# A flake's record is a note: in this tree, or in the design record at the commit basalt pins.
record="$(python3 "$root/helpers/record_root.py")"
check "every known flake names a record that exists" sh -c "grep '^[^#]' '$here/known-flakes.tsv' | while IFS='	' read -r n s r; do [ -n \"\$s\" ] && { [ -e '$root/'\"\$r\" ] || [ -e '$record/'\"\$r\" ]; } || { echo \"known-flakes.tsv: \$n: no signature, or no record at \$r\" >&2; exit 1; }; done"
state false false "" false; removal "manual g1 h1"
run "removed by hand at this head arms" 0 "armed" -- "$root/helpers/arm.sh" 42
state false false "" false; removal "failed_checks g1 h1" "manual g2 h1"
run "failed, then removed by hand, at this head: refused" nonzero "already removed #42 for failed checks at this same head, h1 (at 2026-11-29T03:50:28Z)" -- "$root/helpers/arm.sh" 42
check "failed, then removed by hand: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
state false false "" false; removal "failed_checks g1 h0" "manual g2 h1"
run "failed at an older head, removed by hand at this one: armed" 0 "armed" -- "$root/helpers/arm.sh" 42
state false false "" false; removal "failed_checks g1 h1"
run "failed-checks override arms" 0 "armed" -- "$root/helpers/arm.sh" 42 --despite-failed-checks "a runner died mid-job"
check "failed-checks override: reason commented, then merge" awk '/pr comment 42/{c=NR} /a runner died mid-job/{w=NR} /pr merge 42/{m=NR} END{exit !(c && w && c<m)}' "$tmp/log"
state false false "" false; removal "failed_checks g1 h1"
run "failed-checks override, comment fails" nonzero "could not post" -- env STUB_COMMENT_FAIL=1 "$root/helpers/arm.sh" 42 --despite-failed-checks "why"
check "failed-checks override, comment fails: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
state false false "" false
run "failed-checks override needs a reason" nonzero "needs the reason" -- "$root/helpers/arm.sh" 42 --despite-failed-checks ""
run "failed-checks override needs an argument" nonzero "needs the reason" -- "$root/helpers/arm.sh" 42 --despite-failed-checks

# 13. Lint over the queue it joins (the architect's ruling of 2026-11-11 on question A): a red the
# pull request adds refuses, --despite-lint posts its reason and arms, and "could not tell" refuses
# and --despite-lint does not cover it.
state false false "" false
run "stack lint is asked about this pull request" 0 "armed" -- "$root/helpers/arm.sh" 42
check "stack lint: called with the number" logged "arm-check 42"
state false false "" false
run "red over the queue refused" nonzero "makes lint red on main plus the queue" -- env ARM_STACK_LINT="$tmp/lint-red" "$root/helpers/arm.sh" 42
check "red over the queue: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
state false false "" false
run "lint override arms" 0 "armed" -- env ARM_STACK_LINT="$tmp/lint-red" "$root/helpers/arm.sh" 42 --despite-lint "the entry ahead is being dequeued"
check "lint override: reason commented, then merge" awk '/pr comment 42/{c=NR} /pr merge 42/{m=NR} END{exit !(c && c<m)}' "$tmp/log"
state false false "" false
run "lint override, comment fails" nonzero "could not post" -- env ARM_STACK_LINT="$tmp/lint-red" STUB_COMMENT_FAIL=1 "$root/helpers/arm.sh" 42 --despite-lint "why"
check "lint override, comment fails: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
state false false "" false
printf '#!/bin/sh\necho "queue-conflicts: #42 CONFLICTS with the queue."\nexit 1\n' >"$tmp/check-conflict"; chmod +x "$tmp/check-conflict"
run "stack lint could not tell: refused, and says why" nonzero "NOT ARMED. the lint over the queue could not tell (exit 2)" -- env ARM_STACK_LINT="$tmp/lint-unknown" "$root/helpers/arm.sh" 42
check "stack lint could not tell: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
state false false "" false
# A lint killed by a signal says nothing about the pull request: it is not "red", and its status (4)
# is its own, so a watcher can tell it from a real failure (1) and run it again.
out="$(PATH="$tmp/bin:$PATH" STUB_DIR="$tmp" ARM_VERIFY_SLEEP=0 ARM_VERIFY_TRIES=2 NIFE_SKIP_QUEUE_CHECK=1 ARM_STACK_LINT="$tmp/lint-killed" "$root/helpers/arm.sh" 42 2>&1)"
got=$?
[ "$got" = 4 ] && printf '%s' "$out" | grep -qF "NOT ARMED. the lint over the queue was killed (exit 4): could not tell" &&
	! printf '%s' "$out" | grep -qF "makes lint red" || { echo "$me: a killed lint: exit $got (want 4), or it was called red: $out" >&2; fail=1; }
check "a killed lint: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
state false false "" false
out="$(PATH="$tmp/bin:$PATH" STUB_DIR="$tmp" ARM_VERIFY_SLEEP=0 ARM_VERIFY_TRIES=2 NIFE_SKIP_QUEUE_CHECK=1 ARM_STACK_LINT="$tmp/lint-killed" "$root/helpers/arm.sh" 42 --despite-lint "x" 2>&1)"
[ $? = 4 ] || { echo "$me: --despite-lint covered a killed lint: $out" >&2; fail=1; }
state false false "" false
# A real failure is still red, and exits 1, not 4.
out="$(PATH="$tmp/bin:$PATH" STUB_DIR="$tmp" ARM_VERIFY_SLEEP=0 ARM_VERIFY_TRIES=2 NIFE_SKIP_QUEUE_CHECK=1 ARM_STACK_LINT="$tmp/lint-red" "$root/helpers/arm.sh" 42 2>&1)"
[ $? = 1 ] && printf '%s' "$out" | grep -qF "makes lint red" || { echo "$me: a real red did not exit 1 as red: $out" >&2; fail=1; }
state false false "" false
run "stack lint could not tell: --despite-lint does not cover it" nonzero "does not cover this" -- env ARM_STACK_LINT="$tmp/lint-unknown" "$root/helpers/arm.sh" 42 --despite-lint "x"
check "stack lint could not tell, despite: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
state false false "" false
run "stack lint missing (127): refused too" nonzero "NOT ARMED. the lint over the queue could not tell (exit 127)" -- env ARM_STACK_LINT="$tmp/lint-missing" "$root/helpers/arm.sh" 42
check "stack lint missing: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
state false false "" false
# --despite-conflict covers the conflict refusal only: the queue lint still runs.
run "armed over a conflict: a red lint still refuses" nonzero "makes lint red" -- env ARM_QUEUE_CHECK="$tmp/check-conflict" ARM_STACK_LINT="$tmp/lint-red" "$root/helpers/arm.sh" 42 --despite-conflict "the entry ahead is leaving"
check "armed over a conflict: the lint ran" logged "arm-check 42"
check "armed over a conflict, red lint: merge never called" sh -c "! grep -q 'pr merge' '$tmp/log'"
state false false "" false
run "armed over a conflict: a could-not-tell still refuses" nonzero "could not tell (exit 2)" -- env ARM_QUEUE_CHECK="$tmp/check-conflict" ARM_STACK_LINT="$tmp/lint-unknown" "$root/helpers/arm.sh" 42 --despite-conflict "x"
state false false "" false
printf '#!/bin/sh\necho "arm-check $*" >>"$STUB_DIR/log"\necho "preflight-queue --arm-check: could not tell: #42 at abc does not merge onto the stack (conflict)"\nexit 2\n' >"$tmp/lint-notmerge"; chmod +x "$tmp/lint-notmerge"
run "armed over a conflict: does-not-merge is the overridden conflict" 0 "does not merge onto it" -- env ARM_QUEUE_CHECK="$tmp/check-conflict" ARM_STACK_LINT="$tmp/lint-notmerge" "$root/helpers/arm.sh" 42 --despite-conflict "the entry ahead is leaving"
check "armed over a conflict: merge called" logged "pr merge 42"
state false false "" false
run "does-not-merge without an override still refuses" nonzero "could not tell (exit 2)" -- env ARM_STACK_LINT="$tmp/lint-notmerge" "$root/helpers/arm.sh" 42
# GitHub merged it at once (no queue, checks already green): that is not "NOT ARMED".
state false false "" false
run "merged at once: reports the merge" 0 "merged at abc1234def" -- env STUB_MERGE_IMMEDIATE=1 "$root/helpers/arm.sh" 42
state false false "" false
run "stack lint does not apply: armed, and says so" 0 "does not apply" -- env ARM_STACK_LINT="$tmp/lint-na" "$root/helpers/arm.sh" 42
state false false "" false
run "stack red without this pull request (exit 3): armed, and says so" 0 "red without #42 too" -- env ARM_STACK_LINT="$tmp/lint-redstack" "$root/helpers/arm.sh" 42
check "stack red without it: merge called" logged "pr merge 42"
state true false "" false
run "requeue onto a red stack is not re-armed" nonzero "NOT re-armed" -- env ARM_STACK_LINT="$tmp/lint-red" "$root/script/push" --requeue
state false false "" false
run "lint override needs a reason" nonzero "needs the reason" -- "$root/helpers/arm.sh" 42 --despite-lint " "

# 11. No instruction names the bare arming command, milestone 1052 (a push to a queued pull request
# re-arms it, and arming refuses a held one). The briefs, the skills, CONTRIBUTING.md, the hook's
# refusal and the drain's comments say helpers/arm.sh or script/push --requeue, so a person following
# them does not skip the holds and the conflict check. `gh pr merge --disable-auto` is not arming
# and does not match. The drain's own requeue_stuck_head is cut out first: it is code, not an
# instruction, and the one ruled exception (#1833) that helpers/needs-orchestrator-selftest.sh
# section 5 guards.
bare_arms() { # files... -> each line naming `gh pr merge ... --auto`
	for f in "$@"; do
		awk '/^requeue_stuck_head\(\) \{/ { skip = 1 } !skip { print FILENAME ":" FNR ": " $0 } skip && /^\}/ { skip = 0 }' "$f"
	done | grep -E 'gh pr merge .*--auto' || true
}
scope="$(find "$root/briefs" "$root/notes/skills" -type f -name '*.md' | sort) $root/CONTRIBUTING.md $root/helpers/push-queued-check.sh $root/helpers/merge-drain.sh"
# shellcheck disable=SC2086
bare="$(bare_arms $scope)"
if [ -n "$bare" ]; then
	echo "$me: an instruction names the bare arming command; say helpers/arm.sh <N> or script/push --requeue:" >&2
	printf '  %s\n' "$bare" >&2
	fail=1
fi
# Falsification: one planted in a brief must be found.
printf 'Arm it with `gh pr merge 1 --auto --merge`.\n' >"$tmp/planted.md"
check "case 11 finds a planted bare arm" test -n "$(bare_arms "$tmp/planted.md")"

[ "$fail" = 0 ] && echo "$me: ok"
exit "$fail"
