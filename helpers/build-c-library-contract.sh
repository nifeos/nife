#!/usr/bin/env bash
# Build **the C library's contract program**, `fixtures/c/c_library_contract.c`, for the three nife
# targets (milestone 833 (the same storage benchmark on nife and Linux, by porting real fio), for
# the pieces fio 3.40 needed: `getrusage`, `basename`, `select`, `O_SYNC` and the refusals).
#
# It fetches nothing, unlike the foreign programs basalt packages. `cargo xtask test` runs this for
# the legs it boots (`xtask::farm::build_c_library_contract`), so `script/test` and the merge
# queue's kernel legs build the program and `system_tests/src/user/c_thread_tests.rs` runs it (milestone 869
# (the C library's headers cannot drift, and its contract is tested in nife)). The archive packs
# `target/c_library_contract/<triple>/c_library_contract` when it is on disk, so a boot that skips
# the build (`cargo xtask run`, a bench) carries what an earlier run built, or none, and then the
# test skips.
#
# Name: provisional, lane lane/fio-c-library-pieces, 2026-10-12 (UTC).
#
# Usage: helpers/build-c-library-contract.sh
#        NIFE_CONTRACT_TRIPLES="x86_64-unknown-nife" helpers/build-c-library-contract.sh   (one target)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CC="$("$ROOT/helpers/c-library-cc.sh")"
OUT="$ROOT/target/c_library_contract/obj"

for TRIPLE in ${NIFE_CONTRACT_TRIPLES:-aarch64-unknown-nife riscv64-unknown-nife x86_64-unknown-nife}; do
  mkdir -p "$OUT/$TRIPLE"
  # The flags come on two lines (target, then library), and `read` stops at the first newline.
  read -r -a CFLAGS <<< "$("$ROOT/helpers/c-library-cflags.sh" "$TRIPLE" | tr '\n' ' ')"
  echo "build-c-library-contract: compiling for $TRIPLE"
  "$CC" "${CFLAGS[@]}" -O2 -std=gnu11 -Wall -Werror \
    -c "$ROOT/fixtures/c/c_library_contract.c" -o "$OUT/$TRIPLE/c_library_contract.o"
  "$ROOT/helpers/build-c-program.sh" c_library_contract "$TRIPLE" "$OUT/$TRIPLE/c_library_contract.o"
done
