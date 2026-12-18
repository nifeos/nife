#!/bin/sh
# Print the apt packages of one group in a package list, or of every group, one per line and
# without repeats.
#
#     helpers/apt-packages.sh --list FILE                 every package
#     helpers/apt-packages.sh --list FILE qemu-runtime    one group's packages
#
# The list is text, one `<group> <package>...` per line; `#` lines and blank lines are comments.
# A caller keeps one file and reads every package through this, so what its scripts install is one
# list. Exits 1 for a group the file does not name, and 2 for a usage error.
#
# Name: provisional, minted within nife and shared from 2026-12-18 (UTC) for nifeos/record#619
# step 4. `apt-packages` for what it prints. calef has not named it.

set -eu

list=
group=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --list)
            [ "$#" -ge 2 ] || { echo "apt-packages: --list wants a file" >&2; exit 2; }
            list="$2"
            shift 2
            ;;
        --)
            shift
            break
            ;;
        -*)
            echo "apt-packages: unknown option '$1'" >&2
            exit 2
            ;;
        *)
            [ -z "$group" ] || { echo "apt-packages: one group at a time" >&2; exit 2; }
            group="$1"
            shift
            ;;
    esac
done
[ "$#" -eq 0 ] || { echo "apt-packages: unexpected argument '$1'" >&2; exit 2; }
[ -n "$list" ] || { echo "apt-packages: --list FILE names the package list" >&2; exit 2; }
[ -f "$list" ] || { echo "apt-packages: no such file '$list'" >&2; exit 2; }

out=$(awk -v group="$group" '
    /^#/ || NF == 0 { next }
    group == "" || $1 == group { found = 1; for (i = 2; i <= NF; i++) if (!seen[$i]++) print $i }
    END { if (!found) exit 1 }
' "$list") || {
    echo "apt-packages: no group '$group' in $list" >&2
    exit 1
}
echo "$out"
