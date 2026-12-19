#!/bin/sh
# shellcheck shell=sh
#
# helpers/fmt.sh: format every workspace boundary in a tree, or check that they are formatted.
#
#     helpers/fmt.sh [--root DIR] [--check] [--exclude PATH]...
#
# `cargo fmt` reaches one workspace. A tree with several (`tools/`, a `fuzz/`, a server that
# is its own workspace) needs one call per boundary, and a hand-written list of them goes stale the
# day somebody adds one: a boundary this gate does not reach is a boundary nothing reaches, so an
# unformatted file rides onto a green tree. So the boundaries are DERIVED: the root manifest, and
# every tracked `Cargo.toml` that declares a `[workspace]` table. `--exclude PATH` skips a manifest
# under PATH (repeatable); `vendor/` is always skipped, because a vendored tree is kept byte for
# byte as its pin holds it.
#
# **The call is `cargo fmt --manifest-path`, deliberately without `--all`.** One manifest selects
# every package in its own workspace either way, because the default selection is the workspace the
# manifest roots. What `--all` adds is a caller's *local path dependencies*, which can belong to a
# different workspace: in a tree that wraps a vendored engine, `--all` reaches the vendored source
# and asks a gate about code the tree keeps byte for byte.
#
# Formatting is rustfmt's decision, so this script names no rustfmt options: a caller's
# `rustfmt.toml` decides, and `--check` is the only flag added. There is no `--manifest-path`: a
# caller that wants one manifest formats it with cargo directly.
#
# Name: provisional, from nife's `script/fmt` and its "a gate does not reach across a workspace
# boundary" incidents; the derivation and the options are provisional.

set -eu

usage() {
	echo "usage: helpers/fmt.sh [--root DIR] [--check] [--exclude PATH]..." >&2
	exit 2
}

root=.
check=0
excludes=" "
while [ $# -gt 0 ]; do
	case "$1" in
	--root)
		[ $# -ge 2 ] || usage
		root="$2"
		shift 2
		;;
	--check)
		check=1
		shift
		;;
	--exclude)
		[ $# -ge 2 ] || usage
		excludes="$excludes${2%/}/ "
		shift 2
		;;
	-h | --help)
		usage
		;;
	*)
		echo "fmt: unknown option '$1'" >&2
		usage
		;;
	esac
done

[ -d "$root" ] || { echo "fmt: no such directory '$root'" >&2; exit 2; }
cd "$root"

manifests=""
for manifest in $(git ls-files -- '*Cargo.toml'); do
	case "/$manifest" in
	*/vendor/*) continue ;;
	esac
	skip=0
	for prefix in $excludes; do
		case "$manifest" in
		"$prefix"*) skip=1 ;;
		esac
	done
	if [ "$skip" = 1 ]; then continue; fi
	if [ "$manifest" = "Cargo.toml" ] || grep -q '^\[workspace\]' "$manifest" 2>/dev/null; then
		manifests="$manifests $manifest"
	fi
done

if [ -z "$manifests" ]; then
	echo "fmt: no workspace manifest under $root; refusing to pass over nothing" >&2
	exit 1
fi

args=""
[ "$check" = 0 ] || args="--check"
for manifest in $manifests; do
	echo "==> fmt: $manifest"
	# shellcheck disable=SC2086  # args is empty or one flag
	cargo fmt --manifest-path "$manifest" ${args:+-- $args}
done
