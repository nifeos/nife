# jh7110_clock_and_reset_devices

Which StarFive JH7110 clocks and resets each device needs, keyed by the physical address its own
registers start at, and the walk that brings one device up. `no_std`, no unsafe code, no pointer:
every read and store goes through a `Windows` the caller implements.

It covers seven devices: the true random number generator (TRNG), the first gigabit media access
controller (GMAC), both Secure Digital (SD) and Multi-Media Card (MMC) controllers, I2C5 (the bus
to the power management integrated circuit (PMIC)), the pulse-width-modulation audio converter and
the direct memory access (DMA) engine that feeds it. Their words sit in three domains, the system top
group (STG), system (SYS) and always-on windows, and a rate also reads the SYS syscon's
phase-locked loop (PLL) words.

A clock and reset server holds the chip's shared windows and answers each client for the device its
badge names. `Device::at` turns that badge into the device, and the device's methods touch its own
clocks and resets alone.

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
assert_eq!(DEVICES.len(), 7);
```

## What is proven

Host tests drive every device's walk against arrays that behave as the silicon does: clocks before
resets across domains, idempotence, a badge that names no device, an index past the device's own,
no store outside the device's own words, and both set-rate refusals. `answer`, the whole
dispatch of a request, is tested for the order of its refusals (badge, operation, then a malformed
request, each before any read or store) and for each reply word. Nothing has run on silicon.

## BUGS

Each device's plan is a constant, never the device tree's `clocks` and `resets`: five are
`jh7110_clock_and_reset`'s, and the audio converter's and the DMA engine's are this crate's, numbered
from Linux's binding headers.

## Minimum Rust version

Rust 1.88.

## License

MIT OR Apache-2.0.
