//! **What the USB keyboard driver tells the kernel when it is built as a bench probe**: records
//! on the report endpoint, sent only under `components/xhci_port_probe`, that the kernel's
//! `xhci_port_probe` prints as `xhci-probe:` lines. The driver has no console, so a check that
//! only the driver can see (a ring lapping, a stall recovered, a port debounced) reaches the
//! serial console this way. Milestone 1060 (the outside review's findings land before its first release)
//! lists the checks.
//!
//! A record is three words like the bring-up report, told apart by word 0 ([`probe_record_of`]):
//! its low 32 bits are [`PROBE_RECORD`] plus a [`ProbeRecordKind`], its high 32 bits a count
//! whose meaning is the kind's. Words 1 and 2 are the kind's detail. Nothing outside the probe
//! sends or reads one, and a kernel built without the probe would take the first one as the
//! report, so xtask turns both features on together.
//!
//! The Protocol Speed ID decode ([`ProtocolSpeed`]) is xHCI specification, and belongs in
//! `extensible_host_controller_interface`; it is here until that crate carries it.
//!
//! Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.

/// Word 0's low 32 bits for every probe record, less the kind in the low byte. Distinct from
/// every bring-up report kind
/// ([`crate::extensible_host_controller_interface::KEYBOARD_FOUND`] and its siblings are
/// `0x5542_000n`).
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
pub const PROBE_RECORD: u64 = 0x5542_0100;

/// **What a probe record reports**, and what its count and two detail words carry.
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ProbeRecordKind {
    /// Count: scratchpad array entries the driver wrote and read back as the pages it meant.
    /// Word 1: slot array entry 0 read back. Word 2: `USBSTS` once the controller runs.
    Scratchpads = 1,
    /// Count: No Op commands meant to be issued. Word 1: [`storm_report`]. Word 2: the command
    /// ring's link Transfer Request Block (TRB) dword 3, read back after the storm, and above bit 32 the completion code
    /// of the command that stopped it (0: none stopped it, or none completed).
    NoOperationStorm = 2,
    /// Count: the port debounced, 0 for every port at once. Word 1: [`debounce_report`].
    /// Word 2: milliseconds from the first sample to the verdict.
    Debounce = 3,
    /// Count: the port whose device connected. Word 1: its `PORTSC`. Word 2: when it was read:
    /// 0 at the boot scan, 1 at a connect change, 2 after the port's reset.
    Connect = 4,
    /// Count: event ring laps so far. Word 1: the `ERDP` value written at the lap. Word 2: `ERDP`
    /// read back.
    EventRingLap = 5,
    /// Count: interrupt transfer ring laps so far for this device. Word 1: slot and endpoint
    /// (`slot | dci << 8`). Word 2: the ring's dequeue pointer and cycle after the link.
    InterruptRingLap = 6,
    /// Count: a [`ControlStallStep`]. Word 1: a completion code (0: no completion arrived).
    /// Word 2: the step's detail, named on each step.
    ControlStall = 7,
}

impl ProbeRecordKind {
    /// The kind for a byte, `None` for a byte that names none.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
    pub const fn from_code(code: u8) -> Option<ProbeRecordKind> {
        Some(match code {
            1 => ProbeRecordKind::Scratchpads,
            2 => ProbeRecordKind::NoOperationStorm,
            3 => ProbeRecordKind::Debounce,
            4 => ProbeRecordKind::Connect,
            5 => ProbeRecordKind::EventRingLap,
            6 => ProbeRecordKind::InterruptRingLap,
            7 => ProbeRecordKind::ControlStall,
            _ => return None,
        })
    }
}

/// **Where an endpoint 0 stall and its recovery stand**, as a [`ProbeRecordKind::ControlStall`]
/// record's count.
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ControlStallStep {
    /// A control transfer completed with an error. Detail: its setup packet, as sent.
    TransferFailed = 1,
    /// The Reset Endpoint command that follows. Detail: `slot | dci << 8`.
    ResetEndpoint = 2,
    /// The Set Transfer Ring (TR) Dequeue Pointer command after it. Detail: the pointer and cycle.
    SetDequeue = 3,
    /// The request the probe sent to be refused was answered instead. Detail: its setup packet;
    /// the code is the bytes moved.
    Answered = 4,
    /// The device descriptor read again after the stall. Detail: `bytes | vendor << 16 |
    /// product << 32`.
    Reread = 5,
}

impl ControlStallStep {
    /// The step for a count, `None` for one that names none.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
    pub const fn from_code(code: u32) -> Option<ControlStallStep> {
        Some(match code {
            1 => ControlStallStep::TransferFailed,
            2 => ControlStallStep::ResetEndpoint,
            3 => ControlStallStep::SetDequeue,
            4 => ControlStallStep::Answered,
            5 => ControlStallStep::Reread,
            _ => return None,
        })
    }
}

/// **The fields [`probe_record`], [`storm_report`] and [`debounce_report`] pack share no bit**: each
/// group of masks adds up to its union, so `|` and `^` build the same word and the mutation
/// exclusions for the three functions name this constant. The kind's codes fit the byte
/// [`PROBE_RECORD`] leaves clear. The lints are off because the assertion is constant on purpose.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1060-xhci-bench-probe.
#[allow(clippy::assertions_on_constants, clippy::eq_op)]
pub const THE_PROBE_WORD_FIELDS_SHARE_NO_BIT: () = assert!(
    PROBE_RECORD & 0xff == 0
        && PROBE_RECORD >> 32 == 0
        && 0xffff_ffffu64 + (0xffff << 32) + (0xffff << 48) == u64::MAX
        && 1u64 + (0xffff << 16) + (0xffff << 32) == 0x0000_ffff_ffff_0001
);

/// Word 0 of a probe record.
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
pub const fn probe_record(kind: ProbeRecordKind, count: u32) -> u64 {
    PROBE_RECORD | kind as u64 | (count as u64) << 32
}

/// [`probe_record`] back: `(kind, count)`, or `None` for a word 0 that is not a probe record
/// (a bring-up report's among them).
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
pub const fn probe_record_of(w: u64) -> Option<(ProbeRecordKind, u32)> {
    if w as u32 & !0xff != PROBE_RECORD as u32 {
        return None;
    }
    match ProbeRecordKind::from_code(w as u8) {
        Some(kind) => Some((kind, (w >> 32) as u32)),
        None => None,
    }
}

/// [`ProbeRecordKind::NoOperationStorm`]'s word 1: completions with Success, laps of the
/// command ring, and completions for the ring's first entry after a lap (the controller reached
/// it only by following the link).
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
pub const fn storm_report(successes: u32, laps: u16, wrapped: u16) -> u64 {
    successes as u64 | (laps as u64) << 32 | (wrapped as u64) << 48
}

/// [`storm_report`] back: `(successes, laps, wrapped)`.
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
pub const fn storm_report_of(w: u64) -> (u32, u16, u16) {
    (w as u32, (w >> 32) as u16, (w >> 48) as u16)
}

/// [`ProbeRecordKind::Debounce`]'s word 1: whether the connection held still (`false`: the
/// debounce timed out), how many samples differed from the one before, and how many were taken.
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
pub const fn debounce_report(settled: bool, bounces: u16, samples: u16) -> u64 {
    settled as u64 | (bounces as u64) << 16 | (samples as u64) << 32
}

/// [`debounce_report`] back: `(settled, bounces, samples)`.
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
pub const fn debounce_report_of(w: u64) -> (bool, u16, u16) {
    (w & 1 != 0, (w >> 16) as u16, (w >> 32) as u16)
}

/// **No Op commands that lap the command ring at least twice**: the probe's storm. A ring of
/// `entries` TRBs holds `entries - 1` commands a lap, the last entry being the link, so two laps
/// take twice that and one more reaches the first entry of the third.
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
pub const fn no_operation_storm_commands(entries: u16) -> u32 {
    2 * (entries as u32 - 1) + 1
}

/// The No Op command's TRB type (xHCI 1.2 section 6.4.3.1, Table 6-91), which
/// `extensible_host_controller_interface::transfer_request_block_type` does not name.
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
pub const NO_OPERATION_COMMAND: u8 = 23;

/// A No Op command TRB: no fields, its type in dword 3 bits 15:10. The ring sets the cycle bit.
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
pub const fn no_operation_command() -> [u32; 4] {
    [0, 0, 0, (NO_OPERATION_COMMAND as u32) << 10]
}

/// **One Protocol Speed ID dword decoded** (xHCI 1.2 section 7.2.1, Table 7-10).
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolSpeed {
    /// `PSIV`, bits 3:0: the speed id a port of this protocol reports in `PORTSC`.
    pub value: u8,
    /// `PSIE`, bits 5:4: the mantissa's unit, 0 bits, 1 kilobits, 2 megabits, 3 gigabits a second.
    pub exponent: u8,
    /// `PLT`, bits 7:6: 0 symmetric, 2 asymmetric receive, 3 asymmetric transmit.
    pub link_type: u8,
    /// `PFD`, bit 8: full duplex.
    pub full_duplex: bool,
    /// `LP`, bits 15:14: for USB 3, 0 for Gen 1 and 1 for Gen 2 or faster.
    pub link_protocol: u8,
    /// `PSIM`, bits 31:16: the bit rate in the exponent's unit.
    pub mantissa: u16,
}

impl ProtocolSpeed {
    /// Decode one Protocol Speed ID dword.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
    pub const fn decode(raw: u32) -> ProtocolSpeed {
        ProtocolSpeed {
            value: (raw & 0xf) as u8,
            exponent: ((raw >> 4) & 3) as u8,
            link_type: ((raw >> 6) & 3) as u8,
            full_duplex: raw & (1 << 8) != 0,
            link_protocol: ((raw >> 14) & 3) as u8,
            mantissa: (raw >> 16) as u16,
        }
    }

    /// The bit rate in bits a second.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
    pub const fn bits_per_second(&self) -> u64 {
        let mut rate = self.mantissa as u64;
        let mut e = 0;
        while e < self.exponent {
            rate *= 1000;
            e += 1;
        }
        rate
    }

    /// **Whether this id means what the default id of the same value does** (xHCI 1.2 section
    /// 7.2.2.1.1, Table 7-13: 1 full speed, 2 low speed, 3 high speed, 4 Gen 1 x1,
    /// 5 Gen 2 x1). Only a symmetric id is compared; an asymmetric pair has no
    /// default to match.
    ///
    /// Name: provisional, minted 2026-12-01 (UTC) by lane/1060-xhci-bench-probe.
    pub const fn matches_default(&self) -> bool {
        let default = match self.value {
            1 => 12_000_000,
            2 => 1_500_000,
            3 => 480_000_000,
            4 => 5_000_000_000,
            5 => 10_000_000_000,
            _ => return false,
        };
        self.link_type == 0 && self.bits_per_second() == default
    }
}

#[cfg(test)]
mod tests {
    use ::extensible_host_controller_interface::{EventRing, ProducerRing, TransferRequestBlock};
    use memory_address_kinds::VirtualDeviceAddress;

    use super::*;
    use crate::extensible_host_controller_interface::direct_memory_access::RING_ENTRIES;
    use crate::extensible_host_controller_interface::{
        BRING_UP_FAILED, KEYBOARD_FOUND, NO_KEYBOARD_FOUND,
    };

    /// The kernel tells a probe record from the report by word 0 alone, so no report kind may
    /// decode as one, and every kind and count must come back as sent.
    #[test]
    fn a_report_is_never_a_record_and_a_record_round_trips() {
        for report in [KEYBOARD_FOUND, NO_KEYBOARD_FOUND, BRING_UP_FAILED] {
            assert_eq!(probe_record_of(report), None);
        }
        assert_eq!(probe_record_of(PROBE_RECORD), None);
        assert_eq!(probe_record_of(PROBE_RECORD | 8), None);
        for code in 1..=7 {
            let kind = ProbeRecordKind::from_code(code).unwrap();
            assert_eq!(
                probe_record_of(probe_record(kind, 0xdead_beef)),
                Some((kind, 0xdead_beef))
            );
        }
        for code in 1..=5 {
            assert_eq!(ControlStallStep::from_code(code).unwrap() as u32, code);
        }
        assert_eq!(ControlStallStep::from_code(6), None);
        assert_eq!(storm_report_of(storm_report(510, 2, 2)), (510, 2, 2),);
        assert_eq!(
            debounce_report_of(debounce_report(true, 3, 9)),
            (true, 3, 9)
        );
        assert_eq!(
            debounce_report_of(debounce_report(false, 0xffff, 0xffff)),
            (false, 0xffff, 0xffff)
        );
    }

    /// The storm the probe sends must make the driver's own ring emit the link twice and then
    /// place a command at entry 0, or the check it is for (the controller follows the link and
    /// toggles its cycle, twice) is not exercised. Placed through the crate's `ProducerRing`, so an
    /// off-by-one in either the count or the ring's link slot fails here.
    #[test]
    fn the_storm_laps_the_command_ring_twice() {
        let mut ring = ProducerRing::new(VirtualDeviceAddress::new(0x1000), RING_ENTRIES);
        let mut links = 0;
        let mut at_entry_zero_after_a_lap = 0;
        for _ in 0..no_operation_storm_commands(RING_ENTRIES) {
            let p = ring
                .try_enqueue(TransferRequestBlock::from_double_words(
                    no_operation_command(),
                ))
                .expect("every earlier command was reported complete");
            ring.complete(ring.entry_direct_memory_access_bus_address(p.index))
                .expect("the command just placed is outstanding");
            assert_eq!(p.transfer_request_block.kind(), NO_OPERATION_COMMAND);
            if links > 0 && p.index == 0 {
                at_entry_zero_after_a_lap += 1;
            }
            links += u32::from(p.link.is_some());
        }
        assert_eq!(no_operation_storm_commands(RING_ENTRIES), 511);
        assert_eq!(links, 2);
        assert_eq!(at_entry_zero_after_a_lap, 2);
    }

    /// The driver counts an event ring lap when its index comes back to 0: once every
    /// `RING_ENTRIES` events, the figure the operator's keystroke count is sized from.
    #[test]
    fn the_event_ring_laps_once_every_ring_entries_events() {
        let mut ring = EventRing::new(VirtualDeviceAddress::new(0x1000), RING_ENTRIES);
        let mut laps = 0;
        for _ in 0..3 * u32::from(RING_ENTRIES) {
            ring.advance();
            laps += u32::from(ring.index() == 0);
        }
        assert_eq!(laps, 3);
    }

    /// The default ids' dwords as a controller that lists them writes them (USB 2 full and high speed
    /// in megabits, USB 3 in gigabits, full duplex), and low speed's 1.5 Mb/s, which only
    /// the kilobit unit can express. A non-default id (a 20 Gb/s id at value 4) must not match.
    #[test]
    fn protocol_speed_ids_decode_and_compare_with_the_defaults() {
        let high = ProtocolSpeed::decode(0x01e0_0023);
        assert_eq!(
            high,
            ProtocolSpeed {
                value: 3,
                exponent: 2,
                link_type: 0,
                full_duplex: false,
                link_protocol: 0,
                mantissa: 480,
            }
        );
        assert!(high.matches_default());
        assert!(ProtocolSpeed::decode(0x000c_0021).matches_default());
        let low = ProtocolSpeed::decode(0x05dc_0012);
        assert_eq!(low.bits_per_second(), 1_500_000);
        assert!(low.matches_default());
        let super_speed = ProtocolSpeed::decode(0x0005_0134);
        assert!(super_speed.full_duplex);
        assert_eq!(super_speed.bits_per_second(), 5_000_000_000);
        assert!(super_speed.matches_default());
        let plus = ProtocolSpeed::decode(0x000a_4135);
        assert_eq!(plus.link_protocol, 1);
        assert!(plus.matches_default());
        assert!(!ProtocolSpeed::decode(0x0014_4134).matches_default());
        assert!(!ProtocolSpeed::decode(0x0005_0174).matches_default());
        assert!(!ProtocolSpeed::decode(0x0005_0136).matches_default());
    }
}
