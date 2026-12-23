#!/bin/sh
# shellcheck shell=sh
#
# helpers/coverage-floor.sh: fail when any file's line coverage is under the floor.
#
#     helpers/coverage-floor.sh <floor> <lcov.info> [exemptions.txt] [options]
#
# The floor is a per-file line, not a whole-crate average (one clean average hides one untested file
# behind nine tested ones). The report is lcov's `SF:`/`LF:`/`LH:` records; a file with zero
# executable lines is skipped, because there is nothing in it to cover. The optional exemptions file
# names paths one per line, relative to the repository root (the directory this runs in), for files
# that cannot reach the floor without a change the repository may not make. An exemption is a
# marked exception, so name the measured figure and the reason beside the path with a `#`. An entry
# whose file is missing from the report, or is at the floor after all, fails, so the list can only
# shrink. lcov names files by absolute path; the repository root is stripped from it first,
# after repeated slashes are collapsed to one.
#
# Options, all off by default so a caller that names none sees today's shape:
#
#   --skip-build-scripts   skip every `build.rs`. The uncovered lines of a build script are its
#                          failure paths, which a successful build never runs, so it can never
#                          reach a floor however well written it is.
#   --skip-missing-files   skip a report entry whose file no longer exists. A `target/` directory
#                          accumulates profile data, so a retired crate lingers in it at 0% long
#                          after it was deleted; a clean CI checkout never sees one.
#   --skip-prefix TEXT     skip every file whose path holds TEXT. Repeatable, silent, and meant for
#                          a set the caller derives (the crates that cannot run on the host), which
#                          is why an unused prefix is not an error: a derivation names paths the
#                          report may never carry.
#   --summary FILE         print the summary shape and write it to FILE: only failing files are
#                          named, then the minimum per-file figure as a decimal, the cohort bands,
#                          and how many files a floor of 85 or 90 would newly fail. The file's
#                          lines are `name value`, which a metrics job reads.
#
# Where the floor lives in a repository whose own coverage run builds the report, this is a helper
# so the reusable workflow stays readable and a caller can run the same check locally.
#
# Name: provisional, from the check nife's `script/coverage` carried; the options and the summary
# shape come from that caller and are provisional too.

set -eu

usage() {
	echo "usage: helpers/coverage-floor.sh <floor> <lcov.info> [exemptions.txt] [--skip-build-scripts] [--skip-missing-files] [--skip-prefix TEXT]... [--summary FILE]" >&2
	exit 2
}

floor=
lcov=
exempt=
skip_build=0
skip_missing=0
skip_prefixes=
summary=
while [ $# -gt 0 ]; do
	case "$1" in
	--skip-build-scripts)
		skip_build=1
		shift
		;;
	--skip-missing-files)
		skip_missing=1
		shift
		;;
	--skip-prefix)
		[ $# -ge 2 ] || usage
		# A prefix is written from the repository root; a leading slash, the shape an lcov path
		# holds, is stripped so one spelling works for both.
		skip_prefixes="$skip_prefixes ${2#/}"
		shift 2
		;;
	--summary)
		[ $# -ge 2 ] || usage
		summary="$2"
		shift 2
		;;
	-h | --help)
		usage
		;;
	-*)
		echo "coverage-floor: unknown option '$1'" >&2
		usage
		;;
	*)
		if [ -z "$floor" ]; then
			floor="$1"
		elif [ -z "$lcov" ]; then
			lcov="$1"
		elif [ -z "$exempt" ]; then
			exempt="$1"
		else
			usage
		fi
		shift
		;;
	esac
done
[ -n "$floor" ] && [ -n "$lcov" ] || usage
case "$floor" in
*[!0-9]*)
	echo "coverage-floor: the floor '$floor' is not a whole percentage" >&2
	exit 2
	;;
esac

[ -f "$lcov" ] || {
	echo "coverage-floor: no lcov report at $lcov" >&2
	exit 2
}

awk -v floor="$floor" -v exempt="$exempt" -v root="$(pwd -P)/" -v logical="$(pwd)/" \
	-v skip_build="$skip_build" -v skip_missing="$skip_missing" -v prefixes="$skip_prefixes" \
	-v summary="$summary" '
BEGIN {
	if (exempt != "") { while ((getline line < exempt) > 0) { sub(/ *#.*/, "", line); gsub(/^[ \t]+|[ \t]+$/, "", line); sub(/^\.\//, "", line); if (line != "") skip[line] = 1 } }
	npre = 0
	n = split(prefixes, pre, " ")
	for (i = 1; i <= n; i++) { if (pre[i] != "") pre[++npre] = pre[i] }
	# mktemp under a TMPDIR ending in `/` returns a path with `//`, and lcov copies it into SF:;
	# a shell may also keep one it inherits in PWD, so collapse runs of slashes on both sides.
	gsub(/\/+/, "/", root)
	gsub(/\/+/, "/", logical)
}
/^SF:/ {
	f = substr($0, 4)
	gsub(/\/+/, "/", f)
	if (index(f, root) == 1) f = substr(f, length(root) + 1)
	else if (index(f, logical) == 1) f = substr(f, length(logical) + 1)
}
/^LF:/ { lf = substr($0, 4) + 0 }
/^LH:/ { lh = substr($0, 4) + 0 }
/^end_of_record/ {
	if (lf > 0) {
		pct = int(lh * 100 / lf)
		keep = 1
		if (skip_missing && system("test -f '\''" f "'\''") != 0) keep = 0
		if (skip_build && f ~ /(^|\/)build\.rs$/) keep = 0
		for (i = 1; i <= npre; i++) if (index(f, pre[i])) keep = 0
		if (keep) {
			if (f in skip) {
				used[f] = 1
				if (pct >= floor) {
					printf "coverage-floor: %s is %d%%, at the floor of %d%%; remove its exemption\n", f, pct, floor
					bad = 1
				} else if (summary == "") {
					printf "%s %d%%, exempt\n", f, pct
				}
			} else {
				if (pct < floor) {
					printf "coverage-floor: %s is %d%%, under the floor of %d%%\n", f, pct, floor
					bad = 1
				} else if (summary == "") {
					printf "%s %d%%\n", f, pct
				}
				gated++
				if (gated == 1 || pct < min) { min = pct; min_file = f }
				if (pct < floor) { band_below++ }
				else if (pct < 85) { newly_85++; newly_90++; band_80++ }
				else if (pct < 90) { newly_90++; band_85++ }
				else if (pct < 95) { band_90++ }
				else if (pct < 100) { band_95++ }
				else { band_100++ }
			}
		}
	}
	f = ""; lf = 0; lh = 0
}
END {
	for (f in skip) if (!(f in used)) { printf "coverage-floor: %s is exempt but not in the report; remove its exemption\n", f; bad = 1 }
	if (summary != "") {
		if (gated == 0) { print "coverage-floor: no files in scope; is the lcov empty?"; exit 1 }
		printf "==> minimum per-file line coverage: %.1f%% (%s)\n", min, min_file
		printf "==> %d files gated. under %d%%: %d", gated, floor, band_below + 0
		printf ", %d-84.9%%: %d", floor, band_80 + 0
		printf ", 85-89.9%%: %d", band_85 + 0
		printf ", 90-94.9%%: %d", band_90 + 0
		printf ", 95-99.9%%: %d", band_95 + 0
		printf ", 100%%: %d\n", band_100 + 0
		printf "==> a floor of 85 newly fails %d of them; a floor of 90, %d\n", newly_85 + 0, newly_90 + 0
		# The summary is read by a metrics job, so it holds plain `name value` lines and no prose.
		printf "min_file_pct %.1f\n", min > summary
		printf "min_file %s\n", min_file > summary
		printf "files_gated %d\n", gated > summary
		printf "newly_fail_at_85 %d\n", newly_85 + 0 > summary
		printf "newly_fail_at_90 %d\n", newly_90 + 0 > summary
	}
	if (bad) { print "coverage-floor: a file is under the floor. Add tests, or lower the floor only with a reason the pull request records." > "/dev/stderr"; exit 1 }
	print "coverage-floor: every file meets the floor of " floor "%"
}' "$lcov"
