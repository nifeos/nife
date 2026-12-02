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

/// **Which RTC the machine has**, discovered from the device tree's `compatible` (or, on `x86_64`,
/// the complementary metal-oxide-semiconductor (CMOS) clock behind two fixed I/O ports) and passed
/// to the clock service at spawn. These are the service's own values: no reader of the clock page
/// and no proposer sees them, so they live with the service's process layout rather than in
/// `clock_contract`.
///
/// The service could have keyed the register layout off `target_arch`, which is what the console
/// driver does for its universal asynchronous receiver-transmitter (UART). It does not, because the
/// RTC is where that shortcut runs out: the VisionFive 2 is riscv64 and has neither of these
/// devices, so a driver keyed on the instruction set would compile clean and read garbage on the
/// first real board. The binding is what the driver actually knows how to drive, so the binding is
/// what it is told. `CMOS` names a register map behind two I/O ports rather than behind a page, and
/// the service reads it the same way it reads the other two.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/pin-contract-release-review.
#[doc(alias = "RTC")]
pub mod real_time_clock {
    /// No RTC in the device tree. The clock service still runs and still serves proposals; it just
    /// starts out not knowing what time it is, which is a state the contract has.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by lane/pin-contract-release-review.
    pub const NONE: u64 = 0;
    /// `arm,pl031`, QEMU `virt` on aarch64 at `0x9010000`. One 32-bit register at offset 0, `DR`,
    /// reading **seconds** since the Unix epoch.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by lane/pin-contract-release-review.
    pub const PL031: u64 = 1;
    /// `google,goldfish-rtc`, QEMU `virt` on riscv64 at `0x101000`. Two 32-bit registers,
    /// `TIME_LOW` at 0 and `TIME_HIGH` at 4, together **nanoseconds** since the Unix epoch. Read
    /// `TIME_LOW` first: it latches `TIME_HIGH`, and reading them the other way round gives a value
    /// that is correct except across the low word's wrap, which is a bug that shows up once every
    /// four seconds and looks like a 4-second jump.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by lane/pin-contract-release-review.
    pub const GOLDFISH: u64 = 2;
    /// **The `x86_64` CMOS RTC**, a clock behind two fixed I/O ports, [`INDEX_PORT`] and
    /// [`DATA_PORT`], with no page. `PL031` and `GOLDFISH` name a register layout the clock
    /// service reads through a mapping it holds; this one names the two ports the service reads
    /// through one grant that covers both, which must allow writes because x86's I/O permission
    /// bitmap cannot permit `in` without `out`.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by lane/pin-contract-release-review.
    pub const CMOS: u64 = 3;

    /// The CMOS index port: write a register number here before reaching it at [`DATA_PORT`].
    /// The lower of the two ports a [`CMOS`] binding's grant covers.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by lane/pin-contract-release-review.
    pub const INDEX_PORT: u16 = 0x70;

    /// The CMOS data port: reads and writes the register [`INDEX_PORT`] last named.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by lane/pin-contract-release-review.
    pub const DATA_PORT: u16 = 0x71;
}
