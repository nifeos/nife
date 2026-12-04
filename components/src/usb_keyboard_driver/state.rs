//! The program's capabilities, its two mapped windows, its time limits, and the [`Host`] every other
//! module is a part of.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by lane/1060-xhci-bench-probe.

use super::*;

/// Capability slots, by convention with `kernel/src/user/usb_keyboard_service.rs`.
#[doc(alias = "irq")]
pub(super) const INTERRUPT: u64 = 0;
pub(super) const ATTACH: u64 = 1;
pub(super) const REPORT: u64 = 2;
pub(super) const REPEAT_TIMER: u64 = 3;
pub(super) const REPEAT_WAKE: u64 = 4;

// SAFETY: the kernel lists the register window on the startup page and maps the pages its register
// mask chose before `_start` runs; this program reads only the capability, operational, port,
// interrupter-0 and doorbell registers, which `register_window` refused to start it without.
pub(super) static REGS: StartupWindow = unsafe {
    StartupWindow::new(
        ::driver_process_contract::extensible_host_controller_interface::REGISTER_KIND,
        driver_process_contract::extensible_host_controller_interface::MAXIMUM_REGISTER_PAGES
            * PAGE_BYTES,
    )
};
// SAFETY: the kernel lists the DMA window and maps its WORK_PAGES pages read/write before `_start`.
pub(super) static DMA: StartupWindow = unsafe {
    StartupWindow::new(
        ::driver_process_contract::extensible_host_controller_interface::WORK_KIND,
        driver_process_contract::extensible_host_controller_interface::WORK_PAGES * PAGE_BYTES,
    )
};

/// A window from the startup page, as a bounds-checked [`MappedWindow`] of the length its static
/// declares.
pub(super) fn mapped(window: &StartupWindow) -> MappedWindow {
    // SAFETY: each `StartupWindow` here was declared on the spawner's promise that it maps the
    // window read/write for the life of the process, which is what `MappedWindow::new` asks.
    unsafe { MappedWindow::new(window.virtual_address(), window.length_bytes()) }
}

/// The control buffer page, inside [`DMA`].
pub(super) fn control_buffer() -> MappedWindow {
    mapped(&DMA).window(
        direct_memory_access::CONTROL_BUFFER * PAGE_BYTES,
        PAGE_BYTES,
    )
}

/// One millisecond, in the units [`monotonic_nanoseconds`] counts.
pub(super) const NANOSECONDS_PER_MILLISECOND: u64 = 1_000_000;

/// **How long to wait for a control transfer's status stage** after ringing its doorbell. The
/// controller crate has no bound for a transfer; this is USB 2.0's upper limit for any command
/// (section 9.2.6.1, five seconds), and OpenBSD's default for a control request
/// (`USBD_DEFAULT_TIMEOUT`, `sys/dev/usb/usbdi.h`).
pub(super) const CONTROL_TRANSFER_TIMEOUT_MILLISECONDS: u64 = 5000;

/// **How long one hub port may take** to settle, reset and recover. A hub that reports a new
/// connection at every reset would restart that work without end, and the port plan leaves giving
/// up to its host. Two of the plan's longest runs: a one second debounce, a half second reset and
/// a quarter second recovery each, rounded up.
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
pub(super) const HUB_PORT_TIMEOUT_MILLISECONDS: u64 = 4000;

/// The report detail of a hub port that took longer than [`HUB_PORT_TIMEOUT_MILLISECONDS`], beside
/// [`port_code`]'s.
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
pub(super) const HUB_PORT_TIMED_OUT: u32 = 21;

/// **How long to wait for the controller to leave the halted state** after setting
/// [`registers::COMMAND_RUN`]. The specification sets no bound, the controller crate has none,
/// and OpenBSD's `xhci_config` (`sys/dev/usb/xhci.c`) sets the bit without waiting. This waits because
/// a controller that never runs is then refused by name rather than by the first command's silence;
/// it takes the bound on the opposite transition, [`HALT_TIMEOUT_MILLISECONDS`].
pub(super) const RUN_TIMEOUT_MILLISECONDS: u64 = HALT_TIMEOUT_MILLISECONDS;

/// **Order ring writes before the doorbell, and a cycle bit's read before the payload it gates.**
/// The NVMe server's barrier and for its reason (`components/src/non_volatile_memory_express.rs`
/// says why it is local rather than shared): the doorbell is a direct store to a device page.
pub(super) fn barrier() {
    // No `nomem`. The Rust reference (Inline assembly, Options) defines it as a block that "does not
    // read or write to any memory accessible outside of the `asm!` block", which lets the compiler
    // cache values in registers and move loads and stores across it, and it adds that the compiler
    // "also assumes that this `asm!` block does not perform any kind of synchronization with other
    // threads, e.g. via fences". A barrier exists to order memory, so it must not claim either.
    // SAFETY: a barrier has no operands and cannot be unsound; it only constrains ordering.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("dmb sy", options(nostack, preserves_flags));
    }
    // SAFETY: as above.
    #[cfg(target_arch = "riscv64")]
    unsafe {
        core::arch::asm!("fence", options(nostack, preserves_flags));
    }
    // SAFETY: as above.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!("mfence", options(nostack, preserves_flags));
    }
    #[cfg(not(any(
        target_arch = "aarch64",
        target_arch = "riscv64",
        target_arch = "x86_64"
    )))]
    compile_error!("barrier(): name the instruction that orders a ring write before a doorbell");
}

/// A failure: where, and one word of detail.
pub(super) type Fail = (BringUpStep, u32);

/// How many devices the driver holds a slot for at once, as an array length.
pub(super) const DEVICES: usize = direct_memory_access::MAXIMUM_DEVICES as usize;

/// The keyboard being served: which device it is, and its interrupt endpoint.
#[derive(Clone, Copy)]
pub(super) struct Attached {
    pub(super) device: usize,
    pub(super) slot: SlotId,
    pub(super) dci: DeviceContextIndex,
    /// The interface number its class requests name.
    pub(super) interface: u8,
}

/// **A device the driver holds a slot for**, on device page `DEVICE_PAGES + index`.
#[derive(Clone, Copy)]
pub(super) struct Device {
    pub(super) slot: SlotId,
    /// Endpoint 0's ring, on the device's page.
    pub(super) control: ProducerRing,
    /// The slot context last handed to the controller.
    pub(super) context: SlotContext,
    /// The hub the device is on, as an index into [`Host::devices`]; `None` on a root port.
    pub(super) parent: Option<usize>,
    /// The port of that hub, or the root port, the device is on.
    pub(super) port: u8,
    pub(super) role: Role,
}

/// What a device turned out to be.
#[derive(Clone, Copy)]
pub(super) enum Role {
    /// Its descriptors are still being read.
    Enumerating,
    /// The keyboard being served.
    Keyboard,
    /// A hub, configured and powered.
    Hub(HubState),
}

/// A configured hub: its descriptor, and the status change endpoint's ring.
#[derive(Clone, Copy)]
pub(super) struct HubState {
    pub(super) descriptor: HubDescriptor,
    pub(super) endpoint: DeviceContextIndex,
    /// The status change endpoint's `bEndpointAddress`.
    pub(super) address: u8,
    pub(super) status: ProducerRing,
}

/// An interrupt endpoint read that completed: the TRB, the bytes not moved, and the code.
pub(super) type ReadCompletion = (u64, u32, CompletionCode);

/// **The driver's whole state.**
pub(super) struct Host {
    pub(super) capabilities: Capabilities,
    pub(super) dma_phys: u64,
    pub(super) commands: ProducerRing,
    pub(super) events: EventRing,
    pub(super) interrupt: ProducerRing,
    /// A port change event arrived and has not been looked at.
    pub(super) ports_changed: bool,
    /// Every device holding a slot, by device page.
    pub(super) devices: [Option<Device>; DEVICES],
    /// A hub's status change read that completed and has not been looked at, by device page.
    pub(super) statuses: [Option<ReadCompletion>; DEVICES],
    pub(super) keyboard: Option<Attached>,
    /// The served keyboard's report reads that completed and have not been looked at, oldest
    /// first. There are never more reads outstanding than this holds.
    pub(super) reports: [Option<ReadCompletion>; direct_memory_access::REPORTS_QUEUED as usize],
    /// The served keyboard's vendor, product and speed, for the report.
    pub(super) found: Option<(u16, u16, u8)>,
    /// The last refusal met while looking for a keyboard, as [`report::failure_report`] packs it.
    pub(super) refused: u64,
    pub(super) last: BootReport,
    pub(super) keys: Keyboard,
    pub(super) repeat: KeyRepeat,
    pub(super) lights: KeyboardLights,
    /// A lights transfer failed, and the keyboard's endpoint 0 waits to be reset.
    pub(super) lights_halted: bool,
    #[cfg(feature = "xhci_port_probe")]
    pub(super) probe: probe::Counts,
}

/// Every root port number of a controller with `maximum` ports, from 1.
pub(super) fn ports(maximum: u8) -> impl Iterator<Item = PortNumber> {
    (1..=maximum).filter_map(PortNumber::new)
}

pub(super) fn deadline(milliseconds: u64) -> u64 {
    monotonic_nanoseconds().saturating_add(milliseconds * NANOSECONDS_PER_MILLISECOND)
}

pub(super) fn past(deadline: u64) -> bool {
    monotonic_nanoseconds() > deadline
}

/// Spin for `milliseconds`.
pub(super) fn sleep_milliseconds(milliseconds: u64) {
    let end = deadline(milliseconds);
    while !past(end) {
        core::hint::spin_loop();
    }
}

pub(super) fn zero_page(page: u64) {
    for off in (0..PAGE_BYTES).step_by(8) {
        mapped(&DMA).write_volatile::<u64>(page * PAGE_BYTES + off, 0);
    }
}

/// Where device `d`'s page starts, in bytes from the DMA region's base.
pub(super) fn device_base(d: usize) -> u64 {
    (direct_memory_access::DEVICE_PAGES + d as u64) * PAGE_BYTES
}
