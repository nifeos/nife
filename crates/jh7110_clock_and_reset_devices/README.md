# jh7110_clock_and_reset_devices

[![check](https://github.com/partsfoundry/jh7110_clock_and_reset_devices/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/partsfoundry/jh7110_clock_and_reset_devices/actions/workflows/ci.yml?query=branch%3Amain)
[![proofs](https://github.com/partsfoundry/jh7110_clock_and_reset_devices/actions/workflows/proofs.yml/badge.svg?branch=main)](https://github.com/partsfoundry/jh7110_clock_and_reset_devices/actions/workflows/proofs.yml?query=branch%3Amain)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](https://github.com/partsfoundry/jh7110_clock_and_reset_devices#license)
[![minimum Rust version](https://img.shields.io/badge/rust-1.88%2B-blue.svg)](https://github.com/partsfoundry/jh7110_clock_and_reset_devices/blob/main/Cargo.toml)

Which StarFive JH7110 clocks and resets each device needs, and the walk that brings one device up.
The table finds a device by the physical address its own registers start at. The crate is `no_std`,
with no unsafe code and no pointer: every read and store goes through a `Windows` the caller
implements.

It covers eight devices:

- the true random number generator (TRNG);
- both gigabit media access controllers (GMAC);
- both Secure Digital (SD) and Multi-Media Card (MMC) controllers;
- I2C5, the bus to the power management integrated circuit (PMIC);
- the pulse-width-modulation audio converter;
- the direct memory access (DMA) engine that feeds it.

Their words sit in three domains: the system top group (STG), system (SYS) and always-on windows. A
rate also reads the phase-locked loop (PLL) words of the SYS syscon.

A clock and reset server holds the chip's shared windows and acts for one device at a time.
`Device::at` turns a register base into the device. The device's methods touch its own clocks and
resets alone.

## EXAMPLES

```rust
use jh7110_clock_and_reset_devices::{Device, DEVICES, Part};

// The TRNG's register base, as the device tree's `reg` gives it.
let trng = Device::at(0x1600_c000).expect("the TRNG is in the table");
assert!(matches!(trng.parts, [Part::SystemTopGroup(_)]));
assert!(trng.rated_clock.is_none());

// A base the table does not hold is no device, and an index past the device's own is no clock.
assert!(Device::at(0x1000_0000).is_none());
assert!(trng.clock(u8::MAX).is_none());
assert_eq!(DEVICES.len(), 8);
```

## What is proven

Host tests drive every device's walk against arrays that behave as the silicon does. They cover
clocks before resets across domains, idempotence, an address that names no device and an index past
the device's own. They also cover no store outside the device's own words, and both set-rate
refusals. Nothing has run on silicon.

## BUGS

Each device's plan is a constant, never the device tree's `clocks` and `resets`. Five are
`jh7110_clock_and_reset`'s. The audio converter's and the DMA engine's are this crate's, numbered
from Linux's binding headers.

## Minimum Rust version

Rust 1.88.

## License

MIT OR Apache-2.0.
