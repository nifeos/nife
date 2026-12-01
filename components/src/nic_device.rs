//! **The NIC `net_stack` drives**, as smoltcp's `Device`: the one enum over every transport, its
//! receive and transmit tokens, the MAC, and smoltcp's clock.
//!
//! Name: provisional (lane maintainer/split-parents-to-zero, 2026-10-13 UTC).

use super::*;

/// Our MAC. Locally administered; slirp routes DHCP regardless.
pub(crate) const MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

/// smoltcp's clock, from the monotonic counter, in milliseconds.
pub(crate) fn instant() -> Instant {
    let milliseconds = (counter_ticks() as u128 * 1000 / counter_hertz() as u128) as i64;
    Instant::from_millis(milliseconds)
}

/// **The NIC this server drives**: its transport, and the network bench build's receive trace,
/// which the device carries because smoltcp's receive and transmit tokens reach nothing else.
pub(crate) struct Nic {
    pub(crate) transport: NicTransport,
    pub(crate) trace: receive_trace::Trace,
}

/// **The transport under a [`Nic`]**: virtio-net (milestone 30 (the network stack as a confined
/// component)) or the `e1000e` family (milestone 494). One enum rather than a generic parameter,
/// so the dispatch below is compiled once.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/receive-trace-owned.
pub(crate) enum NicTransport {
    VirtualIo(virtual_io_net_transport::VirtualIoNet),
    Gigabit(e1000e_transport::GigabitNic),
    DesignWare(designware_ethernet_transport::DesignWareNic),
}

impl Nic {
    pub(crate) const fn new(transport: NicTransport) -> Self {
        Self {
            transport,
            trace: receive_trace::Trace::new(),
        }
    }
    pub(crate) fn mac(&self) -> [u8; 6] {
        match &self.transport {
            NicTransport::VirtualIo(_) => MAC,
            NicTransport::Gigabit(n) => n.station_address(),
            NicTransport::DesignWare(n) => n.mac(),
        }
    }
    #[doc(alias = "irq")]
    pub(crate) fn acknowledge_interrupt(&self) {
        match &self.transport {
            NicTransport::VirtualIo(v) => v.acknowledge_interrupt(),
            NicTransport::Gigabit(n) => n.acknowledge_interrupt(),
            NicTransport::DesignWare(_) => {}
        }
    }
    fn receive_frame(&mut self) -> Option<alloc::vec::Vec<u8>> {
        let frame = match &mut self.transport {
            // virtio's wait is its interrupt; only a polled NIC's wait reads the stamp below.
            NicTransport::VirtualIo(v) => return v.receive_frame(),
            NicTransport::Gigabit(n) => n.receive_frame(),
            NicTransport::DesignWare(n) => n.receive_frame(),
        };
        if let Some(frame) = &frame {
            nic_wait::frame_taken();
            self.trace.received(frame);
        }
        frame
    }
    fn transmit_frame(&mut self, frame: &[u8]) {
        self.trace.transmitted(frame);
        match &mut self.transport {
            NicTransport::VirtualIo(v) => v.transmit_frame(frame),
            NicTransport::Gigabit(n) => n.transmit_frame(frame),
            NicTransport::DesignWare(n) => n.transmit_frame(frame),
        }
    }
}

impl smoltcp::phy::Device for Nic {
    type RxToken<'a> = NicReceiveToken;
    type TxToken<'a> = NicTransmitToken;

    fn receive(&mut self, _timestamp: Instant) -> Option<(NicReceiveToken, NicTransmitToken)> {
        let frame = self.receive_frame()?;
        Some((NicReceiveToken { frame }, NicTransmitToken { dev: self }))
    }

    fn transmit(&mut self, _timestamp: Instant) -> Option<NicTransmitToken> {
        Some(NicTransmitToken { dev: self })
    }

    fn capabilities(&self) -> smoltcp::phy::DeviceCapabilities {
        let mut capabilities = smoltcp::phy::DeviceCapabilities::default();
        capabilities.medium = smoltcp::phy::Medium::Ethernet;
        capabilities.max_transmission_unit = match self.transport {
            NicTransport::VirtualIo(_) => virtual_io_net_transport::MTU,
            NicTransport::Gigabit(_) => e1000e_ethernet::MAXIMUM_FRAME_BYTES,
            NicTransport::DesignWare(_) => {
                designware_ethernet_quality_of_service::MAXIMUM_FRAME_BYTES
            }
        };
        capabilities
    }
}

/// The frame a receive handed smoltcp, as its `phy::RxToken`.
///
/// Name: provisional. Spelled out under the `rx` and `tx` ruling of 2026-10-26 (UTC), in
/// nifeos/record:design/naming/acronyms-and-abbreviations.md; smoltcp owns the trait's name, and this tree the
/// type's.
pub(crate) struct NicReceiveToken {
    frame: alloc::vec::Vec<u8>,
}

impl smoltcp::phy::RxToken for NicReceiveToken {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        f(&self.frame)
    }
}

/// The right to transmit one frame, as smoltcp's `phy::TxToken`.
///
/// Name: provisional. Spelled out under the `rx` and `tx` ruling of 2026-10-26 (UTC), in
/// nifeos/record:design/naming/acronyms-and-abbreviations.md; smoltcp owns the trait's name, and this tree the
/// type's.
pub(crate) struct NicTransmitToken {
    dev: *mut Nic,
}

impl smoltcp::phy::TxToken for NicTransmitToken {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        let mut buf = vec![0u8; len];
        let r = f(&mut buf);
        // SAFETY: single-threaded; the device outlives this token, and the `&mut self` borrow that
        // produced the token has ended (the token is an owned value). `virtual_io_net_transport`'s own
        // token made the same argument before this enum took its place.
        unsafe {
            (*self.dev).transmit_frame(&buf);
        }
        r
    }
}
