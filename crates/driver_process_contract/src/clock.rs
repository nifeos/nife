//! The clock service's process layout: where it finds the clock page and the registers of the
//! real-time clock (RTC), and the word its startup report opens with. Linked by the service, by the
//! progenitor's tree plan that builds it on a real boot, and by the kernel, which still builds it
//! for the system tests.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-clock.

use moho_abi::layout::PAIR_PAGES;

/// The clock page, mapped read/write: the service is its only setter (DECISIONS §43 (reading the
/// clock is a page, setting it is a page you may write)).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-clock.
pub const PAGE_VIRTUAL_ADDRESS: u64 = PAIR_PAGES.page(0x00c0_0000).start();

/// The RTC's register page, device memory, mapped only on a machine whose RTC is one (an Arm
/// PrimeCell RTC, `real_time_clock::PL031`, or a Goldfish RTC). The x86 complementary
/// metal-oxide-semiconductor (CMOS) RTC is two I/O ports and maps nothing.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-clock.
pub const REGISTERS_VIRTUAL_ADDRESS: u64 = PAIR_PAGES.page(0x00d0_0000).start();

/// The startup report's first word, `[READY, state, wall_nanoseconds]`, so whoever reads the
/// report endpoint knows the clock is speaking.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-clock.
pub const READY: u64 = 0x_c10c_c0de;
