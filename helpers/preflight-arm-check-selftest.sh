#!/bin/sh
#
# helpers/preflight-arm-check-selftest.sh: `script/preflight-queue --arm-check`, the lint helpers/arm.sh
# runs over the queue a pull request joins, against a local git fixture. No network and no gh.
# Provisional name, minted by lane maintainer/queue-entry-lint-guards (2026-11-11 UTC).
#
# The fixture is a bare origin whose `main` holds a file `words` of two lines, and a stub lint that
# fails the section "the word cap" once the `words*` files together pass three lines, printing the summary that
# script/lint prints. That is the shape of the week the proposal "lint fails in the queue after
# passing on the pull request" measured: two pull requests that each add a line pass alone, and the
# second fails on top of the first. A file `broken` fails a second section, "always red", so a
# stack that is red without the pull request can be built.

here="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
root="$(dirname "$here")"
. "$here/live-process.sh"
me="$(basename "$0")"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/preflight-arm-check-selftest.XXXXXX")" || exit 1
trap 'rm -rf "$tmp"' EXIT

fx="$tmp/fixture"
fxgit() { GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.invalid \
	GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.invalid git -C "$fx/work" "$@" >/dev/null 2>&1; }
# branch: a commit on main that writes a line to a file of its own, pushed; prints the commit.
branch() { # name file text
	fxgit checkout -q -B "$1" "$base" && printf '%s\n' "$3" >>"$fx/work/$2" && fxgit add -A &&
		fxgit commit -q -m "$1" && fxgit push -q origin "$1:refs/heads/$1" && git -C "$fx/work" rev-parse HEAD
}
mkdir -p "$fx" && git init -q --bare -b main "$fx/origin.git" >/dev/null 2>&1 &&
	git init -q -b main "$fx/work" >/dev/null 2>&1 && printf 'one\ntwo\n' >"$fx/work/words" &&
	fxgit add -A && fxgit commit -q -m base && fxgit remote add origin "$fx/origin.git" &&
	fxgit push -q origin main && base="$(git -C "$fx/work" rev-parse HEAD)" &&
	ahead="$(branch ahead words-ahead three)" && mine="$(branch mine words-mine four)" &&
	other="$(branch other notes 'a note')" && red="$(branch red broken x)" &&
	extra="$(branch extra words-extra five)" &&
	clash="$(branch clash words-ahead 'not three')" || { echo "$me: could not build the git fixture" >&2; exit 1; }

cat >"$tmp/lint" <<'LINT'
#!/bin/sh
failed=""
[ "$(cat words* | wc -l)" -le 3 ] || failed="$failed
  the word cap (exit 1)"
[ ! -e broken ] || failed="$failed
  always red (exit 1)"
[ -n "$failed" ] || { echo "lint: all 2 sections passed"; exit 0; }
[ "$(cat words* | wc -l)" -le 3 ] || printf '==> the word cap\nwords is %s lines, over the cap of 3\n' "$(cat words* | wc -l)"
[ ! -e broken ] || printf '==> always red\nthe file broken exists\n'
echo "lint: some of 2 sections failed. Each one's own output is above its name's ==> line:$failed"
exit 1
LINT
chmod +x "$tmp/lint"

fail=0
unset GH_REPO
# check <name> <want exit> <fragment> <pull request head> <entries ahead: number=sha ...>
check() {
	name="$1"; want="$2"; frag="$3"; head="$4"; shift 4
	printf '[' >"$tmp/entries.json"; sep=""
	for e in "$@"; do
		printf '%s{"number":%s,"headRefOid":"%s"}' "$sep" "${e%%=*}" "${e#*=}" >>"$tmp/entries.json"; sep=","
	done
	printf ']' >>"$tmp/entries.json"
	out="$(PREFLIGHT_REPO_DIR="$fx/work" PREFLIGHT_REMOTE="$fx/origin.git" PREFLIGHT_ENTRIES_JSON="$tmp/entries.json" \
		PREFLIGHT_HEAD="$head" PREFLIGHT_LINT="$tmp/lint" "$root/script/preflight-queue" --arm-check 42 2>&1)"
	got=$?
	if [ "$got" != "$want" ]; then
		echo "$me: $name: exit $got (want $want): $out" >&2; fail=1; return
	fi
	if [ -n "$frag" ] && ! printf '%s' "$out" | grep -qF -- "$frag"; then
		echo "$me: $name: output lacks '$frag': $out" >&2; fail=1
	fi
}

# `-R` another repository (GH_REPO) than this checkout's origin: could not tell, and says which is which.
git init -q "$tmp/elsewhere" && git -C "$tmp/elsewhere" remote add origin git@github.com:nifeos/nife.git
out="$(GH_REPO=nifeos/record PREFLIGHT_REPO_DIR="$tmp/elsewhere" PREFLIGHT_ENTRIES_JSON="$tmp/entries.json" \
	PREFLIGHT_HEAD="$mine" PREFLIGHT_LINT="$tmp/lint" "$root/script/preflight-queue" --arm-check 42 2>&1)"
got=$?
if [ "$got" != 2 ] || ! printf '%s' "$out" | grep -qF "this checkout is nifeos/nife, not nifeos/record"; then
	echo "$me: a checkout of another repository: exit $got (want 2): $out" >&2; fail=1
fi
# A repository with no merge queue (its `mergeQueue` is null): the check does not apply, exit 0.
printf 'null' >"$tmp/noqueue.json"
out="$(PREFLIGHT_REPO_DIR="$fx/work" PREFLIGHT_REMOTE="$fx/origin.git" PREFLIGHT_ENTRIES_JSON="$tmp/noqueue.json" \
	PREFLIGHT_HEAD="$mine" PREFLIGHT_LINT="$tmp/lint" "$root/script/preflight-queue" --arm-check 42 2>&1)"
got=$?
if [ "$got" != 0 ] || ! printf '%s' "$out" | grep -qF "does not apply: this repository has no merge queue"; then
	echo "$me: no merge queue: exit $got (want 0, does not apply): $out" >&2; fail=1
fi
# An unexpected exception must read as could-not-tell (exit 2), never as exit 1, which means "red".
printf '{bad' >"$tmp/bad.json"
out="$(PREFLIGHT_REPO_DIR="$fx/work" PREFLIGHT_REMOTE="$fx/origin.git" PREFLIGHT_ENTRIES_JSON="$tmp/bad.json" \
	PREFLIGHT_HEAD="$mine" PREFLIGHT_LINT="$tmp/lint" "$root/script/preflight-queue" --arm-check 42 2>&1)"
got=$?
if [ "$got" != 2 ] || ! printf '%s' "$out" | grep -qF "could not tell: unexpected" ||
	! printf '%s' "$out" | grep -qF "Traceback"; then
	echo "$me: an unexpected exception: exit $got (want 2): $out" >&2; fail=1
fi
# The ruling's case: green alone, red on top of the entry ahead, and the section is named.
check "alone on main: green" 0 "green with #42" "$mine"
check "on top of the entry ahead: red" 1 "the word cap" "$mine" 7="$ahead"
check "the red names what the section said" 1 "over the cap of 3" "$mine" 7="$ahead"
# An unrelated entry ahead changes nothing.
check "an unrelated entry ahead: green" 0 "green" "$mine" 8="$other"
# A stack already red without the pull request is not its fault: exit 3, the pull request adds nothing.
check "a red stack is not blamed" 3 "red on the stack without #42 too" "$other" 9="$red"
# Already red in a section, and the pull request makes that same section worse: blamed, not excused.
check "a worse red in an already red section is blamed" 1 "the word cap" "$mine" 7="$ahead" 8="$extra"
# A record-style lint names failed ids that its `==>` headers do not carry: the text of an already
# red section cannot be compared, so that is could-not-tell, not exit 3.
cat >"$tmp/lint-ids" <<'IDS'
#!/bin/sh
echo "==> a prose header"
echo "detail"
echo "lint: these sections failed: the_id"
exit 1
IDS
chmod +x "$tmp/lint-ids"
out="$(PREFLIGHT_REPO_DIR="$fx/work" PREFLIGHT_REMOTE="$fx/origin.git" PREFLIGHT_ENTRIES_JSON="$tmp/entries.json" \
	PREFLIGHT_HEAD="$mine" PREFLIGHT_LINT="$tmp/lint-ids" "$root/script/preflight-queue" --arm-check 42 2>&1)"
got=$?
if [ "$got" != 2 ] || ! printf '%s' "$out" | grep -qF "cannot be read to compare"; then
	echo "$me: an id-style red: exit $got (want 2): $out" >&2; fail=1
fi
# A --no-cargo run of this tree's own lint exits 1 with the CPU-ceiling line last when every
# section passed and the total is over the ceiling; only the pre-push hook holds the ceiling, so the
# queue sees that run as green. The exact line elsewhere is not enough: a failing section may print
# it, and the stack without the pull request is red in the same way (exit 3).
cat >"$tmp/lint-ceiling-green" <<'CEILGREEN'
#!/bin/sh
echo "lint: every section passed and the --no-cargo total is over its ceiling"
exit 1
CEILGREEN
chmod +x "$tmp/lint-ceiling-green"
printf '[]' >"$tmp/none-entries.json"
out="$(PREFLIGHT_REPO_DIR="$fx/work" PREFLIGHT_REMOTE="$fx/origin.git" PREFLIGHT_ENTRIES_JSON="$tmp/none-entries.json" \
	PREFLIGHT_HEAD="$mine" PREFLIGHT_LINT="$tmp/lint-ceiling-green" "$root/script/preflight-queue" --arm-check 42 2>&1)"
got=$?
if [ "$got" != 0 ] || ! printf '%s' "$out" | grep -qF "lint is green"; then
	echo "$me: a run over the ceiling with every section passed: exit $got (want 0, green): $out" >&2; fail=1
fi
cat >"$tmp/lint-ceiling-section" <<'CEILSECT'
#!/bin/sh
echo "==> the word cap"
echo "lint: every section passed and the --no-cargo total is over its ceiling"
echo "lint: some of 2 sections failed. Each one's own output is above its name's ==> line:"
echo "  the word cap (exit 1)"
exit 1
CEILSECT
chmod +x "$tmp/lint-ceiling-section"
out="$(PREFLIGHT_REPO_DIR="$fx/work" PREFLIGHT_REMOTE="$fx/origin.git" PREFLIGHT_ENTRIES_JSON="$tmp/none-entries.json" \
	PREFLIGHT_HEAD="$mine" PREFLIGHT_LINT="$tmp/lint-ceiling-section" "$root/script/preflight-queue" --arm-check 42 2>&1)"
got=$?
if [ "$got" != 3 ] || ! printf '%s' "$out" | grep -qF "red on the stack without #42 too"; then
	echo "$me: a failing section that prints the ceiling line: exit $got (want 3, red on the stack without #42 too): $out" >&2; fail=1
fi
# A lint whose section was killed by a signal tells nothing about the pull request: exit 4, naming the
# signal, never the red of exit 1. A section that really fails (exit 1) is still red (the cases above).
cat >"$tmp/lint-killed" <<'KLINT'
#!/bin/sh
echo "==> the word cap"
echo "Terminated"
echo "lint: some of 2 sections failed. Each one's own output is above its name's ==> line:" >&2
echo "  the word cap (exit $KILL_EXIT)" >&2
exit 1
KLINT
chmod +x "$tmp/lint-killed"
for want in 143:SIGTERM 137:SIGKILL; do
	out="$(KILL_EXIT="${want%%:*}" PREFLIGHT_REPO_DIR="$fx/work" PREFLIGHT_REMOTE="$fx/origin.git" PREFLIGHT_ENTRIES_JSON="$tmp/entries.json" \
		PREFLIGHT_HEAD="$mine" PREFLIGHT_LINT="$tmp/lint-killed" "$root/script/preflight-queue" --arm-check 42 2>&1)"
	got=$?
	if [ "$got" != 4 ] || ! printf '%s' "$out" | grep -qF "could not tell" || ! printf '%s' "$out" | grep -qF "killed by ${want#*:}" ||
		printf '%s' "$out" | grep -qF "makes lint red"; then
		echo "$me: a section killed with exit ${want%%:*}: exit $got (want 4, could not tell, ${want#*:}): $out" >&2; fail=1
	fi
done
# A lint that cannot run is not a red stack: could not tell.
out="$(PREFLIGHT_REPO_DIR="$fx/work" PREFLIGHT_REMOTE="$fx/origin.git" PREFLIGHT_ENTRIES_JSON="$tmp/entries.json" \
	PREFLIGHT_HEAD="$mine" PREFLIGHT_LINT="/nonexistent/lint" "$root/script/preflight-queue" --arm-check 42 2>&1)"
got=$?
if [ "$got" != 2 ]; then echo "$me: a lint that cannot run: exit $got (want 2): $out" >&2; fail=1; fi
# An entry ahead whose head cannot be fetched: could not tell.
check "an entry ahead that cannot be fetched: could not tell" 2 "could not be fetched" "$mine" 7=0000000000000000000000000000000000000001
# Red already, and the pull request adds a second red: blamed for that one only.
check "a red it adds on a red stack is blamed" 1 "the word cap" "$mine" 7="$ahead" 9="$red"
# An entry ahead that conflicts with the stack is left out, as the queue would leave it.
check "a conflicting entry ahead is left out" 0 "left out: #10 (conflict)" "$other" 7="$ahead" 10="$clash"
# The pull request itself does not merge onto the stack: could not tell.
check "a pull request that conflicts: could not tell" 2 "does not merge" "$clash" 7="$ahead"
# Already queued: only the entries ahead of it count, not those behind.
check "queued: entries behind it are not ahead" 0 "green" "$mine" 42="$mine" 7="$ahead"
# Another repository (second fixtures; the cases unset PREFLIGHT_REPO_DIR and PREFLIGHT_LINT so the
# caller's checkout and its own lint are what run): the check runs from the caller's checkout, with that repository's main and its
# own lint. This one's lint takes no flag (the record's shape: `--no-cargo` is refused) and names the
# failed ids on one line. A repository with no script/lint is not checked, and says so.
other_repo() { # dir: a bare origin and a work tree whose main holds `broken` iff $2 is red
	git init -q --bare -b main "$1/origin.git" >/dev/null 2>&1 && git init -q -b main "$1/work" >/dev/null 2>&1 || return 1
	fx="$1" ; fxgit remote add origin "$1/origin.git"
	[ "${2:-}" = nolint ] || { mkdir -p "$1/work/script" && cat >"$1/work/script/lint" <<'RLINT'
#!/bin/sh
[ -z "${1:-}" ] || { echo "usage: script/lint [--list | --section <id>]" >&2; exit 2; }
if [ -e broken ]; then echo "lint: these sections failed: always_red" >&2; exit 1; fi
echo "lint: every section passed"
RLINT
	chmod +x "$1/work/script/lint"; }
	printf 'x\n' >"$1/work/file" && fxgit add -A && fxgit commit -q -m base && fxgit push -q origin main
}
fx_main="$fx"
mkdir "$tmp/own" "$tmp/bare" && other_repo "$tmp/own" && other_repo "$tmp/bare" nolint ||
	{ echo "$me: could not build the second fixtures" >&2; fail=1; }
printf '[]' >"$tmp/none.json"
ownhead="$(git -C "$tmp/own/work" rev-parse HEAD)"
out="$(cd "$tmp/own/work" && env -u PREFLIGHT_LINT -u PREFLIGHT_REPO_DIR PREFLIGHT_REMOTE="$tmp/own/origin.git" PREFLIGHT_ENTRIES_JSON="$tmp/none.json" \
	PREFLIGHT_HEAD="$ownhead" "$root/script/preflight-queue" --arm-check 42 2>&1)"
[ $? = 0 ] && printf '%s' "$out" | grep -qF "green with #42" || { echo "$me: the caller's own lint was not run: $out" >&2; fail=1; }
fx="$tmp/own"; git -C "$tmp/own/work" checkout -q -b red; : >"$tmp/own/work/broken"; fxgit add -A; fxgit commit -q -m red; fxgit push -q origin red
redhead="$(git -C "$tmp/own/work" rev-parse HEAD)"
out="$(cd "$tmp/own/work" && env -u PREFLIGHT_LINT -u PREFLIGHT_REPO_DIR PREFLIGHT_REMOTE="$tmp/own/origin.git" PREFLIGHT_ENTRIES_JSON="$tmp/none.json" \
	PREFLIGHT_HEAD="$redhead" "$root/script/preflight-queue" --arm-check 42 2>&1)"
[ $? = 1 ] && printf '%s' "$out" | grep -qF "always_red" || { echo "$me: a red the caller's own lint adds was not blamed: $out" >&2; fail=1; }
# A lint that takes --no-cargo (nife's shape) is run with it: this one fails without the flag.
mkdir "$tmp/flag" && other_repo "$tmp/flag" && cat >"$tmp/flag/work/script/lint" <<'FLINT'
#!/bin/sh
[ "${1:-}" = "--no-cargo" ] || { echo "full lint needs cargo" >&2; exit 1; }
[ "${2:-}" != "--list" ] || exit 0
echo "lint: all 1 sections passed"
FLINT
fx="$tmp/flag"; fxgit add -A; fxgit commit -q -m flag; fxgit push -q origin main
out="$(cd "$tmp/flag/work" && env -u PREFLIGHT_LINT -u PREFLIGHT_REPO_DIR PREFLIGHT_REMOTE="$tmp/flag/origin.git" PREFLIGHT_ENTRIES_JSON="$tmp/none.json" \
	PREFLIGHT_HEAD="$(git -C "$tmp/flag/work" rev-parse HEAD)" "$root/script/preflight-queue" --arm-check 42 2>&1)"
[ $? = 0 ] && printf '%s' "$out" | grep -qF "green with #42" || { echo "$me: a lint that takes --no-cargo was not given it: $out" >&2; fail=1; }
# A lint that outlives the bound: its whole process group ends (the child it started too), and what it
# left behind, a block in info/exclude that the stub overlay helper names, is undone. The stub lint
# writes the block, starts `sleep 4321` in the background and sleeps itself; a flagless lint, as above.
mkdir "$tmp/slow" && other_repo "$tmp/slow" && mkdir "$tmp/slow/work/helpers" &&
	cat >"$tmp/slow/work/helpers/nife_tree.py" <<'OVERLAY' && cat >"$tmp/slow/work/script/lint" <<'SLOWLINT' &&
import subprocess, sys, os
if sys.argv[1:2] == ["unoverlay"]:
    path = os.path.join(subprocess.check_output(["git", "rev-parse", "--git-common-dir"], text=True).strip(), "info", "exclude")
    kept = [l for l in open(path) if "STALE-BLOCK" not in l] if os.path.exists(path) else []
    open(path, "w").write("".join(kept))
OVERLAY
#!/bin/sh
[ -z "${1:-}" ] || exit 2
d="$(git rev-parse --git-common-dir)"; mkdir -p "$d/info"; echo STALE-BLOCK >>"$d/info/exclude"
sleep 4321 &
echo "$$ $!" >"$SLOW_PIDS"
sleep 4322
SLOWLINT
	chmod +x "$tmp/slow/work/script/lint" && fx="$tmp/slow" && fxgit add -A && fxgit commit -q -m slow && fxgit push -q origin main
start="$(date +%s)"
out="$(cd "$tmp/slow/work" && env -u PREFLIGHT_LINT -u PREFLIGHT_REPO_DIR SLOW_PIDS="$tmp/slow/pids" PREFLIGHT_BOUND=2 PREFLIGHT_REMOTE="$tmp/slow/origin.git" PREFLIGHT_ENTRIES_JSON="$tmp/none.json" \
	PREFLIGHT_HEAD="$(git -C "$tmp/slow/work" rev-parse HEAD)" timeout 60 "$root/script/preflight-queue" --arm-check 42 2>&1)"
rc=$?
# The run ends at the bound (once: the lint is not run again without the PR), says so, and cannot tell.
[ "$rc" = 2 ] && printf '%s' "$out" | grep -qF "passed its bound of 2 s with #42" && [ $(( $(date +%s) - start )) -lt 30 ] ||
	{ echo "$me: a lint past its bound was not a prompt could-not-tell naming the bound ($rc): $out" >&2; fail=1; }
# Only this run's own processes are looked at: the stub lint wrote its pid and its child's to a file.
[ -s "$tmp/slow/pids" ] || { echo "$me: the slow lint did not run" >&2; fail=1; }
for pid in $(cat "$tmp/slow/pids" 2>/dev/null); do
	if process_is_live_after 5 "$pid"; then echo "$me: a lint past its bound left process $pid behind" >&2; kill -9 "$pid" 2>/dev/null; fail=1; fi
done
if grep -qs STALE-BLOCK "$tmp/slow/work/.git/info/exclude"; then echo "$me: a lint past its bound left its info/exclude block" >&2; fail=1; fi
[ "$(git -C "$tmp/slow/work" worktree list | wc -l | tr -d " ")" = 1 ] || { echo "$me: a lint past its bound left the stack worktree" >&2; fail=1; }
out="$(cd "$tmp/bare/work" && env -u PREFLIGHT_LINT -u PREFLIGHT_REPO_DIR PREFLIGHT_REMOTE="$tmp/bare/origin.git" PREFLIGHT_ENTRIES_JSON="$tmp/none.json" \
	PREFLIGHT_HEAD="$(git -C "$tmp/bare/work" rev-parse HEAD)" "$root/script/preflight-queue" --arm-check 42 2>&1)"
[ $? = 0 ] && printf '%s' "$out" | grep -qF "does not apply" || { echo "$me: a repository with no lint was not skipped plainly: $out" >&2; fail=1; }
fx="$fx_main"
out="$("$root/script/preflight-queue" --arm-check nope 2>&1)"
[ $? = 2 ] || { echo "$me: a non-number was not refused: $out" >&2; fail=1; }
# No worktree is left behind.
[ "$(git -C "$fx/work" worktree list | wc -l | tr -d " ")" = 1 ] ||
	{ echo "$me: a stack worktree was left behind" >&2; fail=1; }

[ "$fail" = 0 ] && echo "$me: ok"
exit "$fail"
