# ledger_page_contract

The read-only page in which the spawn service writes a session's memory figures: its ceiling and
the pages charged against it, and the frames, threads, address spaces and rendezvous objects it
holds. `no_std`. The spawn service is the one writer; `free` and `slabtop` read it. Both link this
crate, so they agree on where each word lives, on the page's fixed virtual address and on its
version.

The page is never ambient: a program holds it only if its spawner passes it, and then maps it
read-only at `PAGE_VIRTUAL_ADDRESS`.

## The contract

- The interface is number 29 (`INTERFACE_ID`), versioned by breaking part and additions (`VERSION`).
- The page is `WORDS` words of eight bytes: the magic, the version, then one figure per word.
- A new figure is appended and raises the additions part; any other change to the layout raises the
  breaking part and re-mints the magic. The module documentation states the rule.

## EXAMPLES

```rust
use ledger_page_contract::{Ledger, WORDS, read};

let ledger = Ledger::from_usage(|record| 100 + record as i64).expect("every record answered");
let mut page = [0u64; WORDS];
ledger.write(&mut page);

let back = read(&page).expect("a page the spawn service wrote");
assert_eq!(back, ledger);
```

## What is proven

Nothing is proven with a model checker. The unit tests cover the round trip, the refusal of a wrong
magic and of every version word that cannot serve this build, and the reader's acceptance of a page
with more additions.

## Building and testing

```sh
cargo test
cargo build --lib --target x86_64-unknown-none   # also aarch64-unknown-none-softfloat, riscv64imac-unknown-none-elf
```

## BUGS

- The loader judges the `INTERFACES` note on the image path only; a program the spawn path takes
  from the boot archive is not judged (the first BUGS entry of milestone 0956 (the linked interfaces
  carry checkable versions)).
- The page is a snapshot: the words are not consistent with each other, and no sequence counter lets
  a reader detect a torn read.

## Minimum Rust version

Rust 1.88.

## License

Licensed under either of MIT (LICENSE-MIT) or Apache-2.0 (LICENSE-APACHE), at your option.
