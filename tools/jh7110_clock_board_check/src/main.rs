//! Runs the `jh7110_clock_and_reset` crate's board checks on a VisionFive 2 and prints the results.
//!
//! U-Boot's `booti` enters it in S-mode with `a0` the hart id and `a1` the device tree, exactly as
//! it enters the kernel, so the board's network-first boot script serves it as `nife-vf2.img` with
//! no typing at the prompt. It powers the ISP and VOUT domains on through the PMU (issue 49), then
//! runs each bring-up plan in [`checks`] from a gated, reset-held start: `gmac0` through a
//! bring-up, a teardown and a second bring-up (issues 32 and 33), the SD/MMC and PCIe plans
//! (issue 32), the ISP and VOUT parents with the camera receiver and display controller through
//! a bring-up, a teardown and a second bring-up each (issues 33 and 49), and a rate section
//! that prices SYS, always-on, ISP and VOUT clocks from the words as firmware left them
//! (issue 36). Every
//! line is `board-check: <record> *<crc32>`, so the checker (`results.py`) can drop a line the
//! serial link damaged rather than misread it. When the run ends it parks the hart, and the board
//! needs a power cycle before the next run, unless the `self_reset` feature resets it.
//!
//! Name: provisional.

#![no_std]
#![no_main]

mod checks;
mod console;
mod device;
mod machine;
#[cfg(all(feature = "measure", not(feature = "model")))]
mod measure;
#[cfg(feature = "model")]
mod model;
#[cfg(all(feature = "self_reset", not(feature = "model")))]
mod watchdog;

#[cfg(feature = "self_reset")]
extern crate device_tree_blob as watchdog_tree;
#[cfg(feature = "self_reset")]
extern crate jh7110_clock_and_reset as watchdog_clocks;
