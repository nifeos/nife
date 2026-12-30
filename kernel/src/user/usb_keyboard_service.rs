//! Wiring for the USB keyboard driver, whose [`Spawn`] literal is the confinement claim: the
//! interrupt, attach and report endpoints, the key repeat timer and the notification it signals, the
//! register pages `register_window` chose, and the DMA work pages. See nifeos/record:notes/usb.md, "What the driver holds".
//!
//! # BUGS
//!
//! - The attach handshake is a blocking send: a driver that died between its report and its first
//!   receive there would block the progenitor's `SEND_CAPABILITY`, and the boot.
//! - A device refused after the report is refused silently: the report endpoint has one message.
//!
//! Name: provisional. A `<program>_service`, as `non_volatile_memory_express_service` is, so its
//! name is the program's plus the suffix and carries no decision of its own.

use driver_process_contract::extensible_host_controller_interface::{
    self as report, MAXIMUM_REGISTER_PAGES, WORK_PAGES,
};
use extensible_host_controller_interface::PortSpeed;
use memory_address_kinds::PhysicalMemoryAddress;

use super::*;
use crate::capability_object::{
    Rights, interrupt_capability, notification_capability, rendezvous_capability, timer_capability,
};
use crate::sched::RendezvousId;

/// Where the driver's register pages are mapped, page `n` of BAR0 at `REGS_VA + n * 4096`. The
/// driver reads it from the startup page.
const REGS_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0100_0000,
    ))
    .start()
    .get();

/// Where the driver's DMA work pages are mapped. The driver reads it from the startup page.
const DMA_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0200_0000,
    ))
    .start()
    .get();

/// Stack pages beyond the one every loaded program gets. The deepest call chain brings up a hub
/// found by another hub's status change, and in a debug build its frames add up to 13.7 KiB
/// (aarch64, the largest, summed from the disassembly); three more pages give it 16 KiB.
///
/// The USB host probe formats text from inside its walk, and gets 60 KiB.
const EXTRA_STACK_PAGES: usize = if cfg!(feature = "usb_host_probe") {
    15
} else {
    3
};

/// The most mappings one spawn makes: every work page, every register page, and the stack.
const MAXIMUM_MAPS: usize =
    WORK_PAGES as usize + MAXIMUM_REGISTER_PAGES as usize + EXTRA_STACK_PAGES;

/// The endpoints [`spawn`] made for the driver.
pub(crate) struct Endpoints {
    /// What the driver reports to the kernel on.
    pub report: RendezvousId,
    /// The attach endpoint; see [`Wiring::attach`].
    pub attach: RendezvousId,
}

/// What [`start`] hands back.
pub(crate) struct Wiring {
    /// The driver's one bring-up report: [`report::KEYBOARD_FOUND`],
    /// [`report::NO_KEYBOARD_FOUND`] or [`report::BRING_UP_FAILED`] in word 0.
    pub report: [u64; 5],
    /// The attach endpoint. The progenitor is granted `WRITE | GRANT` on it, and delegates the
    /// line discipline's endpoint through it.
    pub attach: RendezvousId,
}

/// Start the driver and wait for its report. `Err` as [`spawn`] gives.
pub(crate) fn start(
    image: &'static [u8],
) -> Result<Wiring, crate::extensible_host_controller_interface::Absent> {
    let Endpoints { report, attach } = spawn(image)?;
    Ok(Wiring {
        report: bring_up_report(report),
        attach,
    })
}

/// Find, confine and hand over the xHCI controller to the program `image`. `Err`
/// with [`crate::extensible_host_controller_interface::Absent::NoController`] on a machine with no
/// controller, which the caller says nothing about.
pub(crate) fn spawn(
    image: &'static [u8],
) -> Result<Endpoints, crate::extensible_host_controller_interface::Absent> {
    spawn_with_settle(image, 0)
}

/// **Find, confine and hand over the xHCI controller to the program `image`, with a settle wait
/// in microseconds** for the probe's mass storage exchange. The keyboard driver passes 0 and its
/// `Handoff::unpack` ignores word 2; the probe reads word 2 as the settle wait before calling
/// `Handoff::unpack` with a zero word 2.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/ultra-settle-ladder.
pub(crate) fn spawn_with_settle(
    image: &'static [u8],
    settle_microseconds: u32,
) -> Result<Endpoints, crate::extensible_host_controller_interface::Absent> {
    let found = crate::extensible_host_controller_interface::bring_up()?;
    let words = found.handoff.pack();

    let interrupt_ep = crate::sched::create_rendezvous();
    // A line that already has a driver is refused (step 1 of milestone 1065 (MSI replaces the
    // interrupt lines on aarch64 and riscv64)), and no driver starts.
    crate::sched::bind_interrupt(found.intid, interrupt_ep)
        .map_err(crate::extensible_host_controller_interface::Absent::InterruptLineHeld)?;
    if !super::confirm_route(found.intid, interrupt_ep, "usb", Some(found.requester_id)) {
        return Err(crate::extensible_host_controller_interface::Absent::InterruptRefused);
    }
    // Through the arch layer, as the `Interrupt` capability's ACKNOWLEDGE is: on riscv64 a source enabled
    // on
    // the boot hart's context instead is moved by its first ACKNOWLEDGE, and no keystroke after the first
    // arrives (measured). See nifeos/record:notes/usb.md, "What the driver holds".
    crate::arch::interrupt_controller::enable(found.intid);

    let attach = crate::sched::create_rendezvous();
    let report = crate::sched::create_rendezvous();
    let timer_region = crate::memory_region::create(2).expect("no region for the key repeat timer");
    let wake =
        crate::sched::create_notification_from(timer_region).expect("no key repeat notification");
    let repeat = crate::sched::create_timer_from(timer_region).expect("no key repeat timer");

    let (bar0, dma_phys, registers) = (
        found.bar0,
        PhysicalMemoryAddress::new(found.handoff.data_plane_physical_address),
        found.handoff.registers,
    );
    let intid = found.intid;
    let mut stack = [PhysicalMemoryAddress::new(0); EXTRA_STACK_PAGES];
    for frame in &mut stack {
        *frame = crate::memory::alloc_zeroed()
            .expect("no frame for the USB keyboard driver's stack")
            .physical_address();
    }
    let driver = crate::sched::spawn(move || {
        let mut maps = [Mapping {
            va: 0,
            phys: PhysicalMemoryAddress::new(0),
            flags: Flags::user_data(),
        }; MAXIMUM_MAPS];
        // The work pages, contiguous, normal memory: the controller and the driver share ordinary
        // RAM there. The scratchpad pages after them are not mapped.
        super::fs_service::map_channel(
            &mut maps[..WORK_PAGES as usize],
            DMA_VA,
            dma_phys,
            WORK_PAGES as usize,
        );
        // The register pages the window chose, device-typed: a cached or reordered doorbell write
        // is a command the controller never hears about.
        let mut n = WORK_PAGES as usize;
        for page in 0..MAXIMUM_REGISTER_PAGES {
            if registers & (1 << page) != 0 {
                maps[n] = Mapping {
                    va: REGS_VA + page * FRAME_BYTES,
                    phys: PhysicalMemoryAddress::new(bar0 + page * FRAME_BYTES),
                    flags: Flags::user_device(),
                };
                n += 1;
            }
        }
        for (k, &frame) in stack.iter().enumerate() {
            maps[n] = Mapping {
                va: USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES,
                phys: frame,
                flags: Flags::user_data(),
            };
            n += 1;
        }
        run(
            image,
            Spawn {
                arg0: words[0], // the DMA region's PHYSICAL base: every ring pointer is physical
                arg1: words[1], // its length in pages, and the register page mask
                arg2: u64::from(settle_microseconds),
                grants: &[
                    interrupt_capability(intid), // slot 0: the controller's interrupt
                    rendezvous_capability(attach, Rights::READ), // slot 1: receive where keystrokes go
                    rendezvous_capability(report, Rights::WRITE), // slot 2: the one bring-up report
                    timer_capability(repeat, Rights::WRITE), // slot 3: when a held key types again
                    notification_capability(wake, Rights::WRITE), // slot 4: what that timer signals
                ],
                maps: &maps[..n],
                windows: &[
                    startup_page_contract::Window {
                        kind: ::driver_process_contract::extensible_host_controller_interface::WORK_KIND,
                        virtual_address: DMA_VA,
                        pages: WORK_PAGES as u32,
                    },
                    startup_page_contract::Window {
                        kind: ::driver_process_contract::extensible_host_controller_interface::REGISTER_KIND,
                        virtual_address: REGS_VA,
                        pages: MAXIMUM_REGISTER_PAGES as u32,
                    },
                ],
            },
        )
    })
    .expect("could not spawn the USB keyboard driver");
    // The driver's death gives the line back (milestone 1065 step 1).
    super::own_interrupt_line_or_report(intid, interrupt_ep, driver, "usb");
    // Refused only for a driver that already exited, whose report says why.
    let _ = crate::sched::notification_bind(wake, driver);

    Ok(Endpoints { report, attach })
}

/// **The driver's bring-up report.** Under `xhci_port_probe`, the probe records the driver sends
/// before it are printed as they arrive, and a thread prints those after it.
fn bring_up_report(report: RendezvousId) -> [u64; 5] {
    #[cfg(feature = "xhci_port_probe")]
    let w = crate::xhci_port_probe::past_records(report);
    #[cfg(not(feature = "xhci_port_probe"))]
    let w = crate::sched::ipc_receive(report);
    w
}

/// **Where a keyboard is**: its root port, then the hub port at each tier of its route, as
/// `1.3.2` for a keyboard on port 2 of a hub on port 3 of a hub on root port 1.
struct PortPath {
    port: u8,
    route: u32,
}

impl core::fmt::Display for PortPath {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.port)?;
        let mut route = self.route;
        while route & 0xf != 0 {
            write!(f, ".{}", route & 0xf)?;
            route >>= 4;
        }
        Ok(())
    }
}

/// Print the boot line for report `w`: one sentence a person at the bench can
/// act on, in the `  usb       :` column every boot line here uses.
pub(crate) fn describe(w: &[u64; 5]) {
    match w[0] {
        report::KEYBOARD_FOUND => {
            let (port, speed, vendor, product) = report::keyboard_report_of(w[1]);
            let (_, route) = report::keyboard_route_of(w[2]);
            crate::println!(
                "  usb       : a keyboard on port {} ({}, {vendor:04x}:{product:04x}); its keys reach the shell",
                PortPath { port, route },
                PortSpeed::new(speed).map_or(
                    "an unknown speed",
                    extensible_host_controller_interface::port::speed_name
                ),
            );
        }
        report::NO_KEYBOARD_FOUND => {
            let (ports, connected, settled) = report::ports_report_of(w[1]);
            // An unsettled count is a moment in a port that was still changing, so it is not
            // printed as a fact about what is plugged in.
            let seen = if settled {
                Some((connected, ports))
            } else {
                None
            };
            match (report::failure_report_of(w[2]), seen) {
                ((Some(step), port, detail), Some((connected, ports))) => crate::println!(
                    "  usb       : no keyboard yet ({connected} of {ports} ports in use; port {port}: {} ({detail})); one plugged in later is found",
                    step.sentence(),
                ),
                ((Some(step), port, detail), None) => crate::println!(
                    "  usb       : no keyboard yet (the ports were still settling; port {port}: {} ({detail})); one plugged in later is found",
                    step.sentence(),
                ),
                ((None, ..), Some((connected, ports))) => crate::println!(
                    "  usb       : no keyboard yet ({connected} of {ports} ports in use); one plugged in later is found"
                ),
                ((None, ..), None) => crate::println!(
                    "  usb       : no keyboard yet (the ports were still settling); one plugged in later is found"
                ),
            }
        }
        _ => match report::failure_report_of(w[1]) {
            (Some(step), port, detail) => crate::println!(
                "  usb       : REFUSED. The USB keyboard driver stopped: {} (port {port}, {detail:#x}); keystrokes come over the UART only",
                step.sentence(),
            ),
            (None, ..) => crate::println!(
                "  usb       : REFUSED. The USB keyboard driver reported {:#x}; keystrokes come over the UART only",
                w[0]
            ),
        },
    }
}

/// The boot line for a controller the kernel refused to hand over.
pub(crate) fn describe_refusal(why: crate::extensible_host_controller_interface::Absent) {
    use crate::extensible_host_controller_interface::Absent;
    match why {
        Absent::NoController => {}
        Absent::Window(w) => crate::println!(
            "  usb       : REFUSED. A register the driver needs shares a page with the controller's MSI-X table ({w:?})"
        ),
        Absent::TooManyScratchpads(n) => crate::println!(
            "  usb       : REFUSED. The controller wants {n} scratchpad pages, more than one page of pointers names"
        ),
        Absent::NoMemory(pages) => crate::println!(
            "  usb       : REFUSED. No contiguous run of {pages} pages for the controller's DMA region"
        ),
        Absent::Unconfined => crate::println!(
            "  usb       : REFUSED. The IOMMU would not attach the USB controller, so no driver may hold it; keystrokes come over the UART only"
        ),
        // The DMA gate printed its own line, which names the owner's word.
        Absent::NotAdmitted(_) => {
            crate::println!("  usb       : keystrokes come over the UART only");
        }
        Absent::InterruptLineHeld(held) => crate::println!(
            "  usb       : REFUSED. Interrupt {} already has a driver (rendezvous {:#x} keeps it); keystrokes come over the UART only",
            held.intid,
            held.holder,
        ),
        // `confirm_route` printed why.
        Absent::InterruptRefused => crate::println!(
            "  usb       : REFUSED. Its interrupt may not be armed; keystrokes come over the UART only"
        ),
    }
}
