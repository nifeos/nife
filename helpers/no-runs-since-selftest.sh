#!/bin/sh
#
# helpers/no-runs-since-selftest.sh: the drain's clock for a merge group with no runs (no_runs_since in
# helpers/merge-drain.sh), against a stub gh. script/lint-fleet runs it. Cases:
#   a group with runs, or with check runs          -> returns 1, posts nothing
#   empty, no marker comment yet                   -> returns 1, posts one marker
#   empty, marker 10 seconds old                   -> returns 1, posts nothing
#   empty, marker 700 seconds old                  -> returns 0 and prints the marker's time
#   empty, marker for another group, 700 s old     -> returns 1, posts one marker
set -e
here="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
me="$(basename "$0")"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT HUP INT TERM
awk '/^no_runs_since\(\) \{/ { p = 1 } p { print } p && /^\}/ { exit }' "$here/merge-drain.sh" >"$tmp/fn.sh"
[ -s "$tmp/fn.sh" ] || { echo "$me: no_runs_since not found in merge-drain.sh" >&2; exit 1; }
mkdir "$tmp/bin"
cat >"$tmp/bin/gh" <<'STUB'
#!/bin/sh
case "$*" in
*"actions/runs?head_sha"*) echo "${STUB_RUNS:-0}" ;;
*check-runs*) echo "${STUB_CHECKS:-0}" ;;
*issues/*/comments*) printf '%s\n' "$STUB_COMMENT" ;;
*) echo "stub gh: unexpected $*" >&2; exit 1 ;;
esac
STUB
chmod +x "$tmp/bin/gh"
now=$(date +%s)
case_() { # <expected status> <expected posted> <STUB_RUNS> <STUB_CHECKS> <comment> <what>
	: >"$tmp/posted"
	got=$(PATH="$tmp/bin:$PATH" STUB_RUNS="$3" STUB_CHECKS="$4" STUB_COMMENT="$5" TMP="$tmp" sh -c '
		REPO=nifeos/nife ME=drain
		w() { echo post >>"$TMP/posted"; }
		. "$TMP/fn.sh"
		no_runs_since GROUPA 7') && st=0 || st=$?
	posted=$(wc -l <"$tmp/posted" | tr -d ' ')
	if [ "$st" != "$1" ] || [ "$posted" != "$2" ]; then
		echo "$me: $6 (status $st, posted $posted, wanted $1 and $2)" >&2
		exit 1
	fi
	printf '%s' "$got"
}
case_ 1 0 1 0 "" "a group with a workflow run was called empty" >/dev/null
case_ 1 0 0 1 "" "a group with a check run was called empty" >/dev/null
case_ 1 1 0 0 "" "the first sighting did not post a marker" >/dev/null
case_ 1 0 0 0 "<!-- needs-maintainer:no-runs-seen GROUPA $((now - 10)) -->" "a young marker counted" >/dev/null
case_ 1 1 0 0 "<!-- needs-maintainer:no-runs-seen GROUPB $((now - 700)) -->" "another group's marker counted" >/dev/null
out=$(case_ 0 0 0 0 "<!-- needs-maintainer:no-runs-seen GROUPA $((now - 700)) -->" "an old marker did not count")
want=$(jq -n -r --argjson e $((now - 700)) '$e | todate')
[ "$out" = "$want" ] || { echo "$me: printed '$out', wanted '$want'" >&2; exit 1; }
echo "no-runs clock: a group counts as stuck only when empty at two sightings ten minutes apart, one marker comment each"
