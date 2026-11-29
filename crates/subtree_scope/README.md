# subtree_scope

[![check](https://github.com/partsfoundry/subtree_scope/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/partsfoundry/subtree_scope/actions/workflows/ci.yml?query=branch%3Amain)
[![proofs](https://github.com/partsfoundry/subtree_scope/actions/workflows/proofs.yml/badge.svg?branch=main)](https://github.com/partsfoundry/subtree_scope/actions/workflows/proofs.yml?query=branch%3Amain)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](https://github.com/partsfoundry/subtree_scope#license)
[![minimum Rust version](https://img.shields.io/badge/rust-1.88%2B-blue.svg)](https://github.com/partsfoundry/subtree_scope/blob/main/Cargo.toml)

What a subtree grant reaches, decided in one place that a file server links and a prover checks.
A subtree grant is a directory and everything a path can reach beneath it. A server that confines
its clients resolves every path through `walk` and every handle through `admit`. The walk refuses
`..` and `.`, never follows a symbolic link and never crosses a mount point, so a path only goes
down and stays on one filesystem.

The crate touches no filesystem. The server passes a `lookup` closure that finds a name in a
directory and says what it is, and the crate decides what each answer allows. A `Bindings` table
scopes each client: a badge, the number a request carries to name its client channel, is open,
bound to one directory, sync-only or revoked.

The crate is `no_std`, depends only on `file_system_contract` for its rights arithmetic, and is
dual licensed `MIT OR Apache-2.0`. Six Kani harnesses prove its properties, and each carries a
falsification patch that shows what turns it red.

## EXAMPLES

A server binds badge 2 to its directory handle 40, then serves that client a path. The toy tree
has a root (node 0) holding a directory `a` (node 1) and a symbolic link `s` (node 3).

```rust
use file_system_contract::directory::{self, Rights};
use file_system_contract::file_system::ROOT;
use subtree_scope::{admit, walk, Bindings, Handle, NodeKind, Refusal};

let lookup = |node: u64, name: &[u8]| match (node, name) {
    (40, b"a") => Ok((1, NodeKind::Directory)),
    (40, b"s") => Ok((3, NodeKind::Symlink)),
    _ => Err(Refusal::NotFound),
};

// The open caller (badge 0) scopes badge 2 to directory handle 40.
let mut table = Bindings::<4>::new();
table.bind(0, 2, 40).unwrap();

// The client names `ROOT`, and the server reads it as the grant's directory.
let start = admit(table.binding(2), 2, Handle(ROOT), None).unwrap();
assert_eq!(start, 40);

// A walk stops before the last name and hands it back for the verb to resolve.
let rights = Rights::root(directory::rights::ALL);
let (node, _rights, last) = walk(start, rights, b"a/notes.txt", directory::rights::READ, lookup).unwrap();
assert_eq!((node, last), (1, &b"notes.txt"[..]));

// `..`, a symbolic link and another client's handle all stay out of reach.
assert_eq!(walk(start, rights, b"../x", directory::rights::READ, lookup).unwrap_err(), Refusal::Malformed);
assert_eq!(walk(start, rights, b"s/x", directory::rights::READ, lookup).unwrap_err(), Refusal::Symlink);
assert_eq!(admit(table.binding(2), 2, Handle(7), Some(1)), Err(Refusal::NotYours));

// Revocation hands back the root to close, and the badge reaches nothing after.
assert_eq!(table.unbind(0, 2), Ok(Some(40)));
assert_eq!(admit(table.binding(2), 2, Handle(ROOT), None), Err(Refusal::NotYours));
```

Each refusal answers with one error number from the Portable Operating System Interface (POSIX)
numbering that Linux uses:

| Refusal | Error | Number |
|---|---|---|
| `Malformed`: empty, `.`, `..`, a `/` or a zero byte | `EINVAL` | 22 |
| `NotFound`, or a directory the grant may not descend into | `ENOENT` | 2 |
| `NotADirectory` | `ENOTDIR` | 20 |
| `IsADirectory` | `EISDIR` | 21 |
| `Narrowed` and `Refused` | `EPERM` | 1 |
| `Symlink` | `ELOOP` | 40 |
| `MountCrossing` | `EXDEV` | 18 |
| `NotYours` | `EBADF` | 9 |

## What is proven

Six Kani harnesses in `src/lib.rs` drive the real `walk`, `admit` and `Bindings`:

- Every step a walk takes is one name: never empty, never `.` or `..`, and never holding a `/` or a
  zero byte. So no path goes up, and no step names two things at once.
- A walk asks for every component before the last `/`, in order, and for nothing else.
- A walk never widens its rights, never follows a symbolic link and never crosses a mount point.
- A bound badge reaches its own root and the handles it minted, and nothing else. A revoked or
  sync-only badge reaches no handle.
- Over any sequence of binds and unbinds by any callers, a badge once bound never becomes open
  again, a bound caller changes no binding, and nobody binds badge 0.
- A badge past the end of the table is never open, whatever the table binds.

Unit tests, not proofs, cover the `NotFound` and `Narrowed` refusals and the error numbers.

## Building and testing

```sh
cargo test
rustup target add aarch64-unknown-none-softfloat riscv64imac-unknown-none-elf x86_64-unknown-none
cargo build --lib --target aarch64-unknown-none-softfloat
cargo build --lib --target riscv64imac-unknown-none-elf
cargo build --lib --target x86_64-unknown-none
```

The crate has no features, so a plain `cargo test` runs every unit test and doctest, this README's
example among them.

### Running the proofs

Install Kani first: run `cargo install --locked
kani-verifier --version 0.68.0`, then `cargo kani setup`. Setup downloads a model checker and the
Rust toolchain Kani pins, so it needs network access. Then run every harness:

```sh
cargo kani
```

The six harnesses take about 18 minutes and peak near 5.6 gigabytes of memory, as
`/usr/bin/time -v cargo kani` measured on a shared 80-core x86_64 host. The three walk harnesses
take nearly all of it, and `a_step_is_one_name` alone takes about nine minutes. To run one harness, give its full path, because `--exact` refuses a bare name:

```sh
cargo kani --harness proofs::a_step_is_one_name --exact
```

A passing run prints lines that look alarming and mean nothing. Two are warnings, `use of an
unstable feature` and `Found the following unsupported constructs`. The rest are the `aborting path
on assume(false)` lines for paths Kani discards on purpose, and checks described as unreachable
code. The answer is the last line, `Complete - 6 successfully verified harnesses, 0 failures, 6
total.`, and `cargo kani` exits 0.

### Running one falsification patch

Each file in `falsifications/` applies a small defect that turns its harness red. This one makes
`is_name` forget `..`:

```sh
patch -p1 --no-backup-if-mismatch < falsifications/proofs.a_step_is_one_name.patch
cargo kani --harness proofs::a_step_is_one_name --exact
patch -R -p1 --no-backup-if-mismatch < falsifications/proofs.a_step_is_one_name.patch
```

The failing run prints
`Failed Checks: assertion failed: !step.is_empty() && step != b"." && step != b".."` and
`VERIFICATION:- FAILED`. It ends with
`Complete - 0 successfully verified harnesses, 1 failures, 1 total.`, and `cargo kani` exits 1.
Each patch's opening lines name the check it expects to fail.

## BUGS

- A badge names a client channel and a grant at once, and this crate cannot see when a channel's
  holder exits. The caller must not hand a revoked badge to a new client while its old holder can
  still send, or the old holder reaches the new grant.
- The server must be memory-safe and must route every path through `walk`, every last step through
  `check_landing` and every handle through `admit`. A path the server resolves on its own escapes
  every rule here.
- The proofs are bounded: paths of up to five bytes over `/`, `.`, a letter and the zero byte, a
  table of three badges, and sequences of four binds and unbinds. No loop changes its behavior past
  these bounds, but that claim rests on reading the code, not on a proof.

## How it differs from openat2 and cap-std

Both confine path resolution beneath a directory, and both read paths that this crate refuses.

[`openat2(2)`](https://man7.org/linux/man-pages/man2/openat2.2.html) is a Linux system call, so
the kernel enforces it on a real filesystem. Its `RESOLVE_BENEATH` flag fails the call when any
component of the resolution is not a descendant of the starting directory, and it rejects
absolute paths and absolute symbolic links. A `..` or a relative link that stays beneath still
resolves. `RESOLVE_NO_SYMLINKS` refuses every link with `ELOOP`, and `RESOLVE_NO_XDEV` refuses a
mount crossing with `EXDEV`. This crate's walk behaves like all three flags together, with one
difference: it refuses every `..` with `EINVAL`, even one that would stay beneath. The man page
lists `EAGAIN` for a race in which the kernel cannot rule out an escape through `..`; a walk here
never resolves `..`, so it has no such case.

[`cap-std`](https://github.com/bytecodealliance/cap-std) gives a Rust program a `Dir` type whose
methods open only paths beneath it, using `openat2` on Linux 5.6 and newer. It follows a symbolic
link as long as the link stays within the `Dir`, and it always refuses a link to an absolute path.
A `..` or a link that leads out returns `PermissionDenied`. Its README says that `cap-std` is not
a sandbox for untrusted Rust code: it protects a program from hostile path names, not from its own
code.

This crate is neither a system call nor a file API. A server calls it to decide, for each client,
what that client's paths and handles reach. It adds what neither of the others has: the badge
table that binds, scopes and revokes each client, and Kani proofs of the walk and the table. It
gives up symbolic links inside a grant and every `..` in exchange for a rule small enough to prove.

## Minimum Rust version

Rust 1.88. To check it, install the toolchain and its bare-metal targets, then run the tests and
the three bare-metal builds with `+1.88`:

```sh
rustup toolchain install 1.88 --profile minimal
rustup target add --toolchain 1.88 aarch64-unknown-none-softfloat riscv64imac-unknown-none-elf x86_64-unknown-none
cargo +1.88 test
cargo +1.88 build --lib --target aarch64-unknown-none-softfloat
cargo +1.88 build --lib --target riscv64imac-unknown-none-elf
cargo +1.88 build --lib --target x86_64-unknown-none
```

## License

Licensed under either of the MIT license (`LICENSE-MIT`) or the Apache License, Version 2.0
(`LICENSE-APACHE`), at your option.
