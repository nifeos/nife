use core::sync::atomic::{Ordering, fence};

use driver_process_contract::device_hand_off::KeyboardRole;
use memory_address_kinds::PhysicalMemoryAddress;
use moho_abi::compositor::{Request, input_ring};

use super::*;
use crate::capability_object::{
    Rights, interrupt_capability, rendezvous_capability, virtual_io_capability,
};
use crate::sched::RendezvousId;

/// Where the driver maps its DMA page and the input ring. Must match `components/src/keyboard_driver.rs`.
const DMA_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0090_0000,
    ))
    .start()
    .get();
const RING_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0082_0000,
    ))
    .start()
    .get();

/// One page: a keyboard's event queue is eight eight-byte records, and a device gets the grant it
/// needs and no more.
pub(super) const DMA_PAGE_FRAMES: u64 = 1;

pub struct Wiring {
    /// The driver's status endpoint.
    pub report: RendezvousId,
    /// The doorbell the driver rings. The kernel holds READ here, playing the compositor.
    pub doorbell: RendezvousId,
    /// The input ring's frame, so the kernel can read what was typed.
    pub ring: u64,
    /// The rendezvous the keyboard's interrupt is bound to.
    pub interrupt_ep: RendezvousId,
    /// The keyboard's interrupt line, which [`Wiring::stop`] gives back.
    pub intid: u32,
    /// The driver's thread, which owns the interrupt line until it is gone.
    driver: crate::thread::ThreadId,
    taken: u32,
    /// True when the driver drives the function itself on a direct grant, behind the IOMMU,
    /// rather than through the kernel's `VirtualIo` mediation.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
    pub granted_direct: bool,
}

/// A virtio keyboard, wired and confined but driven by nobody yet: what [`wire_device`] returns,
/// [`display_service::GpuDevice`]'s twin. [`start`] drives it, and `kernel::user::boot_progenitor`
/// grants it to the progenitor. Name: provisional.
pub(crate) struct KeyboardDevice {
    /// The `VirtualIo` capability's id.
    pub vid: u64,
    /// The event interrupt, routed and enabled.
    pub intid: u32,
    /// The one DMA page's physical base, which the page also carries at
    /// `moho_abi::virtual_io::DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET`.
    pub dma: u64,
    /// The rendezvous the interrupt is bound to, which a bench row watches.
    pub interrupt_ep: RendezvousId,
}

/// Find the keyboard, build its DMA page, route its interrupt and register its confined
/// transport, and spawn nothing. `None` if no virtio-input function is on the bus.
pub(crate) fn wire_device() -> Option<KeyboardDevice> {
    let Some(d) = crate::pci::find_input_device() else {
        crate::println!("  keyboard: REFUSED, no keyboard function is found");
        return None;
    };
    wire_found_device(d)
}

/// [`wire_device`] for a function already found and brought up.
fn wire_found_device(d: crate::pci::PciVirtualIoDevice) -> Option<KeyboardDevice> {
    // Zeroed so no stale descriptor and no stale event is ever visible to the device or to us.
    // A direct carve refused for want of memory falls back to here: no region wires nothing.
    let Some(dma) = crate::memory::alloc_contiguous_zeroed(DMA_PAGE_FRAMES as usize) else {
        crate::println!("  keyboard: REFUSED, no contiguous DMA region is free");
        return None;
    };
    let dma = dma.physical_address();
    // Where the page is, in the page
    // (`moho_abi::virtual_io::DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET`): the driver
    // reads it there rather than from `arg1`, so a supervisor that holds only the frame capability
    // can build it.
    super::write_dma_phys(dma);

    // Registered before the line is routed, so a refusal here leaves no route behind (milestone
    // 1065 step 1).
    let Some(vid) = crate::virtual_io::register(
        crate::virtual_io::Transport::pci(&d),
        PhysicalMemoryAddress::new(dma),
        DMA_PAGE_FRAMES * FRAME_BYTES,
        Some(d.rid),
    ) else {
        crate::println!("  keyboard: REFUSED, the transport did not register it");
        free_contiguous(dma);
        return None;
    };

    let interrupt_ep = crate::sched::create_rendezvous();
    // A line that already has a driver is refused (step 1 of milestone 1065 (MSI replaces the
    // interrupt lines on aarch64 and riscv64)), and the keyboard is not wired: its driver would
    // wait on interrupts that go to the other one.
    if !super::route_interrupt_or_report(d.intid, interrupt_ep, "keyboard", Some(d.rid)) {
        crate::virtual_io::unregister(vid);
        free_contiguous(dma);
        return None;
    }
    crate::arch::interrupt_controller::enable(d.intid);

    Some(KeyboardDevice {
        vid,
        intid: d.intid,
        dma,
        interrupt_ep,
    })
}

/// Wire and spawn the keyboard driver. `None` if no virtio-input function is on the bus.
///
/// The kernel keeps the doorbell's receiving half and the ring, standing in for the compositor; a
/// real system hands both to `compositor` and the driver does not change.
pub fn start(image: &'static [u8]) -> Option<Wiring> {
    let d = crate::pci::find_input_device()?;
    // A function the IOMMU confines gets the direct grant (milestone 1202 (direct transports for
    // the other four virtio drivers)); every other one the mediated grant.
    if let Ok(window) = super::virtual_io_grant::choose(&d) {
        return start_direct(image, &d, &window);
    }
    let KeyboardDevice {
        vid,
        intid,
        dma,
        interrupt_ep,
    } = wire_found_device(d)?;
    let ring = crate::memory::alloc_zeroed()
        .expect("no frame for the input ring")
        .physical_address();

    let report = crate::sched::create_rendezvous();
    let doorbell = crate::sched::create_rendezvous();

    let maps = [
        Mapping {
            va: DMA_VA,
            phys: dma,
            flags: Flags::user_data(),
        },
        Mapping {
            va: RING_VA,
            phys: ring,
            flags: Flags::user_data(),
        },
    ];
    let driver = crate::sched::spawn(move || {
        run(
            image,
            Spawn {
                arg0: 0,
                arg1: 0, // no physical address: the DMA page carries its own
                arg2: 0,
                grants: &[
                    rendezvous_capability(report, Rights::WRITE), // slot 0: status
                    interrupt_capability(intid),                  // slot 1: the event interrupt
                    virtual_io_capability(vid),                   // slot 2: the confined transport
                    rendezvous_capability(doorbell, Rights::WRITE), // slot 3: ring the compositor
                ],
                maps: &maps,
                windows: &[],
            },
        )
    })
    .expect("could not spawn the keyboard driver");
    // The driver's death gives the line back (milestone 1065 step 1): on a board where the
    // keyboard shares its line, the next driver of that line binds once this one is stopped.
    super::own_interrupt_line_or_report(intid, interrupt_ep, driver, "keyboard");

    Some(Wiring {
        report,
        doorbell,
        ring,
        interrupt_ep,
        intid,
        driver,
        taken: 0,
        granted_direct: false,
    })
}

/// [`start`] on a direct grant of `d`: the function's structure pages and a one-page DMA region the
/// IOMMU confines in place of the `VirtualIo` capability, the input ring as before, and slot 2
/// filled with a stand-in the driver never uses, so slot 3 stays the doorbell. `None` when
/// [`super::virtual_io_grant::carve`] finds no frame, the IOMMU refuses the function, or the line
/// already has a driver.
fn start_direct(
    image: &'static [u8],
    d: &crate::pci::PciVirtualIoDevice,
    window: &driver_process_contract::virtual_io::RegisterWindow,
) -> Option<Wiring> {
    // The role is the mode, and the kernel's stand-in compositor wants the ring mode.
    let direct =
        super::virtual_io_grant::carve(d, window, KeyboardRole::Ring, DMA_PAGE_FRAMES as usize)?;
    let interrupt_ep = crate::sched::create_rendezvous();
    // A line that already has a driver is refused (milestone 1065 step 1). The carved region stays
    // the function's, as it does across grants.
    if !super::route_interrupt_or_report(d.intid, interrupt_ep, "keyboard", Some(d.rid)) {
        return None;
    }
    crate::arch::interrupt_controller::enable(d.intid);
    let intid = d.intid;
    let ring = crate::memory::alloc_zeroed()
        .expect("no frame for the input ring")
        .physical_address();
    let report = crate::sched::create_rendezvous();
    let doorbell = crate::sched::create_rendezvous();

    let driver = crate::sched::spawn(move || {
        // The grant's pages (the record's among them), then the input ring. Built here, on the new
        // thread's stack, so the spawner's frame holds the grant once and stays under the guard
        // page.
        let mut maps = [Mapping {
            va: 0,
            phys: 0,
            flags: Flags::user_data(),
        };
            driver_process_contract::virtual_io::MAXIMUM_REGISTER_PAGES
                + super::virtual_io_grant::MAXIMUM_DATA_PLANE_PAGES
                + 2];
        let granted = direct.maps().len();
        maps[..granted].copy_from_slice(direct.maps());
        maps[granted] = Mapping {
            va: RING_VA,
            phys: ring,
            flags: Flags::user_data(),
        };
        run(
            image,
            Spawn {
                arg0: 0,
                arg1: 0,
                arg2: 0,
                grants: &[
                    rendezvous_capability(report, Rights::WRITE), // slot 0: status
                    interrupt_capability(intid),                  // slot 1: the event interrupt
                    rendezvous_capability(report, Rights::WRITE), // slot 2: an unused stand-in
                    rendezvous_capability(doorbell, Rights::WRITE), // slot 3: ring the compositor
                ],
                maps: &maps[..=granted],
                windows: &direct.windows,
            },
        )
    })
    .expect("could not spawn the keyboard driver");
    // The driver's death gives the line back (milestone 1065 step 1).
    super::own_interrupt_line_or_report(intid, interrupt_ep, driver, "keyboard");

    Some(Wiring {
        report,
        doorbell,
        ring,
        interrupt_ep,
        intid,
        driver,
        taken: 0,
        granted_direct: true,
    })
}

/// Give `dma`, a run of [`DMA_PAGE_FRAMES`] frames nobody else holds, back to the allocator.
fn free_contiguous(dma: u64) {
    for k in 0..DMA_PAGE_FRAMES {
        crate::memory::free(page_frames::PageFrame::from_physical_address(
            dma + k * FRAME_BYTES,
        ));
    }
}

impl Wiring {
    /// **Stop the driver and wait until it is gone**, which gives its interrupt line back. The
    /// driver spends its life blocked in `Interrupt::WAIT`, where an armed kill is never spent, so
    /// the kill is followed by a wake on its interrupt rendezvous. `false` if it is still present
    /// after a second.
    ///
    /// Name: provisional (milestone 1065 step 1's lane, 2026-12-01 UTC).
    #[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
    pub fn stop(&self) -> bool {
        crate::sched::kill_thread(self.driver);
        let deadline = crate::arch::timer::now() + crate::arch::timer::frequency();
        while crate::sched::is_thread_present(self.driver) {
            if crate::arch::timer::now() >= deadline {
                return false;
            }
            crate::sched::interrupt_notify(self.interrupt_ep);
            crate::sched::yield_now();
        }
        true
    }

    /// Take what the driver has typed into the ring, by the reader's rule of
    /// `moho_abi::compositor::input_ring`, advancing the consumed count the way a compositor does.
    /// Returns how many bytes landed in `out`.
    pub fn take_typed(&mut self, out: &mut [u8]) -> usize {
        let base = mmu::phys_to_virt(self.ring);
        let produced = self.produced_count();
        // The produced count is published after the bytes it advertises; read it before them.
        //
        // PAIR: the release fence in `ring_publish` in components/src/keyboard_driver.rs.
        fence(Ordering::Acquire);
        let (first, waiting) = input_ring::unread(self.taken, produced);
        let n = out.len().min(waiting as usize);
        for (k, byte) in out[..n].iter_mut().enumerate() {
            let at = base + input_ring::byte_offset_bytes(first.wrapping_add(k as u32)) as u64;
            // SAFETY: inside the ring frame.
            *byte = unsafe { core::ptr::read_volatile(at as *const u8) };
        }
        self.taken = first.wrapping_add(n as u32);
        // PAIR: the acquire fence in `ring_push` in components/src/keyboard_driver.rs, after it
        // loads the consumed count.
        fence(Ordering::Release);
        self.write_consumed_count();
        n
    }

    /// The ring's produced count, which the driver writes.
    ///
    /// Name: provisional, minted 2026-12-25 (UTC) by lane/5220-compositor-doorbell.
    pub fn produced_count(&self) -> u32 {
        let at = mmu::phys_to_virt(self.ring) + input_ring::PRODUCED_OFFSET_BYTES as u64;
        // SAFETY: inside the ring frame this kernel allocated and shares with the driver.
        unsafe { core::ptr::read_volatile(at as *const u32) }
    }

    /// Make the ring full to the driver: set the consumed count to the produced count less
    /// [`input_ring::CAPACITY_BYTES`].
    ///
    /// Name: provisional, minted 2026-12-25 (UTC) by lane/5220-compositor-doorbell.
    pub fn fill_ring(&mut self) {
        self.taken = self
            .produced_count()
            .wrapping_sub(input_ring::CAPACITY_BYTES as u32);
        // PAIR: the acquire fence in `ring_push` in components/src/keyboard_driver.rs, after it
        // loads the consumed count.
        fence(Ordering::Release);
        self.write_consumed_count();
    }

    /// Store this side's consumed count in the ring. The caller has fenced.
    fn write_consumed_count(&self) {
        let at = mmu::phys_to_virt(self.ring) + input_ring::CONSUMED_OFFSET_BYTES as u64;
        // SAFETY: inside the ring frame; the consumed count is ours to write.
        unsafe { core::ptr::write_volatile(at as *mut u32, self.taken) };
    }

    /// Answer the driver's `COMMIT`, the way a compositor would after compositing. Returns the
    /// counter reading taken as the `COMMIT` arrived, before the reply, for `bench::keyboard`.
    pub fn answer_doorbell(&self) -> u64 {
        let m = crate::sched::inter_process_communication_receive_capability(self.doorbell);
        let arrived = crate::arch::timer::now();
        let crate::capability_object::Object::Reply(..) = *crate::sched::current_capability(m[1])
            .expect("the keyboard driver's ring was not a CALL")
            .object()
        else {
            panic!("the keyboard driver rang without a reply capability");
        };
        assert_eq!(
            Request::decode(m[0], m[2]),
            Ok(Request::Commit),
            "the keyboard driver rang with something other than COMMIT",
        );
        crate::sched::ipc_reply(m[1], [0, 0]).expect("consume the one-shot reply");
        arrived
    }
}
