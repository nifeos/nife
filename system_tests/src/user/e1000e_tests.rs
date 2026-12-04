//! **Milestone 30 (the network stack as a confined component)'s gates, over the network card a PC
//! actually has** (milestone 494 (a driver for the network card a PC actually has); nifeos/record:notes/e1000e.md).
//!
//! The same `net_stack`, smoltcp, socket contract and client role as the virtio gates in
//! `network_tests.rs`, with the NIC changed to QEMU's `e1000e` (an Intel 82574L, the family xenon's
//! I219 belongs to): reset and programmed by the kernel, driven at EL0 through two pages of BAR0 and
//! a DMA region the IOMMU confines. One module for all three architectures; the parity claim is that
//! the same cases pass on each. A pass is not a claim about the I219: xenon's bench step
//! (nifeos/record:notes/e1000e.md) proves the real part.

use super::*;

/// `socket_test_client`'s TCP echo selector and its success word; the same numbers `network_tests.rs` and
/// `riscv64_virtual_io_tests` spell for the virtio gates (`components/src/socket_test_client.rs`).
const NET_TEST_TCP_ECHO: u64 = 2;
/// `socket_test_client`'s UDP selector against slirp's TFTP server.
const NET_TEST_UDP_TFTP: u64 = 4;
const NET_CLIENT_OK: u64 = 1;
/// `socket_test_client`'s HTTP package fetch selector, and its refusal word for a bad digest.
const NET_TEST_HTTP_PACKAGE: u64 = 6;
const NET_CLIENT_DIGEST_REFUSED: u64 = 3;

fn image() -> &'static [u8] {
    program("net_stack").expect("no net_stack program in the initial ramdisk")
}

/// **The lease, and the confinement it was won under:** DHCP over the `e1000e` at EL0 reaches
/// slirp's 10.0.2.0/24 behind the IOMMU that owns the NIC (nifeos/record:notes/e1000e/the-system-tests.md).
///
/// Falsification: attested 2026-10-04. On patagonia, x86_64 under the PVH runner, with
/// `kernel/src/e1000e.rs::region_for`'s `iommu::confine` call skipped so the NIC had no domain:
/// QEMU printed `vtd_iommu_translate: detected translation failure (dev=00:05:00, iova=0x920000)`,
/// the device's first fetch of its receive ring, and no lease ever came. **That failure is a hang,
/// not an assertion**: `net_stack`'s DHCP loop has no bound and this test blocks on its report, so
/// the run was stopped by hand after eleven minutes, which is why this is attested rather than a
/// replayable patch.
///
/// The frame-count assertion: attested 2026-11-09 (UTC), x86_64 under the PVH runner, with
/// `kernel/src/e1000e.rs::read_frame_counts` reading the CRC error counter for `received`: the
/// test failed on `FrameCounts { received: 0, transmitted: 2, .. }`.
#[test_case]
fn net_stack_gets_a_dhcp_lease_over_the_e1000e_nic_behind_the_iommu() {
    let w = wired_or_skip!(e1000e_service::start_net_server(
        image(),
        socket_contract::NO_PORT_GRANT
    ));
    assert!(
        w.confined_by_iommu,
        "the e1000e NIC (device {:#06x}) was not behind a translating IOMMU unit that owns it",
        w.device
    );
    // Every runner gives this NIC `mac=52:54:00:e1:00:0e`, which is neither QEMU's default nor the
    // virtio server's constant: seeing it here proves the address came from the device's
    // receive-address register, through the kernel, into the handoff.
    assert_eq!(w.station_address, [0x52, 0x54, 0x00, 0xe1, 0x00, 0x0e]);
    // QEMU's 82574L PHY identifies as 0x0141:0x0cb1 (`hw/net/e1000x_regs.h`,
    // `E1000_PHY_ID2_82574x`). Reading it proves the MDIO primitive the I219 bring-up stands on
    // (`partsfoundry/e1000e_ethernet/src/platform_controller_hub/phy.rs`'s `read_management_data_input_output`) against a device rather than a simulation.
    assert_eq!(
        w.physical_layer_device_id, 0x0141_0cb0,
        "the PHY identifier read over MDIO was {:#010x}",
        w.physical_layer_device_id
    );
    let addr = crate::sched::ipc_receive(w.report)[0] as u32;
    assert_eq!(
        addr & 0xffff_ff00,
        0x0A00_0200,
        "net_stack's DHCP lease over the e1000e NIC, {addr:#010x}, is not in slirp's 10.0.2.0/24",
    );
    // A lease takes at least a discover and a request out and an offer and an acknowledgement
    // back, so the device's own counters, which the bench boot prints as its `frames` line, must
    // count two good frames each way since this bring-up.
    let frames = e1000e_service::frame_counts().expect("no frame counters after a bring-up");
    assert!(
        frames.received >= 2 && frames.transmitted >= 2,
        "the e1000e NIC's counters say {frames:?} after a DHCP lease, fewer than two good frames \
         in a direction",
    );
    w.held.release_or_fail("net_stack over the e1000e NIC");
}

/// **Where the kernel routes the NIC's interrupt, the stack's lease arrives on it** (milestone 1181
/// (the `e1000e` driver waits on a receive interrupt instead of polling)): x86_64, aarch64 with
/// an ITS and riscv64 on the AIA machine route the MSI and grant it; a GIC with no ITS and the PLIC
/// machine route none and the stack polls (milestone 1065 (MSI replaces the interrupt lines on
/// aarch64 and riscv64)).
///
/// Where one is routed, the vector delivers its messages during the lease, and the stack has taken
/// at least one of them off its interrupt endpoint. The count alone cannot tell a stack that waits
/// from one that polls: QEMU's `e1000e` sends a pair for the first cause whether or not anything
/// reads ICR (nifeos/record:notes/e1000e.md, "What acknowledges an MSI"). Under an ITS the LPI is
/// masked from the first of them, and messages behind the mask are one, so one is enough. A polling
/// stack leaves every message pending, so the endpoint tells them apart. The count before is read
/// from the boot's one vector, not from this wiring, so a message that beats this thread to the
/// read is still counted.
///
/// Falsification: replayable `system_tests/falsifications/user.e1000e_tests.the_e1000e_lease_arrives_on_its_interrupt_where_one_is_routed.patch`
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/1181-e1000e-receives-by-interrupt.
#[test_case]
fn the_e1000e_lease_arrives_on_its_interrupt_where_one_is_routed() {
    let before =
        e1000e_service::interrupt_this_boot().map_or(0, crate::arch::exceptions::msi_messages);
    // The riscv64 runner boots the AIA machine only when `NIFE_AIA=1`, and only there does
    // `alloc_msi_vector` answer. The aarch64 runner boots a machine with an ITS when `NIFE_GIC=3`.
    #[cfg(target_arch = "riscv64")]
    let routes = crate::arch::interrupt_controller::is_aia();
    #[cfg(target_arch = "aarch64")]
    let routes = crate::arch::interrupt_controller::is_msi_routed();
    #[cfg(target_arch = "x86_64")]
    let routes = true;
    let w = wired_or_skip!(e1000e_service::start_net_server(
        image(),
        socket_contract::NO_PORT_GRANT
    ));
    assert_eq!(
        w.interrupt.is_some(),
        routes,
        "the e1000e server's interrupt was {:?}: x86_64, the AIA and the ITS route one, the \
         PLIC and a GIC with no ITS route none",
        w.interrupt,
    );
    let addr = crate::sched::ipc_receive(w.report)[0] as u32;
    assert_eq!(
        addr & 0xffff_ff00,
        0x0A00_0200,
        "no lease in slirp's network: {addr:#010x}"
    );
    if let Some(intid) = w.interrupt {
        let endpoint = crate::sched::interrupt_route(intid).expect("the vector is routed nowhere");
        // Read first: a message is counted before it signals, so every signal read here is counted.
        let pending = crate::sched::rendezvous_pending_signals(endpoint) as usize;
        let messages = crate::arch::exceptions::msi_messages(intid) - before;
        let least = if cfg!(target_arch = "aarch64") { 1 } else { 2 };
        assert!(
            messages >= least,
            "the e1000e's vector {intid:#x} delivered {messages} messages during the lease, \
             fewer than the {least} the first cause delivers",
        );
        assert!(
            pending < messages,
            "net_stack left all {messages} of the e1000e's interrupts pending: it never waited \
             on its interrupt",
        );
    }
    w.held.release_or_fail("net_stack over the e1000e NIC");
}

/// **TCP end to end**: a client of the socket contract connects to slirp's echo peer
/// (10.0.2.9:7777), sends, reads the echo back and closes, through `net_stack` and the `e1000e`
/// data plane. Milestone 30's TCP gate, byte for byte the virtio one's client.
///
/// Falsification: unfalsified. The confinement half of this path is the DHCP test's, attested
/// above; nobody has broken the exchange this test adds to watch it fail.
#[test_case]
fn a_client_echoes_over_tcp_through_the_e1000e_nic() {
    let (report, w) = wired_or_skip!(e1000e_service::start_net_stack(
        image(),
        NET_TEST_TCP_ECHO,
        socket_contract::NO_PORT_GRANT,
    ));
    let verdict = crate::sched::ipc_receive(report)[0];
    assert_eq!(
        verdict, NET_CLIENT_OK,
        "the TCP echo over the e1000e NIC failed (client code {verdict:#x})",
    );
    w.held.release_or_fail("net_stack over the e1000e NIC");
}

/// **UDP end to end**, against slirp's own TFTP server: the datagram path, and a second wiring of
/// the same device in one boot, which is what proves the kernel's reset-and-reprogram leaves the
/// rings in a state a fresh data plane can start from.
///
/// Falsification: unfalsified. The confinement half of this path is the DHCP test's, attested
/// above; nobody has broken the exchange this test adds to watch it fail.
#[test_case]
fn a_client_completes_a_udp_round_trip_through_the_e1000e_nic() {
    let (report, w) = wired_or_skip!(e1000e_service::start_net_stack(
        image(),
        NET_TEST_UDP_TFTP,
        socket_contract::NO_PORT_GRANT,
    ));
    let verdict = crate::sched::ipc_receive(report)[0];
    assert_eq!(
        verdict, NET_CLIENT_OK,
        "the UDP round trip over the e1000e NIC failed (client code {verdict:#x})",
    );
    w.held.release_or_fail("net_stack over the e1000e NIC");
}

/// **A real transfer: a package over HTTP, accepted only by the image's digest** (milestone 198 (a
/// package manager) rung 3a's gate, over the NIC rung 3b exists for). The client `GET`s a package
/// from `helpers/package-http-peer` through `net_stack` and this data plane, hashes it as it
/// arrives, and checks it against the image's catalogue; then it fetches the peer's copy with one
/// byte flipped, which must be refused. Tens of kilobytes over TCP, twice, in full-size frames, which the echo's
/// few bytes never exercise.
///
/// Falsification: unfalsified. The confinement half of this path is the DHCP test's, attested
/// above; nobody has broken the exchange this test adds to watch it fail.
#[test_case]
fn a_package_fetched_over_the_e1000e_nic_is_accepted_only_by_the_image_digest() {
    let catalogue = program(package_archive::CATALOG)
        .expect("no package catalogue in the initial ramdisk: the archive build packs one");
    let (report, w) = wired_or_skip!(e1000e_service::start_package_fetch(
        image(),
        NET_TEST_HTTP_PACKAGE,
        catalogue.len() as u64,
        catalogue,
    ));
    let [genuine, tampered, ..] = crate::sched::ipc_receive(report);
    assert_eq!(
        genuine, NET_CLIENT_OK,
        "the package fetched over the e1000e NIC was not accepted (client code {genuine:#x}; \
         {NET_CLIENT_DIGEST_REFUSED} means its digest disagreed with the image's catalogue)",
    );
    assert_eq!(
        tampered, NET_CLIENT_DIGEST_REFUSED,
        "a package with one byte flipped was not refused by digest over the e1000e NIC (client \
         code {tampered:#x})",
    );
    w.held.release_or_fail("net_stack over the e1000e NIC");
}
