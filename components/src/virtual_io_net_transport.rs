//! A virtio-net transport for smoltcp, at EL0, behind the multi-queue DMA confinement.
//!
//! The driver half of the net server (milestone 30 (the network stack as a confined component),
//! piece 3): it brings the NIC up through the confined `VirtualIo` capability or, on a direct
//! grant, its own registers (milestone 1202 (direct transports for the other four virtio drivers)),
//! manages the receive and transmit rings, and moves Ethernet frames across them for `net_stack`'s
//! `Nic`, which presents smoltcp's `phy::Device` over this NIC and the `e1000e` one. smoltcp does
//! the TCP/IP. Everything the device DMAs stays inside the one page the spawn service maps, which
//! the kernel's validator (mediated) or the IOMMU (direct) confines as it does the disk's; so the
//! MTU is small (`MTU`), and full 1514-byte buffers cannot be posted: a recorded caveat, not a bug
//! (nifeos/record:notes/net.md, nifeos/record:notes/net/the-driver-and-dhcp.md).
//!
//! Reuse: write, under §46 (thin primitives or whole subsystems). Ruled by calef on 2026-10-24
//! (UTC), option D, on milestone 784 (reuse what the tree wrote)'s items (c1) to (c4).
//! `virtio-drivers` assumes a driver lays out its own virtqueues, and nife's confinement does not
//! allow that: the kernel builds every ring itself, eight entries at fixed offsets, Kani-proved in
//! `direct_memory_access_validator`, so no driver can aim device DMA. See
//! nifeos/record:design/roadmap/0784-reuse-what-the-tree-wrote/the-virtio-drivers-stay-ours.md.
//!
//! Name: ratified 2026-10-06 (calef, "Yes", in conversation), replacing `net_transport`, itself
//! ratified 2026-08-01 (calef, milestone 63 (one spelling per thing)) replacing `vnet`. A network
//! card transport is `<device family>_transport`, as `e1000e_transport` beside it. Refused
//! `net_transport` (right while it was the only one; beside a second card's transport it no longer
//! says which), `vnet` (an abbreviation, milestone 63) and `virtual_io_net` (milestone 63: the block driver's roles
//! also drive net, so the device-class name alone would collide). This file is a single-consumer
//! `#[path]` module rather than a `[[bin]]`, which is why rule 7's check leaves it alone.

//! # BUGS
//!
//! - The DMA-page layout below (`RECEIVE_DESCRIPTOR_TABLE_OFFSET_BYTES`..`TRANSMIT_USED_RING_OFFSET_BYTES`, stride 0x200) restates
//!   `direct_memory_access_validator`'s ring offsets as literals, and nothing checks the copies
//!   (nifeos/record:notes/net/the-driver-and-dhcp.md has why the constants are not consumed).

use alloc::vec;
use alloc::vec::Vec;

use components::virtual_io_direct_transport::EitherGrant;
use components::virtual_io_net_registers::{
    DESCRIPTOR_FLAG_DEVICE_WRITES, INTERRUPT_ACKNOWLEDGE_REGISTER, INTERRUPT_STATUS_REGISTER,
    NET_HEADER_BYTES, QUEUE_ENTRIES, RECEIVE_AVAILABLE_RING_OFFSET_BYTES,
    RECEIVE_DESCRIPTOR_TABLE_OFFSET_BYTES, RECEIVE_QUEUE_NUMBER, RECEIVE_USED_RING_OFFSET_BYTES,
    TRANSMIT_AVAILABLE_RING_OFFSET_BYTES, TRANSMIT_DESCRIPTOR_TABLE_OFFSET_BYTES,
    TRANSMIT_QUEUE_NUMBER, TRANSMIT_USED_RING_OFFSET_BYTES, VirtualIoRegisters, bring_up_device,
};
use user_mode_runtime::interrupt_acknowledge;
use user_mode_runtime::mapped_window::{MappedWindow, PAGE_BYTES};
use user_mode_runtime::virtual_io::virtual_io_ring_barrier;

/// The DMA page's virtual address on a mediated grant, matching the kernel's `net_server`
/// mapping. A direct grant's startup page lists its own.
const DMA_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0090_0000,
    ))
    .start()
    .get();

/// Capability slots the kernel granted, by convention.
#[doc(alias = "irq")]
const INTERRUPT: u64 = 1;
const VIRTUAL_IO: u64 = 2;

/// The NIC on whichever grant this process holds: the `VirtualIo` capability in slot 2 on a
/// mediated grant, its own registers and doorbells on a direct one (milestone 1202).
const TRANSPORT: EitherGrant = EitherGrant { slot: VIRTUAL_IO };

/// The DMA page, bounds-checked (milestone 139; see `user_mode_runtime::mapped_window`, which is
/// what collapsed the hand-rolled r8/r16/r32/w8/w16 and `write_desc` below).
fn window() -> MappedWindow {
    // SAFETY: a mediated grant's spawn service maps one page read/write at DMA_VA before this
    // program runs; a direct grant's startup page lists a region of at least one page, which
    // `direct::take` checked before any access.
    unsafe { MappedWindow::new(TRANSPORT.region(DMA_VA), PAGE_BYTES) }
}

/// How many receive and transmit buffers fit, and how big each is. Two of each keeps a spare in
/// flight; 0x2C0 bytes holds a small frame plus the virtio header.
const RECEIVE_BUFS: usize = 2;
const TRANSMIT_BUFS: usize = 2;
const BUF: u64 = 0x2C0;
const BUF_BASE: u64 = 0x400;

/// The interface MTU. Small because the buffers are small (single-page DMA region); slirp's DHCP,
/// DNS, and small TCP segments fit. A recorded demonstrator caveat, not a protocol limit.
pub(crate) const MTU: usize = 576;

fn receive_buf(i: usize) -> u64 {
    BUF_BASE + i as u64 * BUF
}
fn transmit_buf(i: usize) -> u64 {
    BUF_BASE + (RECEIVE_BUFS as u64 + i as u64) * BUF
}

// Raw DMA-page and device-register access. The DMA page is one contiguous physical frame mapped at
// `window()`'s base, so a physical address the device needs is `direct_memory_access_phys + offset`.
// Bounds-checked against the page by `window()` (milestone 139 (drive the unsafe count down))
// instead of trusted by hand at every call site.
fn r8(off: u64) -> u8 {
    window().read_volatile::<u8>(off)
}
fn r16(off: u64) -> u16 {
    window().read_volatile::<u16>(off)
}
fn r32(off: u64) -> u32 {
    window().read_volatile::<u32>(off)
}
fn w8(off: u64, v: u8) {
    window().write_volatile::<u8>(off, v);
}
fn w16(off: u64, v: u16) {
    window().write_volatile::<u16>(off, v);
}

fn mr(off: u64) -> u32 {
    TRANSPORT.read_register(off)
}
fn mw(off: u64, v: u32) {
    TRANSPORT.write_register(off, v);
}

fn write_desc(desc_base: u64, i: u64, addr: u64, len: u32, flags: u16, next: u16) {
    let b = desc_base + i * 16;
    window().write_volatile(b, addr);
    window().write_volatile(b + 8, len);
    window().write_volatile(b + 12, flags);
    window().write_volatile(b + 14, next);
}

/// The device the process holds a grant for.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane milestone/1113-virtio-register-map-test.
struct LiveRegisters;

impl VirtualIoRegisters for LiveRegisters {
    fn read(&mut self, offset: u64) -> u32 {
        mr(offset)
    }
    fn write(&mut self, offset: u64, value: u32) {
        mw(offset, value);
    }
    fn setup_queue(&mut self, entries: u64, queue: u64) -> i64 {
        TRANSPORT.setup_queue(entries, queue)
    }
}

/// The virtio-net device, behind `net_stack`'s `Nic`. Holds the ring bookkeeping; the buffers
/// and descriptor tables live in the DMA page at fixed offsets.
pub(crate) struct VirtualIoNet {
    direct_memory_access_phys: u64,
    receive_avail: u16,
    receive_seen: u16, // receive used-ring index already drained
    transmit_avail: u16,
    transmit_next: usize,
}

impl VirtualIoNet {
    /// Bring the NIC up: the modern handshake, both queues through the kernel, and every receive
    /// buffer posted so the device has somewhere to put inbound frames from the first instant.
    pub fn bring_up(direct_memory_access_phys: u64) -> VirtualIoNet {
        bring_up_device(&mut LiveRegisters);

        let mut dev = VirtualIoNet {
            direct_memory_access_phys,
            receive_avail: 0,
            receive_seen: 0,
            transmit_avail: 0,
            transmit_next: 0,
        };

        // A permanent descriptor per receive buffer, then publish them all as available.
        for i in 0..RECEIVE_BUFS {
            write_desc(
                RECEIVE_DESCRIPTOR_TABLE_OFFSET_BYTES,
                i as u64,
                dev.direct_memory_access_phys + receive_buf(i),
                BUF as u32,
                DESCRIPTOR_FLAG_DEVICE_WRITES,
                0,
            );
        }
        for i in 0..RECEIVE_BUFS {
            let slot = (dev.receive_avail % QUEUE_ENTRIES) as u64;
            w16(RECEIVE_AVAILABLE_RING_OFFSET_BYTES + 4 + slot * 2, i as u16);
            dev.receive_avail = dev.receive_avail.wrapping_add(1);
        }
        virtual_io_ring_barrier();
        w16(RECEIVE_AVAILABLE_RING_OFFSET_BYTES + 2, dev.receive_avail);
        virtual_io_ring_barrier();
        dev.notify(RECEIVE_QUEUE_NUMBER);
        dev
    }

    fn notify(&self, q: u64) {
        TRANSPORT.notify(q);
    }

    /// Quiet the device's interrupt and re-enable the line at the controller, after a `WAIT`
    /// returned. The server calls this each wakeup, the disk driver's discipline.
    #[doc(alias = "irq")]
    pub(crate) fn acknowledge_interrupt(&self) {
        let istatus = mr(INTERRUPT_STATUS_REGISTER);
        mw(INTERRUPT_ACKNOWLEDGE_REGISTER, istatus);
        interrupt_acknowledge(INTERRUPT); // re-enable the interrupt the kernel masked when it fired
    }

    /// Take one received frame, if the receive used ring has advanced. Copies the frame out (minus
    /// the virtio header) and re-posts the buffer so the device can fill it again.
    pub(crate) fn receive_frame(&mut self) -> Option<Vec<u8>> {
        let used_idx = r16(RECEIVE_USED_RING_OFFSET_BYTES + 2);
        if used_idx == self.receive_seen {
            return None;
        }
        // used ring element: { u32 id; u32 len } at RECEIVE_USED_RING_OFFSET_BYTES + 4 + slot*8.
        let slot = (self.receive_seen % QUEUE_ENTRIES) as u64;
        let id = r32(RECEIVE_USED_RING_OFFSET_BYTES + 4 + slot * 8) as usize; // descriptor head = buffer index
        let total = r32(RECEIVE_USED_RING_OFFSET_BYTES + 4 + slot * 8 + 4) as u64; // bytes written incl the virtio header

        // `id` and `total` are device-written and untrusted (nifeos/record:notes/shared-page-audit.md, finding
        // 6): an unchecked `id` walks `receive_buf(id)` out of the DMA page, an unchecked `total`
        // reads past the buffer. Fail closed: drop a completion naming a buffer never posted,
        // without re-posting it (a bogus `id` does not say which), and truncate a length to the
        // buffer. nifeos/record:notes/net/the-driver-and-dhcp.md has the worked case.
        if id >= RECEIVE_BUFS {
            self.receive_seen = self.receive_seen.wrapping_add(1);
            return None;
        }
        let frame_len = total
            .saturating_sub(NET_HEADER_BYTES)
            .min(BUF - NET_HEADER_BYTES);

        let base = receive_buf(id) + NET_HEADER_BYTES;
        let mut v = vec![0u8; frame_len as usize];
        for (k, byte) in v.iter_mut().enumerate() {
            *byte = r8(base + k as u64);
        }

        self.receive_seen = self.receive_seen.wrapping_add(1);
        // Re-post this buffer (its descriptor is permanent) so the device reuses it.
        let aslot = (self.receive_avail % QUEUE_ENTRIES) as u64;
        w16(
            RECEIVE_AVAILABLE_RING_OFFSET_BYTES + 4 + aslot * 2,
            id as u16,
        );
        virtual_io_ring_barrier();
        self.receive_avail = self.receive_avail.wrapping_add(1);
        w16(RECEIVE_AVAILABLE_RING_OFFSET_BYTES + 2, self.receive_avail);
        virtual_io_ring_barrier();
        self.notify(RECEIVE_QUEUE_NUMBER);
        Some(v)
    }

    /// Transmit one frame: prepend the zero virtio header, post the next transmit buffer's
    /// descriptor, and ring the device. Waits briefly for a buffer to free if all are in flight.
    pub(crate) fn transmit_frame(&mut self, frame: &[u8]) {
        let i = self.transmit_next;
        // Do not overwrite a buffer the device has not finished sending. Under slirp this never
        // actually spins, but a bounded wait keeps a slow completion from corrupting an in-flight
        // frame. The transmit used ring advances once per consumed descriptor.
        if self
            .transmit_avail
            .wrapping_sub(r16(TRANSMIT_USED_RING_OFFSET_BYTES + 2))
            >= TRANSMIT_BUFS as u16
        {
            for _ in 0..100_000 {
                if self
                    .transmit_avail
                    .wrapping_sub(r16(TRANSMIT_USED_RING_OFFSET_BYTES + 2))
                    < TRANSMIT_BUFS as u16
                {
                    break;
                }
                core::hint::spin_loop();
            }
        }

        let buf = transmit_buf(i);
        for k in 0..NET_HEADER_BYTES {
            w8(buf + k, 0);
        }
        for (k, &byte) in frame.iter().enumerate() {
            w8(buf + NET_HEADER_BYTES + k as u64, byte);
        }
        write_desc(
            TRANSMIT_DESCRIPTOR_TABLE_OFFSET_BYTES,
            i as u64,
            self.direct_memory_access_phys + buf,
            (NET_HEADER_BYTES + frame.len() as u64) as u32,
            0, // device reads the buffer (transmit)
            0,
        );
        let slot = (self.transmit_avail % QUEUE_ENTRIES) as u64;
        w16(
            TRANSMIT_AVAILABLE_RING_OFFSET_BYTES + 4 + slot * 2,
            i as u16,
        );
        virtual_io_ring_barrier();
        self.transmit_avail = self.transmit_avail.wrapping_add(1);
        w16(
            TRANSMIT_AVAILABLE_RING_OFFSET_BYTES + 2,
            self.transmit_avail,
        );
        virtual_io_ring_barrier();
        self.notify(TRANSMIT_QUEUE_NUMBER);
        self.transmit_next = (self.transmit_next + 1) % TRANSMIT_BUFS;
    }
}
