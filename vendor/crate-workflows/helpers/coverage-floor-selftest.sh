#!/bin/sh
# shellcheck shell=sh
#
# helpers/coverage-floor-selftest.sh: prove the per-file floor, the exemptions and each option.
#
#     helpers/coverage-floor-selftest.sh

set -eu
cd "$(dirname "$0")/.."
helper="$(pwd)/helpers/coverage-floor.sh"
work="$(mktemp -d "${TMPDIR:-/tmp}/coverage-floor-selftest.XXXXXX")"
trap 'rm -rf "$work"' EXIT
fail() { echo "coverage-floor-selftest: $*" >&2; exit 1; }

c="$work/tree"
mkdir -p "$c/src"
printf 'SF:%s/src/low.rs\nLF:10\nLH:5\nend_of_record\nSF:%s/src/high.rs\nLF:10\nLH:9\nend_of_record\n' \
	"$c" "$c" >"$c/lcov.info"

# The floor holds and fails on the file under it.
if (cd "$c" && sh "$helper" 85 lcov.info) >"$work/out" 2>"$work/err"; then fail "it passed a file under the floor"; fi
cat "$work/out" "$work/err" | grep -q 'src/low.rs is 50%' ||
	fail "the failure does not name the file and its figure"
(cd "$c" && sh "$helper" 50 lcov.info) >/dev/null || fail "it failed a tree at or above the floor"

# An exemption names a path from the repository root, with its figure and reason after a #.
printf './src/low.rs # 50%%, upstream code, unchanged\n' >"$c/exempt"
(cd "$c" && sh "$helper" 85 lcov.info exempt) >/dev/null || fail "it ignored a relative exemption"
printf 'src/low.rs # 50%%\nsrc/gone.rs # 0%%\n' >"$c/exempt"
if (cd "$c" && sh "$helper" 85 lcov.info exempt) >/dev/null 2>&1; then fail "it kept an exemption for a file not in the report"; fi
printf 'src/low.rs # 50%%\nsrc/high.rs # 90%%\n' >"$c/exempt"
if (cd "$c" && sh "$helper" 85 lcov.info exempt) >/dev/null 2>&1; then fail "it kept an exemption for a file at the floor"; fi
rm "$c/exempt"

# A TMPDIR ending in `/` makes mktemp return a path with `//` on some hosts, and lcov copies it
# into SF:; the root still strips, so a relative exemption matches the file.
d="$work//doubled"
mkdir -p "$d/src"
printf 'SF:%s/src/low.rs\nLF:10\nLH:5\nend_of_record\n' "$d" >"$d/lcov.info"
printf 'src/low.rs # 50%%, fixture\n' >"$d/exempt"
(cd "$d" && sh "$helper" 85 lcov.info exempt) >"$work/out" ||
	fail "a doubled slash in the SF path skipped a relative exemption"
grep -q '^src/low.rs 50%, exempt$' "$work/out" ||
	fail "a doubled slash in the SF path was not stripped from the root"
# A shell may keep a `//` it inherits in PWD, so a root reached through a symlink strips too.
ln -s doubled "$work/link"
printf 'SF:%s//link/src/low.rs\nLF:10\nLH:5\nend_of_record\n' "$work" >"$d/lcov.info"
(cd "$work/link" && env PWD="$work//link" sh "$helper" 85 lcov.info exempt) >/dev/null ||
	fail "a doubled slash in the inherited PWD was not stripped from the root"

# --skip-build-scripts: a build script never runs its failure paths, so it cannot reach a floor.
b="$work/build"
mkdir -p "$b/src"
printf 'SF:%s/src/lib.rs\nLF:10\nLH:9\nend_of_record\nSF:%s/build.rs\nLF:10\nLH:4\nend_of_record\n' "$b" "$b" >"$b/lcov.info"
if (cd "$b" && sh "$helper" 85 lcov.info) >/dev/null 2>&1; then fail "it passed a build script under the floor"; fi
(cd "$b" && sh "$helper" 85 lcov.info --skip-build-scripts) >/dev/null || fail "--skip-build-scripts did not skip build.rs"

# --skip-missing-files: a report entry whose file is gone is a stale profile, not a regression.
m="$work/missing"
mkdir -p "$m/src"
printf 'SF:%s/src/lib.rs\nLF:10\nLH:9\nend_of_record\nSF:%s/src/gone.rs\nLF:10\nLH:0\nend_of_record\n' "$m" "$m" >"$m/lcov.info"
if (cd "$m" && sh "$helper" 85 lcov.info) >/dev/null 2>&1; then fail "it passed a report entry whose file is gone"; fi
(cd "$m" && sh "$helper" 85 lcov.info --skip-missing-files) >/dev/null || fail "--skip-missing-files did not skip the stale entry"

# --skip-prefix: a derived set the caller names, silent and repeatable, and an unused one is fine.
p="$work/prefix"
mkdir -p "$p/src" "$p/crates/bare/src"
printf 'SF:%s/src/lib.rs\nLF:10\nLH:9\nend_of_record\nSF:%s/crates/bare/src/lib.rs\nLF:10\nLH:0\nend_of_record\n' "$p" "$p" >"$p/lcov.info"
(cd "$p" && sh "$helper" 85 lcov.info --skip-prefix /crates/bare/) >/dev/null || fail "--skip-prefix did not skip the derived set"
(cd "$p" && sh "$helper" 85 lcov.info --skip-prefix /crates/bare/ --skip-prefix /never/seen/) >/dev/null ||
	fail "an unused --skip-prefix was an error"
if (cd "$p" && sh "$helper" 85 lcov.info) >/dev/null 2>&1; then fail "it passed the derived set without the prefix"; fi

# --summary: failures only, the decimal minimum, the bands, and a plain file for a metrics job.
s="$work/summary"
mkdir -p "$s/src"
printf 'SF:%s/src/a.rs\nLF:10\nLH:10\nend_of_record\nSF:%s/src/b.rs\nLF:100\nLH:90\nend_of_record\nSF:%s/src/c.rs\nLF:100\nLH:80\nend_of_record\n' \
	"$s" "$s" "$s" >"$s/lcov.info"
(cd "$s" && sh "$helper" 80 lcov.info --summary floor.txt) >"$work/out" || fail "--summary failed the tree"
grep -q '^==> minimum per-file line coverage: 80.0% (src/c.rs)$' "$work/out" || fail "the summary does not print the decimal minimum: $(cat "$work/out")"
grep -q '^==> a floor of 85 newly fails 1 of them; a floor of 90, 1$' "$work/out" || fail "the summary does not price the higher floors: $(cat "$work/out")"
! grep -q '^src/a.rs 100%' "$work/out" || fail "--summary printed a passing file"
[ -f "$s/floor.txt" ] || fail "--summary wrote no file"
for line in 'min_file_pct 80.0' 'min_file src/c.rs' 'files_gated 3' 'newly_fail_at_85 1' 'newly_fail_at_90 1'; do
	grep -qx "$line" "$s/floor.txt" || fail "the summary file lacks '$line': $(cat "$s/floor.txt")"
done

# The default shape still prints every gated file, so the template's callers read what they read.
(cd "$c" && sh "$helper" 50 lcov.info) >"$work/out" || fail "the default shape failed a passing tree"
grep -qx 'src/high.rs 90%' "$work/out" || fail "the default shape stopped printing a passing file"

# Usage errors: a missing report, a floor that is not a number, an unknown option.
if (cd "$c" && sh "$helper" 85 absent.info) >/dev/null 2>&1; then fail "it passed a missing report"; fi
if (cd "$c" && sh "$helper" high lcov.info) >/dev/null 2>&1; then fail "it took a floor that is not a number"; fi
if (cd "$c" && sh "$helper" 85 lcov.info --nope) >/dev/null 2>&1; then fail "it took an unknown option"; fi

echo "coverage-floor-selftest: ok"
