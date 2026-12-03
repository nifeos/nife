#!/bin/sh
# Build from a scratch copy of the pinned `file_system_contract`, for the sweeps that change one of
# its constants (bench/blk-transfer-sweep.sh and bench/transfer-size-sweep.sh).
#
#     . bench/patched-file-system-contract.sh     # from the repository's root
#     patch_file_system_contract <who>            # sets CONTRACT; restores on any exit
#     set_contract_constant <who> <file> <constant> <value>
#
# The crate is a git dependency, so there is no source in this tree to edit, and Cargo's checkout of
# it is shared by every worktree on the machine. This copies the package out of that checkout to
# CONTRACT and appends a `[patch]` naming the copy to `.cargo/config.toml`, which reaches each
# workspace the bench builds. A patch changes a lockfile, and `jig` and `mdr` build `--locked`, so
# every workspace's lockfile is refreshed here first. On exit, a signal included, the configuration
# and the lockfiles go back to the commit's and the copy is removed. It refuses to start if one of
# those files is already dirty, so it never restores over somebody else's edit.
#
# BUGS
#
# - A SIGKILL leaves the patch behind. `git checkout` of `.cargo/config.toml` and the lockfiles
#   undoes it, and helpers/patch-section-check.sh refuses the tree until then.
# - Every cargo command in this worktree uses the patched crate while a sweep runs.
#
# Name: provisional, minted 2026-12-03 (UTC) by lane/stale-sweeps, for the file and its functions.

CONTRACT_URL=https://github.com/partsfoundry/file_system_contract

contract_changed_files() {
    git ls-files -- .cargo/config.toml Cargo.lock '*/Cargo.lock' ':!vendor'
}

restore_file_system_contract() {
    if [ -n "${CONTRACT:-}" ]; then
        contract_changed_files | xargs git checkout --quiet --
        rm -rf "$CONTRACT"
        CONTRACT=
    fi
}

patch_file_system_contract() {
    if ! contract_changed_files | xargs git diff --quiet HEAD --; then
        echo "$1: .cargo/config.toml or a Cargo.lock has uncommitted changes; refusing to edit and restore over them" >&2
        exit 1
    fi
    pinned=$(cargo metadata --locked --format-version 1 | python3 -c '
import json, os, sys
for package in json.load(sys.stdin)["packages"]:
    if package["name"] == "file_system_contract" and sys.argv[1] in (package["source"] or ""):
        print(os.path.dirname(package["manifest_path"]))
' "$CONTRACT_URL")
    if [ ! -d "$pinned/src" ]; then
        echo "$1: file_system_contract is not a dependency on $CONTRACT_URL; nothing to patch" >&2
        exit 1
    fi

    trap restore_file_system_contract EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
    CONTRACT=$(mktemp -d -t file-system-contract)
    cp -R "$pinned/" "$CONTRACT"
    chmod -R u+w "$CONTRACT"
    printf '\n[patch."%s"]\nfile_system_contract = { path = "%s" }\n' "$CONTRACT_URL" "$CONTRACT" >>.cargo/config.toml

    for lock in $(contract_changed_files | grep 'Cargo\.lock$'); do
        cargo metadata --format-version 1 --manifest-path "$(dirname "$lock")/Cargo.toml" >/dev/null 2>"$CONTRACT/refresh.log" || {
            cat "$CONTRACT/refresh.log" >&2
            echo "$1: could not refresh $lock for the patched crate" >&2
            exit 1
        }
    done
}

# The constant, and only the constant. Anchored on the whole line so a comment mentioning it cannot
# be caught by it.
set_contract_constant() {
    sed -i '' "s|^pub const $3: usize = .*;|pub const $3: usize = $4;|" "$CONTRACT/$2"
    grep -q "^pub const $3: usize = $4;" "$CONTRACT/$2" || {
        echo "$1: could not set $3 to $4 in file_system_contract's $2" >&2
        exit 1
    }
}
