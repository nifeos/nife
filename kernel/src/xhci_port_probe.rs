//! What an xHCI's ports read, and when: an instrument behind the `xhci_port_probe` feature.
//!
//! [`before_handoff`] prints the controller and every `PORTSC` as the firmware left them, with
//! the scratchpad count and every Supported Protocol's speed ids, and [`after_report`] every
//! `PORTSC` after the driver's scan, then each port that moved, out to five seconds. It only
//! reads, and stalls the boot about five seconds. See nifeos/record:notes/bench-boots.md.
//!
//! [`record`] prints the driver's probe records (`components/xhci_port_probe`, which xtask turns
//! on with this feature): what only the driver sees, for milestone 1060 (the outside review's
//! findings land before its first release). Those sent before the bring-up report print in boot
//! order; [`print_records`] starts a thread for the rest.
//!
//! Name: provisional, minted 2026-10-21 (UTC) by maintainer/xenon-usb-no-ports.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use driver_process_contract::extensible_host_controller_interface_probe::{
    self as probe, ControlStallStep, ProbeRecordKind, ProtocolSpeed,
};
use extensible_host_controller_interface::extended_capabilities::SupportedProtocol;
use extensible_host_controller_interface::{
    Capabilities, CompletionCode, PortNumber, PortSpeed, extended_capabilities, port, registers,
    transfer_request_block_type,
};

/// Where the controller's registers are mapped, from [`before_handoff`] to [`after_report`]; 0
/// for no controller.
static REGS_VA: AtomicU64 = AtomicU64::new(0);

/// Extended capability id: Supported Protocol (xHCI 1.2 section 7.2).
const EXTENDED_SUPPORTED_PROTOCOL: u8 = 2;

/// Every Supported Protocol capability [`before_handoff`] found, `major << 24 | minor << 16 |
/// count << 8 | first`, 0 for none: what [`record`] names a port's protocol from. Eight is more
/// than any controller this probe has met lists.
static PROTOCOLS: [AtomicU32; 8] = [const { AtomicU32::new(0) }; 8];

/// `HCSPARAMS2`'s Max Scratchpad Buffers, from [`before_handoff`].
static SCRATCHPADS: AtomicU32 = AtomicU32::new(0);

/// Milliseconds after the report at which the ports are read again.
const SAMPLES_MILLISECONDS: [u64; 9] = [1, 10, 50, 100, 250, 500, 1000, 2000, 5000];

fn read(regs_va: u64, off: u64) -> u32 {
    // SAFETY: the caller's offsets are capability, operational, runtime or extended-capability
    // registers inside BAR0, which `mmu::map_everything` maps as device memory.
    unsafe { core::ptr::read_volatile((regs_va + off) as *const u32) }
}

fn capabilities_of(regs_va: u64) -> Capabilities {
    let r = |off| read(regs_va, off);
    Capabilities::decode(
        r(registers::CAPABILITY_REGISTERS_LENGTH_BYTES_REGISTER),
        r(registers::STRUCTURAL_PARAMETERS_1_REGISTER),
        r(registers::STRUCTURAL_PARAMETERS_2_REGISTER),
        r(registers::CAPABILITY_PARAMETERS_1_REGISTER),
        r(registers::DOORBELL_OFFSET_REGISTER),
        r(registers::RUNTIME_REGISTER_SPACE_OFFSET_REGISTER),
    )
}

fn now_milliseconds() -> u64 {
    crate::arch::timer::now() * 1000 / crate::arch::timer::frequency()
}

/// Step 1: the controller as the firmware left it.
pub(crate) fn before_handoff(regs_va: u64, bar_size_bytes: u64) {
    let capabilities = capabilities_of(regs_va);
    REGS_VA.store(regs_va, Ordering::Relaxed);
    let op = capabilities.operational();
    crate::println!(
        "xhci-probe: firmware's  USBCMD={:#010x} USBSTS={:#010x} HCSPARAMS1={:#010x} HCCPARAMS1={:#010x} (PPC={})",
        read(regs_va, op + registers::USB_COMMAND_REGISTER),
        read(regs_va, op + registers::USB_STATUS_REGISTER),
        read(regs_va, registers::STRUCTURAL_PARAMETERS_1_REGISTER),
        read(regs_va, registers::CAPABILITY_PARAMETERS_1_REGISTER),
        (read(regs_va, registers::CAPABILITY_PARAMETERS_1_REGISTER) >> 3) & 1,
    );
    scratchpads(regs_va, &capabilities);
    let mut at = capabilities.extended();
    let mut found = 0;
    let mut non_default = 0;
    for _ in 0..64 {
        if at == 0 || at + 16 > bar_size_bytes {
            break;
        }
        let head = read(regs_va, at);
        match head as u8 {
            extended_capabilities::LEGACY_SUPPORT_EXTENDED_CAPABILITY_ID => crate::println!(
                "xhci-probe: firmware's  USBLEGSUP={head:#010x} USBLEGCTLSTS={:#010x}",
                read(regs_va, at + 4)
            ),
            EXTENDED_SUPPORTED_PROTOCOL => {
                let p =
                    SupportedProtocol::decode([head, read(regs_va, at + 4), read(regs_va, at + 8)]);
                if let Some(slot) = PROTOCOLS.get(found) {
                    slot.store(
                        u32::from(p.major_revision()) << 24
                            | u32::from(p.minor_revision()) << 16
                            | u32::from(p.port_count()) << 8
                            | u32::from(p.first_port_number().map_or(0, PortNumber::get)),
                        Ordering::Relaxed,
                    );
                    found += 1;
                }
                non_default += speed_ids(regs_va, at, bar_size_bytes, &p);
            }
            _ => {}
        }
        let next = u64::from((head >> 8) & 0xff) * 4;
        if next == 0 {
            break;
        }
        at += next;
    }
    if found == 0 {
        crate::println!(
            "xhci-probe: speed ids   no Supported Protocol capability was found, so none were read"
        );
    } else if non_default == 0 {
        crate::println!(
            "xhci-probe: speed ids   every port reports the default speed ids (xHCI 1.2 Table 7-13)"
        );
    } else {
        crate::println!(
            "xhci-probe: speed ids   this controller defines {non_default} speed ids that are not default ids 1 to 5 as xHCI 1.2 Table 7-13 gives them"
        );
    }
    dump("firmware's ", regs_va, &capabilities, None);
}

/// Check 4's first half: what the controller asks for, and the region that holds it.
fn scratchpads(regs_va: u64, capabilities: &Capabilities) {
    let raw = read(regs_va, registers::STRUCTURAL_PARAMETERS_2_REGISTER);
    SCRATCHPADS.store(capabilities.scratchpads().into(), Ordering::Relaxed);
    crate::println!(
        "xhci-probe: scratchpads HCSPARAMS2={raw:#010x} Max Scratchpad Buffers={} (Hi={} Lo={}); the DMA region is {} pages, {} of them the driver's",
        capabilities.scratchpads(),
        (raw >> 21) & 0x1f,
        raw >> 27,
        driver_process_contract::extensible_host_controller_interface::region_pages(
            capabilities.scratchpads()
        ),
        driver_process_contract::extensible_host_controller_interface::WORK_PAGES,
    );
}

/// Check 8: one Supported Protocol capability at `at`, and each of its Protocol Speed ID
/// dwords decoded. How many ids differ from the default id of the same value.
fn speed_ids(regs_va: u64, at: u64, bar_size_bytes: u64, p: &SupportedProtocol) -> u32 {
    let last = (u16::from(p.first_port_number().map_or(0, PortNumber::get))
        + u16::from(p.port_count()))
    .saturating_sub(1);
    crate::println!(
        "xhci-probe: protocol    USB {}.{:02x} name {:?}: ports {}..={last}, PSIC={}",
        p.major_revision(),
        p.minor_revision(),
        core::str::from_utf8(&p.name()).unwrap_or("?"),
        p.first_port_number().map_or(0, PortNumber::get),
        p.speed_id_count(),
    );
    let mut non_default = 0;
    for i in 0..u64::from(p.speed_id_count()) {
        let off = at + 0x10 + 4 * i;
        if off + 4 > bar_size_bytes {
            break;
        }
        let double_word = read(regs_va, off);
        let s = ProtocolSpeed::decode(double_word);
        let default = s.matches_default();
        non_default += u32::from(!default);
        crate::println!(
            "xhci-probe: psi         USB {}.{:02x} PSI {i} = {double_word:#010x}: PSIV={} PSIE={} PSIM={} ({} b/s) PLT={} PFD={} LP={}; {}",
            p.major_revision(),
            p.minor_revision(),
            s.value,
            s.exponent,
            s.mantissa,
            s.bits_per_second(),
            s.link_type,
            u8::from(s.full_duplex),
            s.link_protocol,
            if default {
                "the default id"
            } else {
                "NOT one of default ids 1 to 5"
            },
        );
    }
    non_default
}

/// The protocol that port `n` belongs to, `(major, minor)`, or `None` for a port no Supported
/// Protocol capability names.
fn protocol_of(n: u8) -> Option<(u8, u8)> {
    PROTOCOLS.iter().find_map(|slot| {
        let packed = slot.load(Ordering::Relaxed);
        let (first, count) = (packed as u8, (packed >> 8) as u8);
        let inside = n >= first && u16::from(n) < u16::from(first) + u16::from(count);
        (packed != 0 && inside).then_some(((packed >> 24) as u8, (packed >> 16) as u8))
    })
}

/// **Print a probe record**, or answer `false` for words that are not one.
pub(crate) fn record(w: &[u64; 5]) -> bool {
    let Some((kind, count)) = probe::probe_record_of(w[0]) else {
        return false;
    };
    match kind {
        ProbeRecordKind::Scratchpads => crate::println!(
            "xhci-probe: scratchpads {count} of {} array entries name the pages after the driver's; slot array entry 0={:#x}; once running USBSTS={:#010x} HCH={}",
            SCRATCHPADS.load(Ordering::Relaxed),
            w[1],
            w[2],
            w[2] & 1,
        ),
        ProbeRecordKind::NoOperationStorm => storm(count, w[1], w[2]),
        ProbeRecordKind::Debounce => {
            let (settled, bounces, samples) = probe::debounce_report_of(w[1]);
            crate::println!(
                "xhci-probe: debounce    {} {} after {} ms: {bounces} bounces in {samples} samples",
                Port(count),
                if settled { "settled" } else { "TIMED OUT" },
                w[2],
            );
        }
        ProbeRecordKind::Connect => connect(count as u8, w[1] as u32, w[2]),
        ProbeRecordKind::EventRingLap => crate::println!(
            "xhci-probe: event ring  lap {count}: ERDP written {:#x} (EHB={}), read back {:#x} (EHB={})",
            w[1],
            (w[1] >> 3) & 1,
            w[2],
            (w[2] >> 3) & 1,
        ),
        ProbeRecordKind::InterruptRingLap => crate::println!(
            "xhci-probe: interrupt ring lap {count}: slot {} endpoint {}, past the link to {:#x} cycle {}",
            w[1] as u8,
            (w[1] >> 8) as u8,
            w[2] & !0xf,
            w[2] & 1,
        ),
        ProbeRecordKind::ControlStall => stall(count, w[1] as u8, w[2]),
    }
    true
}

/// A port number, or every port for 0.
struct Port(u32);

impl core::fmt::Display for Port {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.0 {
            0 => write!(f, "every port"),
            n => write!(f, "port {n}"),
        }
    }
}

/// Check 6's line.
fn storm(total: u32, report: u64, link: u64) {
    let (successes, laps, wrapped) = probe::storm_report_of(report);
    let d3 = link as u32;
    let kind = ((d3 >> 10) & 0x3f) as u8;
    let toggle = (d3 >> 1) & 1;
    let pass = successes == total
        && laps >= 2
        && wrapped >= 2
        && kind == transfer_request_block_type::LINK
        && toggle == 1;
    crate::println!(
        "xhci-probe: command ring {successes} of {total} No Op commands completed Success; {laps} laps; {wrapped} completions at entry 0 after a lap; link TRB dword 3={d3:#010x} (type {kind}, TC={toggle}); stopped by code {}: {}",
        link >> 32,
        if pass { "PASS" } else { "FAIL" },
    );
}

/// Check 3's line: the port, its protocol, its speed id, and for a USB 3 port, which USB 2
/// ports have a device at the same moment (the controller names no twin; this is all it shows).
fn connect(n: u8, sc: u32, when: u64) {
    let protocol = protocol_of(n);
    let speed = port::speed_of(sc);
    crate::println!(
        "xhci-probe: connect     port {n} (USB {}.{:02x}) at {}: PORTSC={sc:#010x} CCS={} PED={} speed id {} ({})",
        protocol.map_or(0, |p| p.0),
        protocol.map_or(0, |p| p.1),
        match when {
            0 => "the boot scan",
            1 => "a connect change",
            _ => "its reset",
        },
        sc & 1,
        (sc >> 1) & 1,
        speed.map_or(0, PortSpeed::get),
        speed.map_or("none", port::speed_name),
    );
    let regs_va = REGS_VA.load(Ordering::Relaxed);
    if protocol.is_none_or(|p| p.0 != 3) || regs_va == 0 {
        return;
    }
    let capabilities = capabilities_of(regs_va);
    let mut others = 0;
    for m in 1..=capabilities.maximum_ports() {
        let Some(at) =
            PortNumber::new(m).and_then(|port| capabilities.port_status_and_control(port))
        else {
            continue;
        };
        if protocol_of(m).is_some_and(|p| p.0 == 2) && read(regs_va, at) & 1 != 0 {
            crate::println!(
                "xhci-probe: connect     port {n}'s moment: USB 2 port {m} also has a device"
            );
            others += 1;
        }
    }
    if others == 0 {
        crate::println!("xhci-probe: connect     port {n}'s moment: no USB 2 port has a device");
    }
}

/// Check 7's lines.
fn stall(step: u32, code: u8, detail: u64) {
    match ControlStallStep::from_code(step) {
        Some(ControlStallStep::TransferFailed) => crate::println!(
            "xhci-probe: ep0 stall   request bmRequestType={:#04x} bRequest={:#04x} wValue={:#06x} completed {} ({code})",
            detail as u8,
            (detail >> 8) as u8,
            (detail >> 16) as u16,
            CompletionCode::new(code).name(),
        ),
        Some(ControlStallStep::ResetEndpoint) => crate::println!(
            "xhci-probe: ep0 stall   Reset Endpoint slot {} endpoint {}: {} ({code})",
            detail as u8,
            (detail >> 8) as u8,
            CompletionCode::new(code).name(),
        ),
        Some(ControlStallStep::SetDequeue) => crate::println!(
            "xhci-probe: ep0 stall   Set TR Dequeue Pointer {:#x}: {} ({code})",
            detail,
            CompletionCode::new(code).name(),
        ),
        Some(ControlStallStep::Answered) => crate::println!(
            "xhci-probe: ep0 stall   the device ANSWERED bRequest={:#04x} wValue={:#06x} with {code} bytes",
            (detail >> 8) as u8,
            (detail >> 16) as u16,
        ),
        Some(ControlStallStep::Reread) => crate::println!(
            "xhci-probe: ep0 stall   device descriptor read again: {} ({code}), {} bytes, {:04x}:{:04x}",
            CompletionCode::new(code).name(),
            detail as u16,
            (detail >> 16) as u16,
            (detail >> 32) as u16,
        ),
        None => {
            crate::println!("xhci-probe: ep0 stall   step {step}? code {code} detail {detail:#x}");
        }
    }
}

/// **The first words on `report` that are not a probe record**, the driver's bring-up report,
/// printing each record before it; then [`print_records`] for those after it.
pub(crate) fn past_records(report: crate::sched::RendezvousId) -> [u64; 5] {
    loop {
        let w = crate::sched::ipc_receive(report);
        if !record(&w) {
            print_records(report);
            return w;
        }
    }
}

/// **Print every probe record the driver sends after its bring-up report**, on a thread of its
/// own: they arrive while the driver serves keystrokes, which nothing else waits for.
fn print_records(report: crate::sched::RendezvousId) {
    let spawned = crate::sched::spawn(move || {
        loop {
            let w = crate::sched::ipc_receive(report);
            if !record(&w) {
                crate::println!("xhci-probe: the driver sent {:#x} after its report", w[0]);
            }
        }
    });
    if spawned.is_none() {
        // The driver's next record then waits for a receiver that never comes.
        crate::println!(
            "xhci-probe: no thread for later records; the keyboard stops at the driver's next one"
        );
    }
}

/// Step 2: the ports after the driver's reset and scan, and how they move over five seconds.
pub(crate) fn after_report() {
    let regs_va = REGS_VA.load(Ordering::Relaxed);
    if regs_va == 0 {
        return;
    }
    let capabilities = capabilities_of(regs_va);
    let mut last = [0u32; 256];
    let start = now_milliseconds();
    dump("at report  ", regs_va, &capabilities, Some(&mut last));
    for milliseconds in SAMPLES_MILLISECONDS {
        while now_milliseconds() < start + milliseconds {
            core::hint::spin_loop();
        }
        let mut label = [b' '; 11];
        let mut w = Cursor(&mut label, 0);
        let _ = core::fmt::write(&mut w, format_args!("+{milliseconds}ms"));
        dump(
            core::str::from_utf8(&label).unwrap_or("?"),
            regs_va,
            &capabilities,
            Some(&mut last),
        );
    }
}

/// One line of controller state, then one line per port: every port when `last` is `None`,
/// otherwise only those whose `PORTSC` differs from `last` (which is updated).
fn dump(when: &str, regs_va: u64, capabilities: &Capabilities, mut last: Option<&mut [u32; 256]>) {
    crate::println!(
        "xhci-probe: {when} USBSTS={:#010x} IMAN={:#010x} ERDP={:#010x}",
        read(
            regs_va,
            capabilities.operational() + registers::USB_STATUS_REGISTER
        ),
        read(
            regs_va,
            capabilities.interrupter(registers::INTERRUPTER_MANAGEMENT_REGISTER)
        ),
        read(
            regs_va,
            capabilities.interrupter(registers::EVENT_RING_DEQUEUE_POINTER_REGISTER)
        ),
    );
    let mut connected = 0;
    for n in 1..=capabilities.maximum_ports() {
        let Some(status_and_control) =
            PortNumber::new(n).and_then(|port| capabilities.port_status_and_control(port))
        else {
            continue;
        };
        let sc = read(regs_va, status_and_control);
        connected += sc & 1;
        if let Some(last) = last.as_deref_mut() {
            let moved = last[n as usize] != sc || when.starts_with("at report");
            last[n as usize] = sc;
            if !moved {
                continue;
            }
        }
        crate::println!(
            "xhci-probe: {when} port {n:2} PORTSC={sc:#010x} CCS={} PED={} PP={} PLS={} speed={} CSC={} PRC={} PLC={}",
            sc & 1,
            (sc >> 1) & 1,
            (sc >> 9) & 1,
            (sc >> 5) & 0xf,
            (sc >> 10) & 0xf,
            (sc >> 17) & 1,
            (sc >> 21) & 1,
            (sc >> 22) & 1,
        );
    }
    crate::println!(
        "xhci-probe: {when} {connected} of {} connected",
        capabilities.maximum_ports()
    );
}

/// A fixed buffer `core::fmt::Write` fills, for a label without an allocator.
struct Cursor<'a>(&'a mut [u8; 11], usize);

impl core::fmt::Write for Cursor<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for b in s.bytes() {
            if self.1 < self.0.len() {
                self.0[self.1] = b;
                self.1 += 1;
            }
        }
        Ok(())
    }
}
