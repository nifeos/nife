//! Runs the `jh7110_clock_and_reset` crate's board checks on a VisionFive 2 and prints the results.
//!
//! U-Boot's `booti` enters it in S-mode with `a0` the hart id and `a1` the device tree, exactly as
//! it enters the kernel, so the board's network-first boot script serves it as `nife-vf2.img` with
//! no typing at the prompt. It runs `gmac0` through a bring-up, a teardown and a second bring-up
//! (issues 32 and 33), the SD/MMC and PCIe plans (issue 32) and a SYS rate section; then powers
//! the ISP and VOUT domains on through the PMU (issue 49) and runs the ISP and VOUT parents with
//! the camera receiver and display controller through a bring-up, a teardown and a second bring-up
//! each (issues 33 and 49) from a gated, reset-held start, except that the two network-on-chip
//! ports stay as found; and prices SYS, always-on, ISP and VOUT clocks from the words as firmware
//! left them (issue 36). Every
//! line is `board-check: <record> *<crc32>`, so the checker (`results.py`) can drop a line the
//! serial link damaged rather than misread it. When the run ends it parks the hart, and the board
//! needs a power cycle before the next run, unless the `self_reset` feature resets it.
//!
//! Name: provisional.

#![no_std]
#![no_main]

mod checks;
#[cfg(all(feature = "clock_rate_probe", not(feature = "model")))]
mod clock_rate_probe;
mod console;
mod device;
mod machine;
#[cfg(feature = "model")]
mod model;
