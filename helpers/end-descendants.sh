#!/bin/sh
#
# helpers/end-descendants.sh: end every process the calling script started. Sourced, not run.
#
#     . helpers/end-descendants.sh
#     end_descendants          # in a trap's handler, with HUP, INT and TERM already ignored
#
# helpers/lint-sections.sh and helpers/pre-push-fleet.sh call it. Their selftests hold it.
#
# BUGS: a process that moved itself under pid 1 before the call is not a descendant any more and
# keeps running.
#
# Name: provisional, minted 2026-12-03 (UTC) by lane/pre-push-signal, for the file and its functions.

# Every process this run started: the descendants of $$, read in one `ps` while the parent links are
# whole. The `ps` and this pipeline are among them and are gone by the time anything signals them.
descendants() {
    ps -A -o pid= -o ppid= | awk -v root=$$ '
        { parent[$1] = $2 }
        END {
            for (p in parent) {
                q = p
                for (hops = 0; hops < 100 && (q in parent) && q != root; hops++) q = parent[q]
                if (q == root && p != root) print p
            }
        }'
}
# Each process is stopped before any is ended, until a look finds no new one: a process that forks
# between the look and its end would leave a child under pid 1. A process that ignores TERM gets KILL.
end_descendants() {
    started=""
    looks=0
    while [ "$looks" -lt 20 ]; do
        new=""
        for p in $(descendants); do
            case " $started " in *" $p "*) continue ;; esac
            if kill -STOP "$p" 2>/dev/null; then new="$new $p"; fi
        done
        [ -n "$new" ] || break
        started="$started$new"
        looks=$((looks + 1))
    done
    for p in $started; do kill -TERM "$p" 2>/dev/null || :; done
    for p in $started; do kill -CONT "$p" 2>/dev/null || :; done
    tries=0
    while [ "$tries" -lt 20 ]; do
        left=""
        for p in $started; do
            if kill -0 "$p" 2>/dev/null; then left="$left $p"; fi
        done
        [ -n "$left" ] || break
        sleep 0.1
        tries=$((tries + 1))
    done
    for p in $left; do kill -KILL "$p" 2>/dev/null || :; done
}
