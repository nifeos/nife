#!/bin/sh
#
# helpers/memory-available-mib.sh: the memory this process may still use, in MiB, on stdout.
#
#     helpers/memory-available-mib.sh
#
# One integer and nothing else, so a caller can divide by it. Two ceilings decide it, and the answer
# is the smaller:
#
#   - **The machine's.** Linux answers with `MemAvailable` from /proc/meminfo, which already nets out
#     the page cache a job cannot have. macOS has no such file: it adds the free, inactive and
#     speculative pages `vm_stat` reports, which is the memory it can give out without paging
#     anything back in.
#   - **The cgroup's, where it has one.** A process in a cgroup with a finite `memory.max` gets that
#     much and no more, however much the machine has free, and the kernel's out-of-memory killer ends
#     it at that limit and nowhere else. A lane's commands often run in a scope of their own, so this
#     is the number that matters when the two disagree: a run under a 4 GiB scope has 4 GiB even on a
#     machine with 128. Every ancestor's limit counts, since the smallest one binds.
#
# A section of `script/lint` is sized against this (helpers/lint-sections.sh, "Running sections side
# by side"), because the core count alone asked an 80-core host for 16 clippy sections at once and
# the kernel killed them for memory (nifeos/nife#4968).
#
# NIFE_LINT_MEMORY_MIB replaces the answer for helpers/lint-sections-selftest.sh, the way
# helpers/heavy_slot.py's NIFE_VERIFY_MEMORY_BYTES does for the Kani pool. A host where nothing can
# be read prints nothing and exits 1, and a caller keeps its own default rather than reading an
# empty number as no memory at all.
#
# Name: provisional, minted 2026-12-16 (UTC) by lane/4968-lint-jobs.

set -u

if [ -n "${NIFE_LINT_MEMORY_MIB:-}" ]; then
    printf '%s\n' "$NIFE_LINT_MEMORY_MIB"
    exit 0
fi

# What the machine has free, or empty.
machine_mib=""
if [ -r /proc/meminfo ]; then
    machine_mib=$(awk '$1 == "MemAvailable:" { printf "%d", $2 / 1024; exit }' /proc/meminfo)
fi
if [ -z "$machine_mib" ] && command -v vm_stat >/dev/null 2>&1 &&
    command -v sysctl >/dev/null 2>&1; then
    pagesize=$(sysctl -n hw.pagesize 2>/dev/null) || pagesize=4096
    case $pagesize in
    '' | *[!0-9]*) pagesize=4096 ;;
    esac
    machine_mib=$(vm_stat 2>/dev/null | awk -v ps="$pagesize" '
        /page size of/ { for (i = 1; i < NF; i++) if ($i == "of") { ps = $(i + 1) } }
        /^Pages free/ { gsub(/\./, "", $3); free = $3 }
        /^Pages inactive/ { gsub(/\./, "", $3); inactive = $3 }
        /^Pages speculative/ { gsub(/\./, "", $3); speculative = $3 }
        END { printf "%d", (free + inactive + speculative) * ps / 1048576 }')
    case $machine_mib in
    '' | *[!0-9]* | 0) machine_mib="" ;;
    esac
fi

# What this cgroup has left, or empty: the smallest finite limit on the walk from /sys/fs/cgroup
# down to this process's own cgroup, each measured against that cgroup's current charge.
cgroup_mib=""
if [ -r /proc/self/cgroup ]; then
    path=$(sed -n 's/^0:://p' /proc/self/cgroup)
    case $path in
    /*)
        rest=$path
        while [ -n "$rest" ]; do
            dir="/sys/fs/cgroup$rest"
            if [ -r "$dir/memory.max" ]; then
                limit=$(cat "$dir/memory.max" 2>/dev/null) || limit=max
                if [ "$limit" != max ] && [ -r "$dir/memory.stat" ]; then
                    # Anonymous memory is what the kernel cannot reclaim under pressure here; the
                    # file cache in the same cgroup (memory.current counts it) it drops first, so
                    # charging the run for the cache would read a healthy cgroup as full.
                    charged=$(awk '$1 == "anon" { print $2; found = 1; exit } END { if (!found) print 0 }' \
                        "$dir/memory.stat" 2>/dev/null) || charged=0
                    left=$(((limit - charged) / 1048576))
                    [ "$left" -ge 0 ] 2>/dev/null || left=0
                    if [ -z "$cgroup_mib" ] || [ "$left" -lt "$cgroup_mib" ]; then
                        cgroup_mib=$left
                    fi
                fi
            fi
            rest=${rest%/*}
        done
        ;;
    esac
fi

answer=$machine_mib
if [ -n "$cgroup_mib" ]; then
    if [ -z "$answer" ] || [ "$cgroup_mib" -lt "$answer" ]; then
        answer=$cgroup_mib
    fi
fi
if [ -n "$answer" ]; then
    printf '%s\n' "$answer"
    exit 0
fi

exit 1
