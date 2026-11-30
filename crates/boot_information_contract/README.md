# boot_information_contract

The page on which a kernel names every device it hands its first process, by kind, with the slots
of the capabilities it granted for each, and the boot facts that are not objects. `no_std`, no
dependencies, no `unsafe`. The kernel writes the page once, before the first process exists, and
grants it read-only at a fixed slot. The first process maps it, reads its devices from it, and knows
no slot number per device.

## The contract

- The page is one 4096-byte frame: a 16-byte header, then up to `MAXIMUM_RECORDS` (102) records of
  `RECORD_BYTES` (40) each. Every integer is little-endian.
- The header is `MAGIC` (the ASCII text `BOOTINF1`), the record count as a `u32`, and four reserved
  zero bytes. `VERSION` (1) is the digit the magic carries; a layout break bumps both in one change.
- A record is a `Kind` (`u32`), an instance (`u32`), a value word (`u64`), and three references by
  `Role` (registers, interrupt, direct memory access (DMA)), each a slot and a page count (`u32`
  and `u32`). A slot of `u32::MAX` means the record holds no reference in that role.
- An absent device has no record. A fact, such as `Kind::SEED_INSTRUCTION`, is a record with no
  references. An interrupt is named by the slot of its `Interrupt` capability.
- A kind number is never reused, and a reader skips the kinds it does not know, so a new kind is not
  a layout break. These kinds are not `startup_page_contract::WindowKind`s: that page lists windows
  by address, this one capabilities by slot, and the two number spaces are separate.
- `Writer::new(page)` writes the header; `Writer::push(record)` appends one record and keeps the
  count current, refusing a full page and the `u32::MAX` slot. `read_page(bytes)` returns a `Page`
  or a `Refused`: a short buffer, a page without the magic, another layout version, or a count the
  buffer cannot hold, including a count past `MAXIMUM_RECORDS` in a buffer longer than one frame.
- `INTERFACE_ID` (26) names this interface in a program's `INTERFACES` note. The page is part of
  nife's binary interface under §323 (the binary interface).

## EXAMPLES

```rust
use boot_information_contract::{Kind, Record, Refused, Role, Writer, read_page};

let mut page = [0u8; 4096];
let mut writer = Writer::new(&mut page).unwrap();
let serial_port = Record::new(Kind::CONSOLE_SERIAL_PORT, 0, 0)
    .with(Role::Registers, 7, 1)
    .with(Role::Interrupt, 8, 0);
writer.push(&serial_port).unwrap();
let read = read_page(&page).unwrap();
assert_eq!(read.find(Kind::CONSOLE_SERIAL_PORT, 0).unwrap().slot(Role::Interrupt), Some(8));
assert_eq!(read_page(&[0u8; 4096]).unwrap_err(), Refused::NotThisPage);
```

## What is proven

Two Kani harnesses, run by `script/verify`:

- `no_page_makes_the_reader_panic`: for any buffer up to a header and two records, `read_page`
  refuses it or yields exactly the records the header counts, all inside the buffer.
- `a_written_record_reads_back_equal`: any record the writer accepts reads back equal.

Each has a falsification patch in `falsifications/`. The host tests check the bytes of the layout,
each refusal, and that an unknown kind reads beside the known ones.

## Building and testing

```sh
cargo test
cargo build --lib --target x86_64-unknown-none   # also aarch64-unknown-none-softfloat, riscv64imac-unknown-none-elf
```

## BUGS

- One page bounds the records at 102. A machine with more devices than that needs a continuation,
  which is a new layout and a new `VERSION`.
- A reference carries a page count, but nothing checks it against the capability in its slot. The
  reader trusts its one writer, the kernel, for both.

## Minimum Rust version

Rust 1.88.

## License

Licensed under either of MIT (LICENSE-MIT) or Apache-2.0 (LICENSE-APACHE), at your option.
