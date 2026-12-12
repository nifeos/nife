# jh7110_watchdog

[![check](https://github.com/partsfoundry/jh7110_watchdog/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/partsfoundry/jh7110_watchdog/actions/workflows/ci.yml?query=branch%3Amain)
[![proofs](https://github.com/partsfoundry/jh7110_watchdog/actions/workflows/proofs.yml/badge.svg?branch=main)](https://github.com/partsfoundry/jh7110_watchdog/actions/workflows/proofs.yml?query=branch%3Amain)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](https://github.com/partsfoundry/jh7110_watchdog#license)
[![minimum Rust version](https://img.shields.io/badge/rust-1.88%2B-blue.svg)](https://github.com/partsfoundry/jh7110_watchdog/blob/main/Cargo.toml)

The logic of the watchdog timer in the StarFive JH7110, the RISC-V system-on-chip of the
VisionFive 2. It holds the register offsets, the arm, pet and disarm sequences, the arithmetic
that turns seconds into a count, and the device-tree query that finds the watchdog and its clocks
and resets. It never maps a register. You map the window and walk each sequence's `Access` values
with volatile loads and stores, in order. The crate is `no_std`, has no `unsafe` code, and its
tests run on the host.

The block follows the register layout of Arm's PrimeCell watchdog module, part `SP805`. It
counts down twice before it resets: the first zero raises an interrupt, and the second resets the
chip. So `load_for` halves the time you ask for. The block ignores a write until `UNLOCK_KEY`
is in the lock register, so each sequence writes the key first and locks the block again last.

## EXAMPLES

```rust
use jh7110_watchdog::{arm_sequence, load_for, reset_after_tenths, Access, CORE_CLOCK_HERTZ};

// A reset 60 seconds after the last pet, at the 24 MHz oscillator.
let load = load_for(60, CORE_CLOCK_HERTZ).expect("60 seconds fits the register");
assert_eq!(reset_after_tenths(load, CORE_CLOCK_HERTZ), 600);

// Walk the arm sequence against a register file in memory.
let mut window = [0u32; 0x1000 / 4];
for access in arm_sequence(load) {
    match access {
        Access::Write { offset, value } => window[offset / 4] = value,
        Access::Set { offset, mask } => window[offset / 4] |= mask,
        Access::Clear { offset, mask } => window[offset / 4] &= !mask,
    }
}
assert_eq!(window[jh7110_watchdog::LOAD / 4], load);
assert_eq!(window[jh7110_watchdog::CONTROL / 4], 0b11);
```

`discover` reads a flattened device tree with `device_tree_blob` and answers the window's
physical base and size, the binding that matched, and the node's clocks and resets as steps for
`jh7110_clock_and_reset`. It tries the mainline binding `starfive,jh7110-wdt` first, then the
vendor's `starfive,dskit-wdt`. A tree that names neither answers `None`, and there is no fixed
address to fall back on.

Before arming, a caller can check the clock. Read the count twice against a timer it trusts, pass
the readings to `measured_hertz`, and refuse to arm unless `rate_agrees` with `CORE_CLOCK_HERTZ`.

## What is proven

Nothing yet: the crate has no Kani harness. Its host tests pin the register layout, each
sequence, the timing arithmetic and discovery over three device trees.

## Building and testing

```sh
cargo build
cargo test
rustup target add riscv64imac-unknown-none-elf aarch64-unknown-none-softfloat x86_64-unknown-none
cargo build --lib --target riscv64imac-unknown-none-elf
```

The continuous integration builds the library for all three bare-metal targets above.

## Sources

- NetBSD's `sys/arch/riscv/starfive/jh7110_wdt.c` (revision 1.1) for the offsets, the control bits
  and the three sequences.
- Arm's `SP805` technical reference manual, document `DDI 0270`, for what each register does.
- NetBSD's `sys/arch/riscv/starfive/jh7110_clkc.c` (revision 1.8) for the core clock's parent and
  the clock numbers.
- The JH7110 technical reference manual for the clock's rate and the reset numbers.
- StarFive's U-Boot `jh7110.dtsi` for the vendor binding.

## BUGS

- It has run on one board, netbooted only. A reset back into a boot from the memory card is
  unseen. QEMU has no model of this block, so only a board tests the reset.
- The sources name no reset-cause register, so a second boot cannot tell that the watchdog ended
  the first.
- `CORE_CLOCK_HERTZ` is the clock tree's rate as the sources give it, not a reading; `rate_agrees`
  checks it against a measurement.
- A pet has run on hardware only with the count near full. Clearing a pending first expiry is
  unseen; it relies on `SP805` reloading the count when the interrupt is cleared.

## Minimum Rust version

Rust 1.88. Check it with `rustup toolchain install 1.88 --profile minimal`, then
`cargo +1.88 test` and `cargo +1.88 build --lib --target riscv64imac-unknown-none-elf`.

## License

Licensed under either of the MIT license (`LICENSE-MIT`) or the Apache License,
Version 2.0 (`LICENSE-APACHE`), at your option.
