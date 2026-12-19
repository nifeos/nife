//! What the kernel and the USB keyboard driver (`components/src/usb_keyboard_driver/`) agree on
//! about one xHCI controller: which pages of its register file the driver is mapped
//! ([`register_window`]), the three spawn words ([`Handoff`]), and how many pages of the DMA region
//! are the driver's ([`WORK_PAGES`], [`region_pages`]). The register and ring arithmetic is
//! `extensible_host_controller_interface`'s; this is nife's process plan on top of it, which the
//! 2026-10-25 names ruling moved out of that crate so it carries only the xHCI specification.
//!
//! The other half of the agreement is the driver's one bring-up report, which the kernel waits for
//! before the boot goes on: three words on a report endpoint, sent once, what the driver found
//! ([`KEYBOARD_FOUND`], [`NO_KEYBOARD_FOUND`], [`BRING_UP_FAILED`]) and then two words of detail.
//! The kernel prints a sentence from them; nothing else reads them. Ruled 2026-10-26 (UTC): the
//! report lives here, beside the handoff, until components break out into programs and crates of
//! their own, when it is expected to break out with them.
//!
//! Name: provisional, minted 2026-10-26 (UTC) by lane xhci-names-ratified, after the crate it
//! serves, as this crate's other modules are named.

use ::extensible_host_controller_interface::{Capabilities, PortNumber};
use moho_abi::layout::PAGE_BYTES;
use startup_page_contract::WindowKind;

/// **The boot-keyboard driver's DMA region layout**: how the kernel and the USB keyboard driver
/// lay out the structures they share with one xHCI controller, one page each from the region's
/// base, then one [`DEVICE_PAGES`](direct_memory_access::DEVICE_PAGES) page for each device the
/// driver holds a slot for. The pages through the last device page are the driver's own, which
/// is [`WORK_PAGES`] pages; the controller's scratchpad pages follow and are not mapped into the driver: it writes
/// their physical addresses into [`SCRATCHPAD_ARRAY`](direct_memory_access::SCRATCHPAD_ARRAY) and never touches them. An input-output
/// memory management unit (IOMMU), where there is one, confines the device to the whole region.
///
/// The `extensible_host_controller_interface` crate fixes no layout, so the layout is nife's
/// process plan and lives here. It assumes 4 KiB pages, bit 0 of the Page Size register, and a
/// driver that takes it refuses a controller without that bit.
///
/// Name: provisional, minted 2026-12-01 (UTC) by pin-xhci-pre6, after the module the crate
/// carried until 0.1.0-pre.5.
pub mod direct_memory_access {

    use moho_abi::layout::PAGE_BYTES;

    /// The device context base address array: one pointer per slot, entry 0 the scratchpad array.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by pin-xhci-pre6.
    pub const DEVICE_CONTEXT_ARRAY: u64 = 0;
    /// The command ring.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by pin-xhci-pre6.
    pub const COMMAND_RING: u64 = 1;
    /// The event ring's one segment.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by pin-xhci-pre6.
    pub const EVENT_RING: u64 = 2;
    /// The event ring segment table (one entry).
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by pin-xhci-pre6.
    pub const EVENT_SEGMENT_TABLE: u64 = 3;
    /// The input context, rewritten for each command that takes one.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by pin-xhci-pre6.
    pub const INPUT_CONTEXT: u64 = 4;
    /// The keyboard's interrupt `IN` transfer ring.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by pin-xhci-pre6.
    pub const INTERRUPT_RING: u64 = 5;
    /// The control transfers' data buffer: descriptors land here.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by pin-xhci-pre6.
    pub const CONTROL_BUFFER: u64 = 6;
    /// The interrupt transfers' buffers: one [`REPORT_SLOT`]-byte slot per queued report.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by pin-xhci-pre6.
    pub const REPORT_BUFFERS: u64 = 7;
    /// The scratchpad buffer array: one pointer per scratchpad page.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by pin-xhci-pre6.
    pub const SCRATCHPAD_ARRAY: u64 = 8;
    /// **The first of the device pages**, [`MAXIMUM_DEVICES`] of them: one for each device the
    /// driver holds a slot for, a hub or the keyboard. Each holds that device's output device
    /// context at [`DEVICE_CONTEXT_OFFSET_BYTES`], its endpoint 0 ring at [`CONTROL_RING_OFFSET_BYTES`], and,
    /// for a hub, its status change ring at [`STATUS_RING_OFFSET_BYTES`] and the buffer that ring fills
    /// at [`STATUS_BUFFER_OFFSET_BYTES`].
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
    pub const DEVICE_PAGES: u64 = 9;
    /// **How many devices the driver holds a slot for at once**: the keyboard and up to eight
    /// hubs above it, which reaches a keyboard behind any route of five hubs with three to spare
    /// for hubs beside them that hold no keyboard.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
    pub const MAXIMUM_DEVICES: u8 = 9;
    /// Where a device page holds the device's output device context: at most 32 contexts of 64
    /// bytes, so 2,048 bytes.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
    pub const DEVICE_CONTEXT_OFFSET_BYTES: u64 = 0;
    /// Where a device page holds endpoint 0's transfer ring, [`CONTROL_RING_ENTRIES`] entries.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
    pub const CONTROL_RING_OFFSET_BYTES: u64 = 2048;
    /// How many transfer request blocks endpoint 0's ring holds, its link included.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
    pub const CONTROL_RING_ENTRIES: u16 = 64;
    /// Where a hub's device page holds its status change endpoint's ring, [`STATUS_RING_ENTRIES`]
    /// entries.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
    pub const STATUS_RING_OFFSET_BYTES: u64 = 3072;
    /// How many transfer request blocks a hub's status change ring holds, its link included. The
    /// driver keeps one read queued.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
    pub const STATUS_RING_ENTRIES: u16 = 16;
    /// Where a hub's device page holds the buffer its status change reads land in: one bit per
    /// port and one for the hub, so at most 32 bytes for 255 ports.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
    pub const STATUS_BUFFER_OFFSET_BYTES: u64 = 3584;

    /// How many transfer request blocks a ring page holds, the last of a producer ring's being its link.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by pin-xhci-pre6.
    pub const RING_ENTRIES: u16 = 256;
    /// The byte stride of one report buffer, a cache line so no two transfers share one.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by pin-xhci-pre6.
    pub const REPORT_SLOT: u64 = 64;
    /// How many interrupt transfers the driver keeps queued, each into its own report slot. More than
    /// one, so a key arriving while the driver handles the last does not wait for a requeue.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by pin-xhci-pre6.
    pub const REPORTS_QUEUED: u16 = 4;
    /// Where the report buffers' page holds the keyboard's lights report, after the queued reports
    /// and in a slot of its own.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
    pub const LIGHTS_BUFFER_OFFSET_BYTES: u64 = REPORTS_QUEUED as u64 * REPORT_SLOT;

    /// The most scratchpad pages the scratchpad array's one page can name.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by pin-xhci-pre6.
    pub const MAXIMUM_SCRATCHPADS: u16 = 512;

    // The queued reports fit their page, the ring holds every one of them and its link, and the
    // scratchpad array's page names every scratchpad this layout accepts. Checked by the compiler, so
    // an edit to any one constant that breaks the others fails the build.
    const _: () = assert!(LIGHTS_BUFFER_OFFSET_BYTES + REPORT_SLOT <= PAGE_BYTES);
    // The lights report has a slot to itself, past every slot the controller writes a report into:
    // the first index after theirs or a later one, and on a slot's boundary.
    const _: () = assert!(LIGHTS_BUFFER_OFFSET_BYTES / REPORT_SLOT >= REPORTS_QUEUED as u64);
    const _: () = assert!(LIGHTS_BUFFER_OFFSET_BYTES.is_multiple_of(REPORT_SLOT));
    const _: () = assert!(REPORTS_QUEUED < RING_ENTRIES - 1);
    const _: () = assert!(MAXIMUM_SCRATCHPADS as u64 * 8 == PAGE_BYTES);
    // A device page's four parts follow each other without overlap and fit the page: the
    // largest device context, the control ring, the status ring and a 32-byte status buffer.
    const _: () = assert!(DEVICE_CONTEXT_OFFSET_BYTES + 32 * 64 <= CONTROL_RING_OFFSET_BYTES);
    const _: () = assert!(
        CONTROL_RING_OFFSET_BYTES + CONTROL_RING_ENTRIES as u64 * 16 <= STATUS_RING_OFFSET_BYTES
    );
    const _: () = assert!(
        STATUS_RING_OFFSET_BYTES + STATUS_RING_ENTRIES as u64 * 16 <= STATUS_BUFFER_OFFSET_BYTES
    );
    const _: () = assert!(STATUS_BUFFER_OFFSET_BYTES + 32 <= PAGE_BYTES);
}

/// **How many pages of the register file a driver can be mapped**: the bits of [`Handoff`]'s
/// register mask. 64 KiB, which is the BAR of every Intel xHCI this project has read about; a
/// larger BAR is mapped this far and no further, and [`register_window`] refuses a controller
/// whose needed registers lie beyond it.
///
/// Name: provisional (lane maintainer/split-parents-to-zero, 2026-10-13 UTC). Ruled 2026-10-26
/// (UTC), on #2760: max is spelled out, which refused `MAX_REGISTER_PAGES`.
pub const MAXIMUM_REGISTER_PAGES: u64 = 16;

/// The register file's entry on the startup page: up to [`MAXIMUM_REGISTER_PAGES`] pages, device
/// memory, with the pages the register mask leaves out unmapped.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/startup-page-spawners.
pub const REGISTER_KIND: WindowKind = WindowKind(10);
/// The work region's entry on the startup page: [`WORK_PAGES`] pages, normal memory.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/startup-page-spawners.
pub const WORK_KIND: WindowKind = WindowKind(11);

/// How many pages of the DMA region the driver is mapped: every page of
/// [`direct_memory_access`]'s layout, through its last device page. Scratchpad
/// page `n` is at page `WORK_PAGES + n`, and is not mapped.
///
/// Name: provisional (lane maintainer/split-parents-to-zero, 2026-10-13 UTC).
pub const WORK_PAGES: u64 =
    direct_memory_access::DEVICE_PAGES + direct_memory_access::MAXIMUM_DEVICES as u64;

/// The region's length in pages for a controller asking for `scratchpads` pages.
///
/// Name: provisional (lane maintainer/split-parents-to-zero, 2026-10-13 UTC).
pub const fn region_pages(scratchpads: u16) -> u64 {
    WORK_PAGES + scratchpads as u64
}

/// The bytes of the operational registers that precede the first port's status set (xHCI 1.2
/// section 5.4).
const OPERATIONAL_REGISTER_BYTES: u64 = 0x400;

/// The bytes of one interrupter register set (xHCI 1.2 section 5.5.2).
const INTERRUPTER_BYTES: u64 = 0x20;

/// **The byte ranges a driver must reach, inclusive**: the capability and operational registers
/// through the last port's status set, interrupter 0, and every slot's doorbell. What
/// [`register_window`] checks the mapped pages against.
const fn needed_ranges(capabilities: &Capabilities) -> [(u64, u64); 3] {
    // A controller with no ports has no status set to reach, so the first range stops at the end
    // of the operational registers that precede the port sets.
    let last_status_set = match PortNumber::new(capabilities.maximum_ports()) {
        Some(last_port) => capabilities.port_status_and_control(last_port),
        None => None,
    };
    let last_register_byte = match last_status_set {
        Some(last_status_set) => last_status_set + 0x0f,
        None => capabilities.operational() + OPERATIONAL_REGISTER_BYTES - 1,
    };
    // Doorbell 0 and the doorbell of the last slot always exist, so the zero fallbacks never run.
    let (first_doorbell, last_doorbell) = match (
        capabilities.doorbell(0),
        capabilities.doorbell(capabilities.maximum_slots()),
    ) {
        (Some(first), Some(last)) => (first, last),
        _ => (0, 0),
    };
    [
        (0, last_register_byte),
        (
            capabilities.interrupter(0),
            capabilities.interrupter(0) + INTERRUPTER_BYTES - 1,
        ),
        (first_doorbell, last_doorbell + 3),
    ]
}

/// **Everything the driver is told at spawn**, and the whole of what it could not discover for
/// itself: where its DMA region is physically (a process knows only virtual addresses, and every
/// pointer the controller reads is physical), how many pages it is, and which register pages it
/// was mapped.
///
/// Name: provisional (lane maintainer/split-parents-to-zero, 2026-10-13 UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handoff {
    /// The DMA region's physical base. Page aligned.
    pub data_plane_physical_address: u64,
    /// The region's length in pages: [`WORK_PAGES`] plus the controller's scratchpads.
    pub direct_memory_access_pages: u32,
    /// The register pages mapped, [`register_window`]'s mask.
    pub registers: u16,
}

/// The spawn word's two fields share no bit (the page count, a `u32`, below bit 32; the register
/// mask, a `u16`, above it), which the compiler checks here; the mutation exclusion for
/// [`Handoff::pack`] names this constant. The constant-assertion lint is off on purpose: the
/// assertion is constant by construction, and the compiler checking it is its job.
///
/// Name: provisional, minted 2026-10-28 (UTC) by lane/954-remaining-crates.
#[allow(clippy::assertions_on_constants, clippy::eq_op)]
pub const THE_DIRECT_MEMORY_ACCESS_WORD_FIELDS_SHARE_NO_BIT: () =
    assert!(u32::MAX as u64 + ((u16::MAX as u64) << 32) == 0x0000_ffff_ffff_ffff);

impl Handoff {
    /// The three spawn words.
    ///
    /// Name: provisional (lane maintainer/split-parents-to-zero, 2026-10-13 UTC).
    pub const fn pack(&self) -> [u64; 3] {
        [
            self.data_plane_physical_address,
            self.direct_memory_access_pages as u64 | (self.registers as u64) << 32,
            0,
        ]
    }

    /// The three spawn words back, or `None` for words no kernel would have sent: an unaligned or
    /// zero base, a region too small for the layout, or a register mask without page 0 (which
    /// holds the capability registers the driver reads first).
    ///
    /// Name: provisional (lane maintainer/split-parents-to-zero, 2026-10-13 UTC).
    pub fn unpack(w: [u64; 3]) -> Option<Handoff> {
        let direct_memory_access_pages = u32::try_from(w[1] & 0xffff_ffff).ok()?;
        let registers = u16::try_from(w[1] >> 32).ok()?;
        let ok = w[0] != 0
            && w[0].is_multiple_of(PAGE_BYTES)
            && u64::from(direct_memory_access_pages) >= WORK_PAGES
            && registers & 1 != 0
            && w[2] == 0;
        ok.then_some(Handoff {
            data_plane_physical_address: w[0],
            direct_memory_access_pages,
            registers,
        })
    }
}

/// **Why a register window could not be drawn.**
///
/// Name: provisional (lane maintainer/split-parents-to-zero, 2026-10-13 UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowRefusal {
    /// A register the driver must reach (named by its byte offset) is past
    /// [`MAXIMUM_REGISTER_PAGES`] or past the end of the BAR.
    BeyondWindow {
        /// The register's byte offset into the BAR.
        offset: u64,
    },
    /// A register the driver must reach shares a page with the MSI-X table or pending-bit array,
    /// which the driver must never be mapped: whoever can write the table can aim the device's
    /// interrupt message anywhere.
    SharesTheInterruptPage {
        /// The register's byte offset into the BAR.
        offset: u64,
    },
}

/// **Which pages of the register file a confined driver is mapped**, as a mask (bit `n` is the
/// page at byte `n * 4096`), or why none can be.
///
/// Every page of the BAR up to [`MAXIMUM_REGISTER_PAGES`] is mapped except any page that overlaps a
/// `withheld` byte range, where the kernel passes the MSI-X table and pending-bit array. A page the
/// driver needs ([`Capabilities`]' registers through the last `PORTSC`, interrupter 0, every
/// doorbell) that is withheld or out of reach is refused.
///
/// # Examples
///
/// QEMU's `qemu-xhci` puts its MSI-X table in the fourth page of its 16 KiB register file, so a
/// driver is mapped the first three and never the fourth:
///
/// ```
/// use extensible_host_controller_interface::Capabilities;
/// use driver_process_contract::extensible_host_controller_interface::register_window;
///
/// // qemu-xhci's capability registers: 0x40 bytes of them, 64 slots, 16 interrupters, 8 ports,
/// // runtime at 0x1000, doorbells at 0x2000.
/// let capabilities = Capabilities::decode(0x0100_0040, 0x0800_1040, 0, 0x0000_7000, 0x2000, 0x1000);
/// let window = register_window(&capabilities, 0x4000, &[(0x3000, 0x3000 + 16 * 16), (0x3800, 0x3808)]);
/// assert_eq!(window, Ok(0b0111));
/// ```
///
/// Name: provisional (lane maintainer/split-parents-to-zero, 2026-10-13 UTC).
pub fn register_window(
    capabilities: &Capabilities,
    bar_size_bytes: u64,
    withheld: &[(u64, u64)],
) -> Result<u64, WindowRefusal> {
    let pages = (bar_size_bytes / PAGE_BYTES).min(MAXIMUM_REGISTER_PAGES);
    let mut mask = 0u64;
    for page in 0..pages {
        let (start, end) = (page * PAGE_BYTES, (page + 1) * PAGE_BYTES);
        if !withheld.iter().any(|&(a, b)| a < end && start < b) {
            mask |= 1 << page;
        }
    }
    // Every page each needed range touches, not just its two ends, so a range that spans a
    // withheld page is refused too. The offset named is the first needed byte on the bad page.
    for (first, last) in needed_ranges(capabilities) {
        for page in first / PAGE_BYTES..=last / PAGE_BYTES {
            let offset = first.max(page * PAGE_BYTES);
            if page >= pages {
                return Err(WindowRefusal::BeyondWindow { offset });
            }
            if mask & (1 << page) == 0 {
                return Err(WindowRefusal::SharesTheInterruptPage { offset });
            }
        }
    }
    Ok(mask)
}

/// Word 0: a boot keyboard is configured and its reports are queued. Word 1 is
/// [`keyboard_report`]'s
/// packing; word 2 is [`keyboard_route`]'s, the endpoint and the hubs between the port and the
/// keyboard.
///
/// Name: ratified 2026-10-25 (#2720). Refused `KEYBOARD` (the word reports that a keyboard was
/// found, not a keyboard).
pub const KEYBOARD_FOUND: u64 = 0x5542_0001;
/// Word 0: the controller runs, and no boot keyboard was found at bring-up. Word 1 is
/// [`ports_report`]'s
/// packing; word 2 is the last [`BringUpStep`] refused and its port.
/// The driver keeps watching for one being plugged in.
///
/// Name: ratified 2026-10-25 (#2720). Refused `NO_KEYBOARD` (the same reason as `KEYBOARD`).
pub const NO_KEYBOARD_FOUND: u64 = 0x5542_0002;
/// Word 0: the controller could not be brought up. Word 1 is the [`BringUpStep`]; word 2 its
/// detail.
///
/// Name: ratified 2026-10-25 (#2720). Refused `FAILED` (it did not say what failed).
pub const BRING_UP_FAILED: u64 = 0x5542_0003;

/// **Where bring-up or enumeration stopped**, as one byte a report can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
///
/// Name: ratified 2026-10-25 (#2720). Refused `Step` (it did not say a step of what).
pub enum BringUpStep {
    /// The controller did not halt when asked.
    HaltTimeout = 1,
    /// The controller did not finish its reset.
    ResetTimeout = 2,
    /// `PAGESIZE` does not offer 4 KiB pages.
    NoFourKibibytePages = 3,
    /// The controller wants more scratchpad pages than the region the kernel gave holds.
    RegionTooSmall = 4,
    /// The controller did not start running.
    RunTimeout = 5,
    /// `USBSTS` reported a host system or controller error.
    ControllerError = 6,
    /// A command got no completion.
    CommandTimeout = 7,
    /// A command completed with an error code (the detail).
    CommandFailed = 8,
    /// A port did not finish its reset.
    PortResetTimeout = 9,
    /// A port finished its reset and was not enabled.
    PortNotEnabled = 10,
    /// The port reported a speed this driver has no packet size for.
    UnknownSpeed = 11,
    /// A control transfer got no completion.
    TransferTimeout = 12,
    /// A control transfer failed with a completion code (the detail).
    TransferFailed = 13,
    /// The device descriptor was not one.
    BadDeviceDescriptor = 14,
    /// `bMaxPacketSize0` is not a size the specification allows at this speed.
    BadControlPacket = 15,
    /// The configuration had no boot keyboard; the detail is the refusal code the driver gives it.
    NotABootKeyboard = 16,
    /// The handoff words were not ones a kernel sends.
    BadHandoff = 17,
    /// A hub, or a port on one, could not be brought up; the detail is the refusal code the
    /// driver gives it.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
    HubFailed = 18,
    /// A device was found with no device page or slot left for it, or behind more hubs than a
    /// route names.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
    NoRoomForDevice = 19,
    /// A USB 3 hub port's link did not warm up.
    ///
    /// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
    HubPortWarmResetTimeout = 20,
    /// A USB 3 hub port's hot reset never finished.
    ///
    /// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
    HubPortHotResetTimeout = 21,
    /// A USB 3 hub port did not enable after its reset.
    ///
    /// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
    HubPortResetRecoveryFailed = 22,
}

impl BringUpStep {
    /// The step for a report byte, if it names one.
    ///
    /// Name: ratified 2026-10-25 (#2720). It kept its name.
    pub const fn from_code(code: u8) -> Option<BringUpStep> {
        Some(match code {
            1 => BringUpStep::HaltTimeout,
            2 => BringUpStep::ResetTimeout,
            3 => BringUpStep::NoFourKibibytePages,
            4 => BringUpStep::RegionTooSmall,
            5 => BringUpStep::RunTimeout,
            6 => BringUpStep::ControllerError,
            7 => BringUpStep::CommandTimeout,
            8 => BringUpStep::CommandFailed,
            9 => BringUpStep::PortResetTimeout,
            10 => BringUpStep::PortNotEnabled,
            11 => BringUpStep::UnknownSpeed,
            12 => BringUpStep::TransferTimeout,
            13 => BringUpStep::TransferFailed,
            14 => BringUpStep::BadDeviceDescriptor,
            15 => BringUpStep::BadControlPacket,
            16 => BringUpStep::NotABootKeyboard,
            17 => BringUpStep::BadHandoff,
            18 => BringUpStep::HubFailed,
            19 => BringUpStep::NoRoomForDevice,
            20 => BringUpStep::HubPortWarmResetTimeout,
            21 => BringUpStep::HubPortHotResetTimeout,
            22 => BringUpStep::HubPortResetRecoveryFailed,
            _ => return None,
        })
    }

    /// What a bench transcript prints for it.
    ///
    /// Name: ratified 2026-10-25 (#2720). Refused `describe` (it returns the sentence a transcript
    /// prints).
    pub const fn sentence(self) -> &'static str {
        match self {
            BringUpStep::HaltTimeout => "the controller did not halt",
            BringUpStep::ResetTimeout => "the controller did not finish its reset",
            BringUpStep::NoFourKibibytePages => "the controller does not take 4 KiB pages",
            BringUpStep::RegionTooSmall => {
                "the controller wants more scratchpad pages than it was given"
            }
            BringUpStep::RunTimeout => "the controller did not start running",
            BringUpStep::ControllerError => "the controller reported an internal error",
            BringUpStep::CommandTimeout => "a command was never completed",
            BringUpStep::CommandFailed => "a command failed",
            BringUpStep::PortResetTimeout => "a port reset never finished",
            BringUpStep::PortNotEnabled => "a port reset did not enable the port",
            BringUpStep::UnknownSpeed => "a device reported a speed with no packet size",
            BringUpStep::TransferTimeout => "a control transfer was never completed",
            BringUpStep::TransferFailed => "a control transfer failed",
            BringUpStep::BadDeviceDescriptor => {
                "a device sent something that is not a device descriptor"
            }
            BringUpStep::BadControlPacket => "a device declared an illegal control packet size",
            BringUpStep::NotABootKeyboard => {
                "the device is not a keyboard that speaks the boot protocol"
            }
            BringUpStep::BadHandoff => "the driver was handed words no kernel sends",
            BringUpStep::HubFailed => "a hub, or a port on one, could not be brought up",
            BringUpStep::NoRoomForDevice => {
                "a device was found with no room left for it, or behind too many hubs"
            }
            BringUpStep::HubPortWarmResetTimeout => "a USB 3 hub port's link did not warm up",
            BringUpStep::HubPortHotResetTimeout => "a USB 3 hub port's hot reset never finished",
            BringUpStep::HubPortResetRecoveryFailed => {
                "a USB 3 hub port did not enable after its reset"
            }
        }
    }
}

/// The report words' fields share no bit: a byte at 0:7, a byte at 8:15, and the 16-bit and
/// 32-bit fields the callers shift above bit 16, which the compiler checks here; the mutation
/// exclusions for [`keyboard_report`], [`ports_report`] and [`failure_report`] name this constant.
/// The constant-assertion lint is off on purpose: the assertion is constant by construction, and
/// the compiler checking it is its job.
///
/// Name: provisional, minted 2026-10-28 (UTC) by lane/954-remaining-crates.
#[allow(clippy::assertions_on_constants, clippy::eq_op)]
pub const THE_REPORT_WORD_FIELDS_SHARE_NO_BIT: () =
    assert!(0xffu64 + (0xff << 8) + (0xffff << 16) + (0xffff << 32) == 0x0000_ffff_ffff_ffff);

/// [`KEYBOARD_FOUND`]'s word 1: the port, its speed id, and the device's vendor and product ids.
///
/// Name: ratified 2026-10-25 (#2720). Refused `keyboard` (it packs a report word, not a keyboard).
pub const fn keyboard_report(port: u8, speed: u8, vendor: u16, product: u16) -> u64 {
    port as u64 | (speed as u64) << 8 | (vendor as u64) << 16 | (product as u64) << 32
}

/// [`keyboard_report`] back: `(port, speed, vendor, product)`.
///
/// Name: ratified 2026-10-25 (#2720). Refused `keyboard_of` (the same reason as `keyboard`).
pub const fn keyboard_report_of(w: u64) -> (u8, u8, u16, u16) {
    (w as u8, (w >> 8) as u8, (w >> 16) as u16, (w >> 32) as u16)
}

/// [`KEYBOARD_FOUND`]'s word 2: the device context index of the keyboard's interrupt endpoint
/// in the low byte, and above it the route string from the root port to the keyboard (xHCI 1.2
/// section 8.9): one hub port per four bits, the hub nearest the root port lowest, 0 for a
/// keyboard on the root port itself.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
pub const fn keyboard_route(endpoint: u8, route: u32) -> u64 {
    endpoint as u64 | ((route & 0xf_ffff) as u64) << 8
}

/// [`keyboard_route`] back: `(endpoint, route)`.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
pub const fn keyboard_route_of(w: u64) -> (u8, u32) {
    (w as u8, (w >> 8) as u32 & 0xf_ffff)
}

/// [`NO_KEYBOARD_FOUND`]'s word 1: how many root ports there are, how many had a device at the
/// scan,
/// and whether every port's connection had held still before it (`false`: the scan ran at the
/// debounce timeout, so its count is a moment, not a settled fact).
///
/// Name: ratified 2026-10-25 (#2720). Refused `ports` (it packs a report word, not ports).
pub const fn ports_report(ports: u8, connected: u8, settled: bool) -> u64 {
    ports as u64 | (connected as u64) << 8 | (settled as u64) << 16
}

/// [`ports_report`] back: `(ports, connected, settled)`.
///
/// Name: ratified 2026-10-25 (#2720). Refused `ports_of` (the same reason as `ports`).
pub const fn ports_report_of(w: u64) -> (u8, u8, bool) {
    (w as u8, (w >> 8) as u8, (w >> 16) & 1 != 0)
}

/// A step and its detail, packed for word 2 of [`NO_KEYBOARD_FOUND`] or word 1/2 of
/// [`BRING_UP_FAILED`]: the
/// step in the low byte, the port in the next, the detail above.
///
/// Name: ratified 2026-10-25 (#2720). Refused `refusal` (it packs where bring-up failed, and
/// `refusal` is `usb`'s word for something else).
pub const fn failure_report(step: BringUpStep, port: u8, detail: u32) -> u64 {
    step as u64 | (port as u64) << 8 | (detail as u64) << 16
}

/// [`failure_report`] back: `(step, port, detail)`, the step `None` for a byte that names none
/// (including 0, "nothing was refused").
///
/// Name: ratified 2026-10-25 (#2720). Refused `refusal_of` (the same reason as `refusal`).
pub const fn failure_report_of(w: u64) -> (Option<BringUpStep>, u8, u32) {
    (
        BringUpStep::from_code(w as u8),
        (w >> 8) as u8,
        (w >> 16) as u32,
    )
}

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests {
    extern crate std;
    use super::direct_memory_access::*;
    use super::*;

    fn qemu() -> Capabilities {
        Capabilities::decode(0x0100_0040, 0x0400_0840, 0, 0x0000_7000, 0x2000, 0x1000)
    }

    #[test]
    fn qemus_window_withholds_the_msix_page_and_nothing_else() {
        assert_eq!(
            register_window(&qemu(), 0x4000, &[(0x3000, 0x3100), (0x3800, 0x3808)]),
            Ok(0b0111)
        );
        // No MSI-X at all (a function delivering INTx): every page.
        assert_eq!(register_window(&qemu(), 0x4000, &[]), Ok(0b1111));
        // A withheld range is half open: one that ends where page 4 starts leaves page 4 mapped.
        assert_eq!(
            register_window(&qemu(), 0x5000, &[(0x3000, 0x4000)]),
            Ok(0b1_0111)
        );
    }

    /// **The refusal that makes the rule checkable**: a controller whose doorbells share a page
    /// with its MSI-X table cannot be handed to a driver at all, because mapping the doorbells
    /// would map the table.
    #[test]
    fn a_needed_register_on_the_interrupt_page_is_refused() {
        assert_eq!(
            register_window(&qemu(), 0x4000, &[(0x2000, 0x2100)]),
            Err(WindowRefusal::SharesTheInterruptPage { offset: 0x2000 })
        );
    }

    #[test]
    fn a_needed_register_beyond_the_bar_is_refused() {
        assert_eq!(
            register_window(&qemu(), 0x2000, &[]),
            Err(WindowRefusal::BeyondWindow { offset: 0x2000 })
        );
    }

    /// An Intel-shaped controller: a 64 KiB BAR, runtime at 0x2000, doorbells at 0x3000, the
    /// MSI-X table well above them. Values from the xHCI capability layout Intel's datasheets
    /// describe, not read from xenon (a bench step on xenon reads its own).
    #[test]
    fn a_sixty_four_kibibyte_bar_maps_sixteen_pages_less_the_table() {
        let capabilities =
            Capabilities::decode(0x0100_0080, 0x1a00_0840, 0, 0x0000_7000, 0x3000, 0x2000);
        let mask = register_window(&capabilities, 0x1_0000, &[(0xa000, 0xa000 + 16 * 8)]).unwrap();
        assert_eq!(mask, 0xffff & !(1 << 10));
    }

    #[test]
    fn the_handoff_round_trips_and_refuses_what_no_kernel_sends() {
        let h = Handoff {
            data_plane_physical_address: 0x4000_0000,
            direct_memory_access_pages: 19,
            registers: 0b0111,
        };
        assert_eq!(Handoff::unpack(h.pack()), Some(h));
        assert_eq!(Handoff::unpack([0x4000_0001, 19 | 7 << 32, 0]), None);
        assert_eq!(Handoff::unpack([0, 19 | 7 << 32, 0]), None);
        assert_eq!(Handoff::unpack([0x4000_0000, 3 | 7 << 32, 0]), None);
        assert_eq!(Handoff::unpack([0x4000_0000, 19 | 6 << 32, 0]), None);
    }

    /// A doorbell range that runs onto a withheld page is refused at the first needed byte on it,
    /// and so is a needed range that starts on one.
    #[test]
    fn a_needed_range_crossing_onto_a_withheld_page_is_refused() {
        // 64 slots of doorbells from 0x2f00 run to 0x3003, onto page 3.
        let capabilities = Capabilities::decode(0x0100_0040, 0x0400_0840, 0, 0, 0x2f00, 0x1000);
        assert_eq!(
            register_window(&capabilities, 0x4000, &[(0x3000, 0x3100)]),
            Err(WindowRefusal::SharesTheInterruptPage { offset: 0x3000 })
        );
    }

    /// QEMU's needed ranges, inclusive at both ends: through port 4's status set, the 32 bytes of
    /// interrupter 0, and the doorbells through slot 64's.
    #[test]
    fn the_needed_ranges_end_at_their_last_byte() {
        let capabilities = Capabilities::decode(0x0100_0040, 0x0400_0840, 0, 0, 0x2000, 0x1000);
        assert_eq!(
            needed_ranges(&capabilities),
            [(0, 0x47f), (0x1020, 0x103f), (0x2000, 0x2103)]
        );
    }

    /// A controller with no ports has no status set to reach, so the first range ends at the last
    /// byte of the operational registers: the 0x40-byte capability registers plus the 0x400 bytes
    /// that precede the port sets, less one.
    #[test]
    fn a_controller_with_no_ports_ends_its_first_range_at_the_operational_registers() {
        let capabilities = Capabilities::decode(0x0100_0040, 0x0000_0840, 0, 0, 0x2000, 0x1000);
        assert_eq!(needed_ranges(&capabilities)[0], (0, 0x43f));
    }

    /// **The layout both ends rely on**: every work page is used once and lies inside the work
    /// window the driver is mapped, and the scratchpad pages begin exactly where it ends, so the
    /// controller's private memory never overlaps a page the driver writes. A page constant moved
    /// onto another, or past `WORK_PAGES`, would hand the controller a ring the driver also uses
    /// as a buffer, or a scratchpad the driver is mapped.
    #[test]
    fn the_work_pages_are_distinct_and_the_scratchpads_follow_them() {
        let pages = [
            DEVICE_CONTEXT_ARRAY,
            COMMAND_RING,
            EVENT_RING,
            EVENT_SEGMENT_TABLE,
            INPUT_CONTEXT,
            INTERRUPT_RING,
            CONTROL_BUFFER,
            REPORT_BUFFERS,
            SCRATCHPAD_ARRAY,
        ];
        let devices = (0..u64::from(MAXIMUM_DEVICES)).map(|d| DEVICE_PAGES + d);
        let mut seen = [false; WORK_PAGES as usize];
        for p in pages.into_iter().chain(devices) {
            assert!(p < WORK_PAGES, "page {p} is outside the mapped work pages");
            assert!(!seen[p as usize], "page {p} is used twice");
            seen[p as usize] = true;
        }
        assert!(seen.iter().all(|&s| s), "a work page is mapped and unused");
        assert_eq!(region_pages(0), WORK_PAGES);
        // The last scratchpad of the largest accepted set is the region's last page.
        assert_eq!(
            region_pages(MAXIMUM_SCRATCHPADS) - 1,
            WORK_PAGES + u64::from(MAXIMUM_SCRATCHPADS) - 1
        );
    }

    #[test]
    fn every_step_round_trips_through_its_byte() {
        for code in 0..=255u8 {
            if let Some(step) = BringUpStep::from_code(code) {
                assert_eq!(step as u8, code);
                assert!(!step.sentence().is_empty());
            }
        }
        assert_eq!(BringUpStep::from_code(0), None);
        // Every code a driver sends names its step, and no two steps read the same.
        for code in 1..=22u8 {
            let step = BringUpStep::from_code(code).unwrap();
            for other in code + 1..=22 {
                assert_ne!(
                    step.sentence(),
                    BringUpStep::from_code(other).unwrap().sentence()
                );
            }
        }
        assert_eq!(
            BringUpStep::from_code(20),
            Some(BringUpStep::HubPortWarmResetTimeout)
        );
        assert_eq!(
            BringUpStep::from_code(21),
            Some(BringUpStep::HubPortHotResetTimeout)
        );
        assert_eq!(
            BringUpStep::from_code(22),
            Some(BringUpStep::HubPortResetRecoveryFailed)
        );
        assert_eq!(BringUpStep::from_code(23), None);
        assert_eq!(
            keyboard_route_of(keyboard_route(3, 0x1_2345)),
            (3, 0x1_2345)
        );
        assert_eq!(
            keyboard_route_of(keyboard_route(255, 0xf_ffff)),
            (255, 0xf_ffff)
        );
        assert_eq!(
            keyboard_report_of(keyboard_report(5, 1, 0x0627, 1)),
            (5, 1, 0x0627, 1)
        );
        assert_eq!(ports_report_of(ports_report(26, 3, true)), (26, 3, true));
        assert_eq!(
            ports_report_of(ports_report(255, 255, false)),
            (255, 255, false)
        );
        assert_eq!(
            failure_report_of(failure_report(BringUpStep::NotABootKeyboard, 3, 7)),
            (Some(BringUpStep::NotABootKeyboard), 3, 7)
        );
    }
}
