# helpers/blocked-by.sh: parse a pull request body's `Blocked-by:` line into pull request numbers.
#
# There is no shebang because this file is sourced, not run, the same reason
# helpers/branch-name-check.sh has none: it exists to be read into another script's shell rather
# than spawn its own.
# shellcheck shell=sh
#
# The convention: a pull request body carries one line naming what it is sequenced behind,
# `Blocked-by: #N` or `Blocked-by: #N, #M, ...`. Two consumers read it. `helpers/merge-drain.sh`'s
# admission hold (nifeos/record:notes/merge-queue.md, "`Blocked-by: #N`: a hold that releases itself",
# 2026-08-18) holds a non-draft pull request out of the queue until every listed number merges or
# is reported closed. The draft-unblock pass (2026-09-27, calef's fix for #1289: it was paused
# waiting on #1288, #1288 merged an hour later, and nobody resumed #1289 for two days because a
# pause recorded only in prose has no mechanism behind it) labels a paused DRAFT `unblocked` and
# comments once the same condition holds.
#
# Both need every number on the line, not only the first: a pull request sequenced behind two
# others could previously say so only once (nifeos/record:notes/merge-queue.md's BUGS section recorded this as an
# accepted limitation). Pulling the parser into its own file, sourced by both consumers and by a
# selftest that touches no `gh` call, is what makes fixing that a one-place change instead of two.
#
# Name: provisional, minted 2026-09-27 pulling `blocked_by` out of merge-drain.sh. `nife_` prefixed
# in the family of `nife_check_branch_name_shape`, the other sourced-not-run helper whose function
# needed a namespace because it is read into a caller's own shell rather than called through a
# subprocess boundary.

# nife_blocked_by <body>
#
# Prints one blocker per line, in the order written, read from the first line containing
# "Blocked-by:" (case-insensitive on the key, matching a person's typing rather than a regex's idea
# of capitalization). Prints nothing if no such line exists.
#
# Three forms are read, and may be mixed on the one line:
#   `#N`                       a bare number, a pull request in nife itself; printed as `N`.
#   `owner/repo#N`             a pull request or issue in another repository; printed as `owner/repo#N`.
#   `https://github.com/owner/repo/pull/N` (or `/issues/N`), the URL a person pastes; printed as
#                              `owner/repo#N`.
# A bare number is never read as belonging to another repository, and `partsfoundry/static_elf#16`
# is never read as nife's #16 (nife#4663 was labelled `unblocked` too early that way).
#
# Only the first matching LINE is read. A second "Blocked-by:" lower in the body is not
# accumulated, so every blocker a pull request is sequenced behind belongs on the one line:
# `Blocked-by: #1347, owner/repo#12`, or space separated, because the blockers are found with
# `grep -o` rather than split on a comma.
nife_blocked_by() {
	line=$(printf '%s' "$1" | grep -i -m1 'blocked-by:') || return 0
	[ -n "$line" ] || return 0
	printf '%s\n' "$line" |
		sed -E 's#https?://github\.com/([A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+)/(pull|issues)/([0-9]+)#\1\#\3#g' |
		grep -o -E '([A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+)?#[0-9]+' |
		sed -E 's/^#//'
}

# nife_blocker_repo <ref> <default-repo>: the repository a blocker printed by nife_blocked_by lives in.
nife_blocker_repo() {
	case "$1" in
	*/*#*) printf '%s\n' "${1%#*}" ;;
	*) printf '%s\n' "$2" ;;
	esac
}

# nife_blocker_number <ref>: the number of a blocker printed by nife_blocked_by.
nife_blocker_number() {
	printf '%s\n' "${1#*#}"
}
