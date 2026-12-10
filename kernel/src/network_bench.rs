//! The network bench boot, behind the `network_bench` feature (name provisional), for exit
//! criterion 2 of milestone 494 (a driver for the network card a PC actually has).
//!
//! [`run`] replaces the hand-over: it brings up the NIC (or, on a JH7110, the Ethernet port),
//! preflights the condition that makes its numbers mean anything, waits for a DHCP lease, times one
//! TCP transfer from the peer the image was built for, prints a `network-bench:` verdict and halts.
//! See nifeos/record:notes/bench-boots.md.

//! # BUGS
//! - The DHCP wait has no bound; a boot with no lease ends on the `waiting` line, before any
//!   `frames` line, so such a boot counts no frames.
//! - The peer is baked into the image (`NIFE_NETWORK_BENCH_PEER`); another peer is a rebuild. So is
//!   an I219's advertised speed (`NIFE_NETWORK_BENCH_SPEED`, [`crate::e1000e::ADVERTISED_SPEEDS`]).

use ::e1000e_ethernet::platform_controller_hub::sequence::AdvertisedSpeeds;
use moho_abi::socket::NO_PORT_GRANT;

use crate::user::e1000e_service::{self as service, Absent};
use crate::{arch, println};

/// The peer, `a.b.c.d:port`, from the build's environment; `None` builds a boot that leases and
/// stops.
const PEER: Option<&str> = option_env!("NIFE_NETWORK_BENCH_PEER");

/// Run the bench and never come back.
pub fn run() -> ! {
    println!();
    println!(
        "network-bench: milestone 494 bench boot. {} build, {} Hz counter, peer {}.",
        if cfg!(debug_assertions) {
            "DEBUG"
        } else {
            "release"
        },
        arch::timer::frequency(),
        PEER.unwrap_or("none"),
    );
    println!(
        "network-bench: autoneg   : advertising {}",
        match crate::e1000e::ADVERTISED_SPEEDS {
            AdvertisedSpeeds::HundredMegabitsPerSecondOnly => "100 Mbit/s only (an I219 reads it)",
            AdvertisedSpeeds::TenMegabitsPerSecondOnly => "10 Mbit/s only (an I219 reads it)",
            _ => "every speed",
        }
    );
    let verdict = measure();
    println!("network-bench: verdict {verdict}");
    println!("network-bench: done, halting.");
    arch::halt(arch::HaltReason::measurement_boot());
}

fn measure() -> &'static str {
    let Some(image) = crate::trust::require_program("net_stack") else {
        return "FAILED: no net_stack in the initial ramdisk, or its bytes are not the measured ones";
    };
    let peer = match PEER.map(parse_peer) {
        Some(Some(p)) => Some(p),
        Some(None) => return "FAILED: NIFE_NETWORK_BENCH_PEER is not a.b.c.d:port",
        None => None,
    };
    #[cfg(target_arch = "riscv64")]
    if crate::memory::jh7110_ethernet().is_some() {
        return radon::measure(image, peer);
    }
    let started = match peer {
        Some(word) => service::start_drain(image, word).map(|(cli, w)| (Some(cli), w)),
        None => service::start_net_server(image, NO_PORT_GRANT).map(|w| (None, w)),
    };
    let (client, w) = match started {
        Ok(v) => v,
        Err(Absent::NoController) => return "FAILED: no NIC this driver claims is on the bus",
        Err(Absent::Refused { rid, why }) => {
            println!("network-bench: nic       : rid {rid:#06x} refused at bring-up: {why:?}");
            return "FAILED: the NIC is on the bus and bring-up refused it";
        }
        Err(Absent::Busy) => return "FAILED: a server already holds the NIC",
        Err(Absent::NoLink { device }) => {
            println!(
                "network-bench: nic       : 8086:{device:04x} {}, link NOT UP",
                ::e1000e_ethernet::model_name(device).unwrap_or("?"),
            );
            return "FAILED: no link (autonegotiation did not finish in the link wait; check the \
                    cable and the port's LEDs)";
        }
    };
    let m = w.station_address;
    println!(
        "network-bench: nic       : 8086:{:04x} {}, link up, mac {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        w.device,
        ::e1000e_ethernet::model_name(w.device).unwrap_or("?"),
        m[0],
        m[1],
        m[2],
        m[3],
        m[4],
        m[5],
    );
    println!(
        "network-bench: phy       : id {:#010x}",
        w.physical_layer_device_id
    );
    println!(
        "network-bench: preflight dmar scope : {}",
        if w.confined_by_iommu { "PASS" } else { "FAIL" }
    );
    // With a client, `start_drain` drained the lease before returning; without one, take it here.
    let Some(cli) = client else {
        println!(
            "network-bench: dhcp      : waiting for a lease (no bound: a last line here is the answer)"
        );
        let o = (crate::sched::ipc_receive(w.report)[0] as u32).to_be_bytes();
        println!(
            "network-bench: dhcp      : leased {}.{}.{}.{}",
            o[0], o[1], o[2], o[3]
        );
        print_frames("at the lease", &mut Frames::default());
        return if w.confined_by_iommu {
            "NO-PEER: leased, nothing to measure (build with NIFE_NETWORK_BENCH_PEER)"
        } else {
            "UNCONFINED: leased, but no IOMMU unit this kernel programmed owns the NIC"
        };
    };
    let o = w.lease.to_be_bytes();
    println!(
        "network-bench: dhcp      : leased {}.{}.{}.{}",
        o[0], o[1], o[2], o[3]
    );
    let mut frames = Frames::default();
    print_frames("at the lease", &mut frames);
    print_receive_timing("at the lease");
    #[cfg(feature = "e1000e_interrupt_probe")]
    crate::e1000e_interrupt_probe::at_the_lease(frames.received);
    let [code, bytes, ticks, ..] = crate::sched::ipc_receive(cli);
    if code != 1 {
        println!("network-bench: transfer  : client stopped with code {code:#x}");
        print_frames("after the transfer", &mut frames);
        return "FAILED: the transfer did not complete (see socket_test_client for the code)";
    }
    print_transfer(bytes, ticks);
    print_receive(cli, bytes, ticks);
    print_trace(cli, w.report);
    print_frames("after the transfer", &mut frames);
    print_receive_timing("after the transfer");
    #[cfg(feature = "e1000e_interrupt_probe")]
    crate::e1000e_interrupt_probe::after_the_transfer(frames.received);
    if bytes == 0 {
        "FAILED: connected and received nothing"
    } else if w.confined_by_iommu {
        "LEASED-AND-MEASURED"
    } else {
        "UNCONFINED: measured, but no IOMMU unit this kernel programmed owns the NIC"
    }
}

/// The running total of the `e1000e` device's frame counters since bring-up. They clear on read, so
/// each `frames` line adds what it read to this.
type Frames = crate::e1000e::FrameCounts;

/// The `frames` line: good frames received and transmitted, and the two receive error counts, from
/// the device's own counters, totaled since bring-up. These are the counts in both directions the
/// cabled I219 run records (nifeos/record:notes/e1000e/the-i219-cabled-run.md).
fn print_frames(when: &str, total: &mut Frames) {
    let Some(read) = service::frame_counts() else {
        println!("network-bench: frames    : {when}, no counters (no bring-up recorded a device)");
        return;
    };
    *total = *total + read;
    println!(
        "network-bench: frames    : {when}, received {} good, transmitted {} good, {} CRC errors, {} missed",
        total.received, total.transmitted, total.cyclic_redundancy_check_errors, total.missed,
    );
}

/// The `transfer` line, the same on every NIC so two machines' transcripts compare line for line.
fn print_transfer(bytes: u64, ticks: u64) {
    let hertz = arch::timer::frequency();
    let microseconds = ticks.saturating_mul(1_000_000) / hertz.max(1);
    let rate = bytes.saturating_mul(8).saturating_mul(1_000_000) / microseconds.max(1);
    println!(
        "network-bench: transfer  : {bytes} bytes in {}.{:03} s = {}.{:03} Mbit/s",
        microseconds / 1_000_000,
        (microseconds / 1000) % 1000,
        rate / 1_000_000,
        (rate / 1000) % 1000,
    );
}

/// The `receive` line, from the drain client's second report: how many `RECEIVE` calls carried
/// the stream, how full each was, and where the time went, inside a call (the server's
/// turnaround: one poll of the NIC, smoltcp, the copy into the frame and the IPC round trip) or
/// between calls (the client's own loop). See nifeos/record:notes/designware-ethernet/the-receive-rate.md.
fn print_receive(cli: crate::sched::RendezvousId, bytes: u64, ticks: u64) {
    let [calls, inside, full, ..] = crate::sched::ipc_receive(cli);
    let hertz = arch::timer::frequency().max(1);
    let per = |t: u64| t.saturating_mul(1_000_000) / hertz / calls.max(1);
    println!(
        "network-bench: receive   : {calls} calls, {} bytes each on average, {full} full; {} us inside a call and {} us between calls, on average",
        bytes / calls.max(1),
        per(inside),
        per(ticks.saturating_sub(inside)),
    );
}

/// The drain's text after its `receive` report, then the server's when the client says it follows,
/// each line printed as it completes. See `driver_process_contract::network_bench_report`.
fn print_trace(cli: crate::sched::RendezvousId, server: crate::sched::RendezvousId) {
    use driver_process_contract::network_bench_report::Report;
    let mut from = cli;
    let mut line = [0u8; 256];
    let mut used = 0;
    loop {
        let [a, b, c, ..] = crate::sched::ipc_receive(from);
        match Report::unpack([a, b, c]) {
            Report::Text {
                bytes,
                length_bytes,
            } => {
                for &byte in &bytes[..length_bytes] {
                    if byte == b'\n' || used == line.len() {
                        println!(
                            "network-bench: {}",
                            core::str::from_utf8(&line[..used]).unwrap_or("(not UTF-8)")
                        );
                        used = 0;
                    }
                    if byte != b'\n' {
                        line[used] = byte;
                        used += 1;
                    }
                }
            }
            Report::End {
                server_follows: true,
            } if from == cli => from = server,
            Report::End { .. } => return,
        }
    }
}

/// The `timing` line: the registers that decide when the controller writes a received frame back
/// and raises its interrupt, as the bring-up left them.
fn print_receive_timing(when: &str) {
    let Some([control, delay, absolute, descriptor_control, throttle, mask]) =
        crate::e1000e::receive_timing_registers()
    else {
        return;
    };
    println!(
        "network-bench: timing    : {when}, RCTL {control:#010x} RDTR {delay:#x} RADV {absolute:#x} RXDCTL {descriptor_control:#010x} ITR {throttle:#x} IMS {mask:#x}"
    );
}

/// `a.b.c.d:port` as the drain client's word, `ipv4 << 16 | port`.
fn parse_peer(s: &str) -> Option<u64> {
    let (ip, port) = s.split_once(':')?;
    let port: u16 = port.parse().ok()?;
    let mut word: u64 = 0;
    let mut n = 0;
    for part in ip.split('.') {
        word = word << 8 | u64::from(part.parse::<u8>().ok()?);
        n += 1;
    }
    (n == 4).then_some(word << 16 | u64::from(port))
}

/// The radon arm: the same boot over the JH7110's Ethernet port, its compared lines spelled as the
/// `e1000e` arm spells them.
#[cfg(target_arch = "riscv64")]
mod radon {
    use driver_process_contract::designware_ethernet::device::cache_coherence::Verdict;
    use machine_discovery::jh7110::designware_ethernet as jh7110;

    use crate::println;
    use crate::user::designware_ethernet_service::{
        self as service, Absent, NotStarted, Report, last_report, reports,
    };

    pub(super) fn measure(image: &'static [u8], peer: Option<u64>) -> &'static str {
        let started = match peer {
            Some(word) => service::start_drain(image, word).map(|(cli, w)| (Some(cli), w)),
            None => {
                service::start_net_server(image, moho_abi::socket::NO_PORT_GRANT).map(|w| (None, w))
            }
        };
        let (client, w) = match started {
            Ok(v) => v,
            Err(NotStarted::Absent(Absent::NoController)) => {
                return "FAILED: the tree names no JH7110 Ethernet port";
            }
            Err(NotStarted::Absent(Absent::NotAdmitted(why))) => {
                println!("network-bench: nic       : the DMA gate refused the port: {why:?}");
                return "FAILED: no IOMMU confines the port and the DMA gate refused it (line above)";
            }
            Err(NotStarted::Absent(Absent::Refused(why))) => {
                print_all();
                println!("network-bench: nic       : refused at bring-up: {why:?}");
                return "FAILED: the port is described and bring-up refused it";
            }
            Err(NotStarted::NoLink) => {
                print_all();
                return "FAILED: no link on either port (check the cable and which jack it is in)";
            }
            Err(NotStarted::Busy) => return "FAILED: a server already holds the port",
        };
        let report = last_report();
        print_all();
        let coherent = matches!(
            report
                .and_then(|r| r.control)
                .and_then(|c| c.account.coherence),
            Some((Verdict::Coherent, _))
        );
        let Some(cli) = client else {
            println!(
                "network-bench: dhcp      : waiting for a lease (no bound: a last line here is the answer)"
            );
            let o = (crate::sched::ipc_receive(w.report)[0] as u32).to_be_bytes();
            println!(
                "network-bench: dhcp      : leased {}.{}.{}.{}",
                o[0], o[1], o[2], o[3]
            );
            return if coherent {
                "NO-PEER: leased, nothing to measure (build with NIFE_NETWORK_BENCH_PEER)"
            } else {
                "INCONCLUSIVE-COHERENCE: leased, but the probe did not run to a verdict"
            };
        };
        let o = w.lease.to_be_bytes();
        println!(
            "network-bench: dhcp      : leased {}.{}.{}.{}",
            o[0], o[1], o[2], o[3]
        );
        let [code, bytes, ticks, ..] = crate::sched::ipc_receive(cli);
        if code != 1 {
            println!("network-bench: transfer  : client stopped with code {code:#x}");
            return "FAILED: the transfer did not complete (see socket_test_client for the code)";
        }
        super::print_transfer(bytes, ticks);
        super::print_receive(cli, bytes, ticks);
        super::print_trace(cli, w.report);
        if bytes == 0 {
            "FAILED: connected and received nothing"
        } else if coherent {
            "LEASED-AND-MEASURED"
        } else {
            "INCONCLUSIVE-COHERENCE: measured, but the probe did not run to a verdict"
        }
    }

    /// Every port tried, in the order the boot tried them: a port skipped for want of a link
    /// prints its account too, so the operator sees which jack the boot gave up on.
    fn print_all() {
        let all = reports();
        if all.iter().all(Option::is_none) {
            print(None);
        }
        for r in all.iter().flatten() {
            print(Some(r));
        }
    }

    /// Every line of the bring-up's own account, in the order it happened.
    fn print(r: Option<&Report>) {
        let Some(r) = r else {
            println!("network-bench: nic       : no bring-up report was kept");
            return;
        };
        println!(
            "network-bench: nic       : JH7110 gmac{} at {:#x} ({}), clock and syscon windows {}",
            r.port,
            r.base,
            core::str::from_utf8(r.compatible).unwrap_or("?"),
            if r.windows_from_tree {
                "from the tree"
            } else {
                "from the constants (the tree named at least one of them nowhere)"
            },
        );
        match r.clocks {
            Some(b) => println!(
                "network-bench: clocks    : {:?} from the clock and reset server, clocks {}/{} running, resets {}/{} released, {} refused, already up {}",
                b.status,
                b.summary.clocks_running,
                b.summary.clocks_in_plan,
                b.summary.resets_released,
                b.summary.resets_in_plan,
                b.summary.refused,
                b.summary.already_up,
            ),
            None => println!("network-bench: clocks    : no clock and reset server answered"),
        }
        let Some(control) = r.control else {
            println!("network-bench: control   : no report from the control process");
            return;
        };
        let a = control.account;
        let select = &jh7110::PORTS[usize::from(r.port)];
        println!(
            "network-bench: syscon    : {:#010x} -> {:#010x} (gmac{} interface {} before, {} after; 1 is RGMII)",
            control.system_controller.0,
            control.system_controller.1,
            r.port,
            select.interface_select(control.system_controller.0),
            select.interface_select(control.system_controller.1),
        );
        println!(
            "network-bench: mac core  : version {:#010x}, {}-bit DMA",
            a.version, a.direct_memory_access_physical_address_bits
        );
        match a.physical_layer_device {
            Some((mv, source)) => println!(
                "network-bench: phy       : id {:#010x}, {mv} mV I/O, settings from {source:?}",
                a.physical_layer_device_id
            ),
            None => println!(
                "network-bench: phy       : id {:#010x}",
                a.physical_layer_device_id
            ),
        }
        if let Some((station, source)) = a.station_mac_address {
            let m = station.octets();
            println!(
                "network-bench: address   : {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} from {source:?}",
                m[0], m[1], m[2], m[3], m[4], m[5]
            );
        }
        println!(
            "network-bench: reset     : {} us, then {} us",
            a.resets_microseconds[0], a.resets_microseconds[1]
        );
        match a.coherence {
            Some((v, o)) => println!(
                "network-bench: coherence : {v:?} (rx des3 {:#010x}, tx des3 {:#010x}, channel status {:#010x}, payload {:?})",
                o.receive_descriptor_word_3, o.transmit_descriptor_word_3, o.status, o.payload
            ),
            None => println!("network-bench: coherence : not reached"),
        }
        match a.link {
            Some(l) => println!(
                "network-bench: link      : {} Mbit/s {} duplex, {} ms after autonegotiation restarted",
                l.speed()
                    .map_or(0, ::ethernet_link_state::MegabitsPerSecond::get),
                match l.duplex() {
                    Some(::ethernet_link_state::Duplex::Full) => "full",
                    Some(_) => "half",
                    None => "unknown",
                },
                a.link_wait_milliseconds
            ),
            None => println!(
                "network-bench: link      : NONE after {} ms",
                a.link_wait_milliseconds
            ),
        }
    }
}
