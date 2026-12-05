#!/bin/sh
#
# helpers/kani-pin-check.sh: the riscv64 row's Kani holds the stock release every other row runs.
#
#     helpers/kani-pin-check.sh [<tree>]       # script/lint; <tree> defaults to this checkout
#
# `.kani-version` pins stock Kani for every proof row but one; `.kani-riscv64` pins the nifeos/kani
# commit script/verify-riscv64 builds for that one, DECISIONS §218 (Kani for riscv64). This fails
# unless the stock `kani-<.kani-version>` tag is an ancestor of that commit, so a stock bump goes red
# until the riscv64 pin catches up (milestone 1230 (nife's patched riscv64 Kani is kept current)).
#
# A pin knowingly behind stock carries one line in `.kani-riscv64`,
# `# Behind stock since <YYYY-MM-DD> (UTC): <why>.`, and passes with a notice. The exception is
# refused once the pin holds the tag again, so a stale one cannot hide the next mismatch, and a
# malformed one is refused rather than ignored. No `.kani-riscv64` passes: that is the end state,
# where the riscv64 row builds stock Kani.
#
# **The history comes from a treeless fetch, cached.** Commits only (`--filter=tree:0`): the pin from
# nifeos/kani and the tag from model-checking/kani, the stock authority, about 3 MB and 2 s cold
# (measured 2026-12-05 UTC). They go into a bare repository at `$KANI_PIN_CACHE` (default
# `~/.cache/nife-kani-history.git`), and a run whose pin and tag are already there touches no
# network. Asking GitHub's compare API instead lost: unauthenticated it allows 60 requests an hour
# per address, which shared CI runners exhaust, and it cannot answer offline at all. A fetch that
# fails with the commits still missing fails the check, naming what it could not reach.
#
# Selftest: helpers/kani-pin-check-selftest.sh, against local fixture repositories.
#
# Name: provisional (milestone 1230 (nife's patched riscv64 Kani is kept current)).

set -eu
tree="${1:-$(cd "$(dirname "$0")/.." && pwd)}"
pinfile="$tree/.kani-riscv64"
mirror="${KANI_PIN_MIRROR_URL:-https://github.com/nifeos/kani.git}"
stock="${KANI_PIN_STOCK_URL:-https://github.com/model-checking/kani.git}"
cache="${KANI_PIN_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/nife-kani-history.git}"
me=kani-pin-check

if [ ! -f "$pinfile" ]; then
	echo "$me: no .kani-riscv64; the riscv64 row builds stock Kani"
	exit 0
fi
version="$(tr -d '[:space:]' <"$tree/.kani-version")"
tag="kani-$version"
pin="$(grep -v '^#' "$pinfile" | tr -d '[:space:]')"
case "$pin" in
*[!0-9a-f]* | "") pin=bad ;;
esac
if [ "${#pin}" -ne 40 ]; then
	echo "$me: .kani-riscv64 must hold one full 40-hex commit outside its comments" >&2
	exit 1
fi

exc_re='^# Behind stock since [0-9]{4}-[0-9]{2}-[0-9]{2} \(UTC\): .+\.$'
claimed="$(grep -c '^# *Behind stock' "$pinfile" || true)"
valid="$(grep -cE "$exc_re" "$pinfile" || true)"
if [ "$claimed" -gt 1 ] || [ "$claimed" -ne "$valid" ]; then
	echo "$me: .kani-riscv64 needs at most one exception line, of the form" >&2
	echo "  # Behind stock since <YYYY-MM-DD> (UTC): <why>." >&2
	grep -n '^# *Behind stock' "$pinfile" >&2
	exit 1
fi

# Many worktrees share the cache and may fetch into it at once; a fetch that loses a ref lock is
# fine when the other one brought the commit, so presence is checked again rather than the exit.
export GIT_NO_LAZY_FETCH=1
g() { git --git-dir="$cache" "$@"; }
have() { g cat-file -e "$1^{commit}" 2>/dev/null; }
[ -d "$cache" ] || git init -q --bare "$cache"
if ! have "$pin"; then
	g fetch -q --filter=tree:0 --no-tags "$mirror" "$pin" 2>/dev/null || true
	g update-ref "refs/pins/$pin" "$pin" 2>/dev/null || true
	if ! have "$pin"; then
		echo "$me: cannot fetch the riscv64 pin $pin from $mirror (offline, or the commit is not there)" >&2
		exit 1
	fi
fi
if ! have "refs/tags/$tag"; then
	g fetch -q --filter=tree:0 --no-tags "$stock" "refs/tags/$tag:refs/tags/$tag" 2>/dev/null || true
	if ! have "refs/tags/$tag"; then
		echo "$me: cannot fetch the stock tag $tag from $stock (offline, or no such release)" >&2
		exit 1
	fi
fi

short="$(printf %.10s "$pin")"
if g merge-base --is-ancestor "refs/tags/$tag^{commit}" "$pin"; then
	if [ "$valid" -eq 1 ]; then
		echo "$me: nifeos/kani@$short holds $tag, so its exception is stale; delete this line:" >&2
		grep -nE "$exc_re" "$pinfile" >&2
		exit 1
	fi
	echo "$me: nifeos/kani@$short holds $tag"
elif [ "$valid" -eq 1 ]; then
	echo "$me: nifeos/kani@$short is behind $tag, by the recorded exception:"
	grep -E "$exc_re" "$pinfile"
else
	echo "$me: the riscv64 Kani pin nifeos/kani@$short does not contain stock $tag (.kani-version)." >&2
	echo "  Move .kani-riscv64 to a commit that holds the tag (script/kani-riscv64-bump), or record" >&2
	echo "  why it is behind on one line: # Behind stock since <YYYY-MM-DD> (UTC): <why>." >&2
	exit 1
fi
