use memory_address_kinds::PhysicalMemoryAddress;

use super::*;

/// The device-writable descriptor flag, bit 1. The kernel validator does not name it (it bounds
/// addresses whichever way the device moves the bytes), but the receive-direction tests set it
/// to build a descriptor the *device writes into*, which is what a virtio-net RX buffer is.
const VIRTQ_DESC_F_WRITE: u16 = 2;

// Read/write the direct map at a physical address. One set serves both the fake driver region
// and the fake shadow region below, since they take absolute addresses. `run_q` wraps these
// functions in closures that unwrap the address.
fn r16(p: u64) -> u16 {
    // SAFETY: `phys` lies in the DMA region, which `mmu::map_everything` covers, so `phys_to_virt` names mapped memory. Volatile because this is the DRIVER's memory: the validator must read what is there now, not a value the compiler cached.
    unsafe {
        core::ptr::read_volatile(
            mmu::phys_to_virt(PhysicalMemoryAddress::new(p)).get() as *const u16
        )
    }
}
fn r64(p: u64) -> u64 {
    // SAFETY: `phys` lies in the DMA region, which `mmu::map_everything` covers, so `phys_to_virt` names mapped memory. Volatile because this is the DRIVER's memory: the validator must read what is there now, not a value the compiler cached.
    unsafe {
        core::ptr::read_volatile(
            mmu::phys_to_virt(PhysicalMemoryAddress::new(p)).get() as *const u64
        )
    }
}
fn w16(p: u64, v: u16) {
    // SAFETY: the shadow ring is a kernel-owned frame reached through the direct map, so this is an ordinary store to memory only the kernel names.
    unsafe {
        core::ptr::write_volatile(
            mmu::phys_to_virt(PhysicalMemoryAddress::new(p)).get() as *mut u16,
            v,
        );
    }
}
fn w64(p: u64, v: u64) {
    // SAFETY: the shadow ring is a kernel-owned frame reached through the direct map, so this is an ordinary store to memory only the kernel names.
    unsafe {
        core::ptr::write_volatile(
            mmu::phys_to_virt(PhysicalMemoryAddress::new(p)).get() as *mut u64,
            v,
        );
    }
}

/// Write descriptor `i` of the table at `desc`: { u64 addr; u32 len; u16 flags; u16 next }.
fn write_desc(desc: u64, i: u64, addr: u64, len: u32, flags: u16, next: u16) {
    let d = desc + i * 16;
    w64(d, addr);
    w64(d + 8, len as u64); // len in the low half; flags/next written over the high half next
    w16(d + 12, flags);
    w16(d + 14, next);
}

/// A fake driver DMA region and a fake shadow region, each a real frame reached through the
/// direct map. Returns their physical bases and the region size. Free both with [`free_regions`].
fn two_regions() -> (u64, u64, u64) {
    let driver = crate::memory::alloc()
        .expect("no driver frame")
        .physical_address()
        .get();
    let shadow = crate::memory::alloc()
        .expect("no shadow frame")
        .physical_address()
        .get();
    (driver, shadow, page_frames::FRAME_BYTES)
}
fn free_regions(driver: u64, shadow: u64) {
    let driver = PhysicalMemoryAddress::new(driver);
    crate::memory::free(page_frames::PageFrame::from_physical_address(driver));
    let shadow = PhysicalMemoryAddress::new(shadow);
    crate::memory::free(page_frames::PageFrame::from_physical_address(shadow));
}

/// Drive `validate_and_shadow` against the fake regions with the standard closures. Queue 0,
/// the single-queue shape the disk uses.
fn run(driver: u64, size: u64, shadow: u64, from: u16, to: u16) -> bool {
    run_q(driver, size, shadow, 0, from, to)
}

/// Drive `validate_and_shadow` for a specific queue, applying that queue's ring-block offset in
/// both the driver region and the shadow, exactly as `notify(id, queue)` does. Lets a test
/// exercise queue 1 (virtio-net's transmit queue) on its own block.
fn run_q(driver: u64, size: u64, shadow: u64, q: u16, from: u16, to: u16) -> bool {
    let block = queue_block(q);
    validate_and_shadow(
        VirtualDeviceAddress::new(driver),
        size,
        PhysicalMemoryAddress::new(driver + block + DESCRIPTOR_TABLE_OFFSET_BYTES),
        PhysicalMemoryAddress::new(driver + block + AVAILABLE_RING_OFFSET_BYTES),
        PhysicalMemoryAddress::new(shadow + block + DESCRIPTOR_TABLE_OFFSET_BYTES),
        PhysicalMemoryAddress::new(shadow + block + AVAILABLE_RING_OFFSET_BYTES),
        from,
        to,
        &|p| r16(p.get()),
        &|p| r64(p.get()),
        &|p, v| w16(p.get(), v),
        &|p, v| w64(p.get(), v),
    )
}

/// Build a fake DMA region and exercise the security-critical check: a descriptor pointing
/// OUTSIDE the region is refused, one inside is accepted, and a `next`-cycle cannot hang it.
#[test_case]
fn the_validator_refuses_a_descriptor_that_escapes_the_dma_region() {
    let (driver, shadow, size) = two_regions();
    let desc = driver + DESCRIPTOR_TABLE_OFFSET_BYTES;
    let avail = driver + AVAILABLE_RING_OFFSET_BYTES;

    // --- a GOOD chain: header + data + status, all inside the region ---
    write_desc(desc, 0, driver + 0x200, 16, VIRTQ_DESC_F_NEXT, 1);
    write_desc(desc, 1, driver + 0x400, 512, VIRTQ_DESC_F_NEXT, 2);
    write_desc(desc, 2, driver + 0x600, 1, 0, 0);
    w16(avail + 4, 0); // ring[0] = head 0
    w16(avail + 2, 1); // avail.idx = 1
    assert!(
        run(driver, size, shadow, 0, 1),
        "a chain wholly inside the region was rejected",
    );

    // --- the ATTACK: descriptor 1 points at kernel memory (the kernel image) ---
    write_desc(
        desc,
        1,
        0xffff_0000_4008_0000,
        512,
        VIRTQ_DESC_F_NEXT | 2,
        2,
    );
    assert!(
        !run(driver, size, shadow, 0, 1),
        "a descriptor pointing at kernel memory was NOT refused",
    );

    // --- a length that overflows the region by one byte ---
    write_desc(desc, 1, driver + size - 256, 512, VIRTQ_DESC_F_NEXT | 2, 2);
    assert!(
        !run(driver, size, shadow, 0, 1),
        "a descriptor running past the end of the region was NOT refused",
    );

    // --- a next-pointer cycle must terminate, not hang ---
    write_desc(desc, 0, driver + 0x200, 16, VIRTQ_DESC_F_NEXT, 1);
    write_desc(desc, 1, driver + 0x400, 16, VIRTQ_DESC_F_NEXT, 0); // 1 -> 0 -> 1 -> ...
    assert!(
        run(driver, size, shadow, 0, 1),
        "a bounded cyclic chain with valid addresses should still validate (and terminate)",
    );

    free_regions(driver, shadow);
}

/// The shadow ring closes the time-of-check/time-of-use race: after validation copies a good
/// chain into the shadow, mutating the driver's descriptor leaves the shadow the device reads
/// holding the validated address.
///
/// # BUGS
///
/// - The two are separate allocations, so this cannot fail whatever the code does. That the
///   device's queue registers get the shadow's address, never the driver's, is asserted nowhere
///   (`nifeos/record:notes/confinement-claims.md`, row 17).
#[test_case]
fn the_shadow_ring_is_immune_to_a_descriptor_mutated_after_validation() {
    let (driver, shadow, size) = two_regions();
    let desc = driver + DESCRIPTOR_TABLE_OFFSET_BYTES;
    let avail = driver + AVAILABLE_RING_OFFSET_BYTES;
    let shadow_desc = shadow + DESCRIPTOR_TABLE_OFFSET_BYTES;
    let shadow_avail = shadow + AVAILABLE_RING_OFFSET_BYTES;

    // One valid in-region descriptor, published as head 0.
    let good_addr = driver + 0x200;
    write_desc(desc, 0, good_addr, 512, 0, 0);
    w16(avail + 4, 0); // ring[0] = head 0
    w16(avail + 2, 1); // avail.idx = 1

    assert!(
        run(driver, size, shadow, 0, 1),
        "a valid descriptor was rejected"
    );
    assert_eq!(
        r64(shadow_desc),
        good_addr,
        "the shadow did not receive the validated descriptor",
    );
    assert_eq!(
        r16(shadow_avail + 2),
        1,
        "the shadow avail.idx was not published"
    );

    // The driver now aims its descriptor at kernel memory, AFTER the check. On async-DMA
    // hardware this is the race. The device reads the shadow, which must be untouched.
    w64(desc, 0xffff_0000_4008_0000);
    assert_eq!(
        r64(shadow_desc),
        good_addr,
        "a post-validation write to the driver's descriptor reached the shadow the device \
         reads: the TOCTOU race is open",
    );

    free_regions(driver, shadow);
}

/// An indirect descriptor is refused even when it points inside the region: the table it names
/// is never copied into the shadow, so it is not what the device ultimately acts on.
#[test_case]
fn the_validator_refuses_an_indirect_descriptor() {
    let (driver, shadow, size) = two_regions();
    let desc = driver + DESCRIPTOR_TABLE_OFFSET_BYTES;
    let avail = driver + AVAILABLE_RING_OFFSET_BYTES;

    // desc[0]: a legal in-region address, but flagged INDIRECT.
    write_desc(desc, 0, driver + 0x200, 128, VIRTQ_DESC_F_INDIRECT, 0);
    w16(avail + 4, 0); // ring[0] = head 0
    w16(avail + 2, 1); // avail.idx = 1

    assert!(
        !run(driver, size, shadow, 0, 1),
        "an indirect descriptor was accepted: the device could follow its unvalidated table \
         out of the DMA region",
    );

    free_regions(driver, shadow);
}

/// Feature negotiation strips `INDIRECT_DESC` (bit 28) and `RING_PACKED` (bit 34), which the
/// validator cannot police, and passes every other bit through.
#[test_case]
fn feature_negotiation_strips_indirect_and_packed() {
    // Low word (sel 0): INDIRECT_DESC at bit 28 is cleared; unrelated bits survive.
    let asked_lo = (1 << 28) | (1 << 5) | 1; // indirect + two blk feature bits
    let got_lo = sanitize_driver_features(0, asked_lo);
    assert_eq!(got_lo & (1 << 28), 0, "INDIRECT_DESC was not stripped");
    assert_eq!(got_lo, (1 << 5) | 1, "a non-ring feature bit was disturbed");

    // High word (sel 1): RING_PACKED is feature bit 34, i.e. bit 2 of the high word.
    let asked_hi = (1 << 2) | 1; // packed + VERSION_1 (bit 32 = high-word bit 0)
    let got_hi = sanitize_driver_features(1, asked_hi);
    assert_eq!(got_hi & (1 << 2), 0, "RING_PACKED was not stripped");
    assert_eq!(got_hi & 1, 1, "VERSION_1 must survive negotiation");
}

/// `VIRTIO_BLK_F_FLUSH` (bit 9) survives negotiation. Its loss would be silent: the block server
/// would see no flush, `moho_abi::file_system::Operation::SYNC` would answer `EOPNOTSUPP`, and no server
/// could back the `VOLUME_FULL_SYNC` bit it advertises to macOS.
#[test_case]
fn feature_negotiation_leaves_the_blk_flush_bit_alone() {
    const F_FLUSH_LO: u32 = 1 << 9; // VIRTIO_BLK_F_FLUSH
    assert_eq!(
        sanitize_driver_features(0, F_FLUSH_LO),
        F_FLUSH_LO,
        "VIRTIO_BLK_F_FLUSH must reach the device: the block server's whole durability answer \
         is whether it was negotiated (components/src/block_driver_roles.rs's F_FLUSH_LO)"
    );
    // And alongside the bit that is stripped.
    assert_eq!(
        sanitize_driver_features(0, F_FLUSH_LO | (1 << 28)),
        F_FLUSH_LO
    );
}

/// A PCI queue in range but never set up has no doorbell, so `notify` refuses it rather than
/// write through `phys_to_virt(0)`.
///
/// A unit test of the predicate, not the system call: it builds both transports by hand and touches
/// no device, so it runs in configurations with no PCI virtio function.
#[test_case]
fn a_pci_queue_has_no_doorbell_until_it_is_set_up() {
    // Plausible-looking BAR addresses. Nothing here is ever dereferenced: `is_doorbell_ready`
    // only compares the resolved doorbell against zero.
    let mut t = Transport::Pci {
        common: 0x4010_0000,
        notify_base: 0x4010_3000,
        notify_mult: 4,
        device_type: 2,
        notify_addr: [0; MAXIMUM_QUEUES],
        isr: 0x4010_2000,
        msix_vector: crate::pci::VIRTUAL_IO_MSIX_NO_VECTOR,
        device_config: None,
    };
    assert!(
        !t.is_doorbell_ready(0),
        "a PCI queue reported a doorbell before setup_queue resolved one; ringing it would \
         write through phys_to_virt(0)",
    );

    // What setup_queue does to the field, without the register traffic.
    if let Transport::Pci { notify_addr, .. } = &mut t {
        notify_addr[0] = 0x4010_3000;
    }
    assert!(
        t.is_doorbell_ready(0),
        "a resolved doorbell was still reported as absent, which would refuse every notify",
    );
    assert!(
        !t.is_doorbell_ready(1),
        "setting up queue 0 must not vouch for queue 1: each queue resolves its own doorbell",
    );

    // The mmio transport has one fixed notify register, so every in-range queue is ringable.
    let m = Transport::Mmio {
        mmio_phys: 0x0a00_0000,
    };
    assert!(
        m.is_doorbell_ready(0) && m.is_doorbell_ready(1),
        "the mmio transport gained a per-queue doorbell it does not have",
    );
}

/// A jump in `avail.idx` larger than the ring is refused, not walked: otherwise a hostile driver
/// spins the walk under the `DEVICES` lock with interrupts masked. Every entry here is valid, so
/// only the jump-size guard can refuse.
#[test_case]
fn the_validator_refuses_more_new_entries_than_the_ring_can_hold() {
    let (driver, shadow, size) = two_regions();
    let desc = driver + DESCRIPTOR_TABLE_OFFSET_BYTES;
    let avail = driver + AVAILABLE_RING_OFFSET_BYTES;

    // Fill the whole ring with individually valid single-descriptor entries.
    for i in 0..QUEUE_ENTRIES as u64 {
        write_desc(desc, i, driver + 0x200 + i * 8, 8, 0, 0);
        w16(avail + 4 + i * 2, i as u16); // ring[i] = head i
    }

    // Exactly QUEUE_ENTRIES new entries is legal: the ring holds that many.
    assert!(
        run(driver, size, shadow, 0, QUEUE_ENTRIES),
        "a batch of exactly QUEUE_ENTRIES valid entries was refused",
    );

    // One more than the ring can hold is refused, though every descriptor is valid.
    assert!(
        !run(driver, size, shadow, 0, QUEUE_ENTRIES + 1),
        "a jump of QUEUE_ENTRIES+1 was walked instead of refused: a hostile avail.idx could spin the \
         validator up to 65535 times with interrupts masked",
    );

    free_regions(driver, shadow);
}

/// The receive direction is confined: a device-writable descriptor aimed outside the region is
/// refused, so a device cannot write a received packet over the kernel. The in-region buffer that
/// validates first shows the refusal is about the address, not the direction flag.
#[test_case]
fn the_validator_refuses_a_receive_descriptor_that_escapes_the_region() {
    let (driver, shadow, size) = two_regions();
    let desc = driver + DESCRIPTOR_TABLE_OFFSET_BYTES;
    let avail = driver + AVAILABLE_RING_OFFSET_BYTES;

    // A legitimate receive posting: one device-writable buffer, wholly in-region.
    write_desc(desc, 0, driver + 0x400, 1514, VIRTQ_DESC_F_WRITE, 0);
    w16(avail + 4, 0); // ring[0] = head 0
    w16(avail + 2, 1); // avail.idx = 1
    assert!(
        run(driver, size, shadow, 0, 1),
        "an in-region device-writable receive buffer was refused",
    );

    // The attack: the same device-writable buffer, now aimed at kernel memory, so the device
    // would DMA a received packet straight over the kernel image.
    write_desc(desc, 0, 0xffff_0000_4008_0000, 1514, VIRTQ_DESC_F_WRITE, 0);
    assert!(
        !run(driver, size, shadow, 0, 1),
        "a device-writable receive descriptor pointing at kernel memory was NOT refused: the \
         device could overwrite the kernel with a received packet",
    );

    free_regions(driver, shadow);
}

/// A second queue validates on its own ring block: a good chain on queue 1 lands in queue 1's
/// shadow block, a sentinel in queue 0's stays put, and an escape on queue 1 is refused.
#[test_case]
fn a_second_queue_validates_on_its_own_block() {
    let (driver, shadow, size) = two_regions();
    let q1 = queue_block(1);
    let desc1 = driver + q1 + DESCRIPTOR_TABLE_OFFSET_BYTES;
    let avail1 = driver + q1 + AVAILABLE_RING_OFFSET_BYTES;

    // A sentinel in queue 0's shadow descriptor slot. Frames from `alloc` are not zeroed, so we
    // plant a known value and assert queue-1 validation leaves it untouched.
    const SENTINEL: u64 = 0xC0FF_EE00_C0FF_EE00;
    w64(shadow + DESCRIPTOR_TABLE_OFFSET_BYTES, SENTINEL);

    // A good transmit chain on queue 1: header + data, wholly in-region, above every ring block.
    let data = MAXIMUM_QUEUES as u64 * RING_BLOCK_BYTES; // first byte past all queues' rings
    write_desc(desc1, 0, driver + data, 60, VIRTQ_DESC_F_NEXT, 1);
    write_desc(desc1, 1, driver + data + 64, 8, 0, 0);
    w16(avail1 + 4, 0); // ring[0] = head 0
    w16(avail1 + 2, 1); // avail.idx = 1
    assert!(
        run_q(driver, size, shadow, 1, 0, 1),
        "a valid chain on queue 1 was refused",
    );

    // It landed in queue 1's shadow block, and queue 0's shadow block is untouched.
    assert_eq!(
        r64(shadow + q1 + DESCRIPTOR_TABLE_OFFSET_BYTES),
        driver + data,
        "queue 1's validated descriptor did not reach queue 1's shadow block",
    );
    assert_eq!(
        r64(shadow + DESCRIPTOR_TABLE_OFFSET_BYTES),
        SENTINEL,
        "validating queue 1 disturbed queue 0's shadow block",
    );

    // An escape on queue 1 is refused, the same confinement as queue 0.
    write_desc(desc1, 0, 0xffff_0000_4008_0000, 60, VIRTQ_DESC_F_NEXT, 1);
    assert!(
        !run_q(driver, size, shadow, 1, 0, 1),
        "a queue-1 descriptor escaping the region was NOT refused",
    );

    free_regions(driver, shadow);
}

/// The IOMMU faults a DMA that escapes the domain, in hardware, even with the shadow ring
/// bypassed (see `provoke_iommu_escape`). With translation absent the read would land silently and
/// no fault appear, so this fails rather than passing. Skipped only with no PCIe disk; an absent
/// IOMMU beside a disk asserts.
///
/// The record below is AMD-Vi's, replayed on the `NIFE_IOMMU=amd` machine; the other three units
/// carry this claim without one.
/// Falsification: attested 2026-10-04. The defect was `AmdVi::device_table_entry` dropping `Mode`
/// = 4 while keeping `V`, `TV`, `IR` and `IW`, the entry AMD 48882 rev 2.62 Table 7 defines as
/// translation disabled. The device reached every address with read and write permission, the
/// escape read landed, and no fault was logged for it, so the test's
/// `fault.expect(...)` failed. The defect lives in the `page_tables` repository now, so no patch
/// here can replay it.
#[test_case]
fn the_iommu_faults_a_dma_that_escapes_the_domain() {
    let Some(d) = crate::pci::find_block_device() else {
        // No PCIe disk attached: nothing to confine, nothing to prove. (The test runners always
        // attach one, so this branch is for a bare boot, not the parity gate.)
        crate::testing::skip!("no PCIe disk on the bus, so there is nothing to confine");
    };

    // The IOMMU must be up. If it is not while a PCIe disk is present, every PCIe DMA is
    // bypassing translation: fail loudly, do not skip.
    assert!(
        crate::iommu::is_active(),
        "a PCIe disk is present but the IOMMU is not active: DMA is bypassing translation \
         (is iommu=smmuv3 / -device riscv-iommu-pci missing from the runner?)",
    );
    // Both runners place this disk at 00:10.0, requester id 128, past the first leaf of the
    // two-level device table (milestone 1066 (the IOMMU device tables on aarch64 and riscv64 grow
    // past 64 devices)), so the fault below is proved for an id the second level reaches. A disk
    // moved back below 64 would prove only what one frame held.
    #[cfg(not(target_arch = "x86_64"))]
    assert!(
        d.rid >= 64,
        "the PCIe disk is at requester id {:#x}, inside the first 64: this run no longer confines a \
         device past the device table's first leaf",
        d.rid,
    );

    // Quiesce every other block device. On VT-d a disk nothing registered faults default-deny
    // when `confine` invalidates, and refaults every retry; with one fault-recording register
    // (`CAP.NFR`) it can starve the fault this test provokes. A virtio reset stops its DMA. Bounded
    // at 8 so a discovery bug is a fast loop, not a hang.
    for n in 0..8 {
        let Some(mut other) = find_block_device_n(n) else {
            break;
        };
        if other.rid != Some(d.rid) {
            other.transport.write_reg(REG_STATUS, 0);
        }
    }

    // Register (and thereby confine) the device to its DMA region + shadow page.
    let dma = crate::memory::alloc_zeroed()
        .expect("no DMA frame")
        .physical_address()
        .get();
    let id = register(
        Transport::pci(&d),
        PhysicalMemoryAddress::new(dma),
        page_frames::FRAME_BYTES,
        Some(d.rid),
    )
    .expect("the IOMMU refused to attach the PCIe disk");

    // A frame the domain does not map: the device's escape target.
    let victim = crate::memory::alloc()
        .expect("no victim frame")
        .physical_address()
        .get();
    let victim_page = victim & !0xfff;

    // Drain any stale fault first, so what we observe is ours.
    while crate::iommu::take_fault().is_some() {}

    provoke_iommu_escape(id, PhysicalMemoryAddress::new(victim));

    // QEMU may serve the kick after `notify_queue(0)` returns, so the bounded spin polls the
    // IOMMU's fault queue and the loop bound turns "no fault ever" into a failure, not a hang.
    let mut fault = None;
    for _ in 0..2_000_000 {
        if let Some(f) = crate::iommu::take_fault() {
            fault = Some(f);
            break;
        }
        core::hint::spin_loop();
    }

    let f = fault.expect(
        "the device read an out-of-domain address and the IOMMU recorded no fault: it is not \
         confining the device in hardware",
    );
    match f.addr {
        Some(addr) => assert_eq!(
            addr & !0xfff,
            victim_page,
            "the IOMMU faulted, but on {addr:#x} (code {:#x}, rid {:#x}), not the escape \
             frame {victim_page:#x}",
            f.code,
            f.rid,
        ),
        // AMD-Vi under QEMU 11.1.1 reports no address (`arch/x86_64/iommu.rs`'s `Fault::addr`),
        // so only the requester id ties the fault to this device. The falsification record keeps
        // it falsifiable there.
        None => assert_eq!(
            f.rid, d.rid,
            "the IOMMU faulted (code {:#x}) for requester {:#x}, not this disk",
            f.code, f.rid,
        ),
    }
}

/// A device cannot write the shadow page it reads its rings from, on every IOMMU this tree drives.
/// The device's used ring is pointed into the shadow page and kicked, and the write must not land
/// (`provoke_write_to_shadow` says why the word is a canary and no fault record is asked for).
///
/// Falsification: replayable `kernel/falsifications/virtual_io.tests.a_device_write_to_the_read_only_shadow_is_refused.patch`
#[test_case]
fn a_device_write_to_the_read_only_shadow_is_refused() {
    let Some(d) = crate::pci::find_block_device() else {
        crate::testing::skip!("no PCIe disk on the bus, so there is nothing to confine");
    };
    assert!(
        crate::iommu::is_active(),
        "a PCIe disk is present but the IOMMU is not active: DMA is bypassing translation",
    );
    // Quiesce every other block device, for the reason the escape test above gives.
    for n in 0..8 {
        let Some(mut other) = find_block_device_n(n) else {
            break;
        };
        if other.rid != Some(d.rid) {
            other.transport.write_reg(REG_STATUS, 0);
        }
    }
    let dma = crate::memory::alloc_zeroed()
        .expect("no DMA frame")
        .physical_address()
        .get();
    let id = register(
        Transport::pci(&d),
        PhysicalMemoryAddress::new(dma),
        page_frames::FRAME_BYTES,
        Some(d.rid),
    )
    .expect("the IOMMU refused to attach the PCIe disk");
    let flags = provoke_write_to_shadow(id).expect(
        "the device did not serve the request within the bound: the test cannot tell whether its \
         write landed",
    );
    assert_eq!(
        flags, 0xffff,
        "the device rewrote its read-only shadow page (used.flags {flags:#06x}): the domain \
         maps the shadow writable",
    );
    while crate::iommu::take_fault().is_some() {}
}

/// A register read cannot leave the device's slot. The mmio arm reads `slot base + off` through
/// the direct map, so without the bound a `VirtualIo` capability would read any physical address.
#[test_case]
fn a_register_read_outside_the_slot_is_refused() {
    assert!(register_in_slot(0));
    assert!(register_in_slot(SLOT_STRIDE - 4));
    assert!(!register_in_slot(SLOT_STRIDE));
    assert!(!register_in_slot(2));
    assert!(!register_in_slot(u64::MAX - 3));
    assert_eq!(read_register(0, SLOT_STRIDE), None);
}

/// A transport on the first block device of whichever bus this machine has, registered with no
/// IOMMU confinement (`rid` is `None`): enough device for the table, the reset and the names. `None`
/// when the machine has no block device to borrow.
fn borrow_block_transport() -> Option<Transport> {
    find_block_device_n(0).map(|d| d.transport)
}

/// Register a transport with a fresh DMA frame, the way a starter does. The frame is the
/// starter's to free, not the table's, so a test that does not free it leaks it; the helper
/// [`release_borrowed`] does both.
fn register_borrowed() -> Option<(u64, u64)> {
    let transport = borrow_block_transport()?;
    let dma = crate::memory::alloc_zeroed()
        .expect("no DMA frame")
        .physical_address()
        .get();
    Some((
        register(
            transport,
            PhysicalMemoryAddress::new(dma),
            page_frames::FRAME_BYTES,
            None,
        )?,
        dma,
    ))
}

/// [`unregister`] a borrowed device and return its DMA frame.
fn release_borrowed(id: u64, dma: u64) -> bool {
    let released = unregister(id);
    let dma = PhysicalMemoryAddress::new(dma);
    crate::memory::free(page_frames::PageFrame::from_physical_address(dma));
    released
}

/// Milestone 647 (a virtio slot should come back when its driver dies), exit criterion, first half: one boot registers and releases more transports
/// than the table holds at once. Each round takes a slot and gives it back, so the count of live
/// devices never passes one while the count of registrations passes `MAXIMUM_DEVICES` twice.
#[test_case]
fn one_boot_registers_and_releases_more_transports_than_the_table_holds() {
    if borrow_block_transport().is_none() {
        return;
    }
    let live_before = live_count();
    for _ in 0..(2 * MAXIMUM_DEVICES + 1) {
        let (id, dma) = register_borrowed().expect("a block device vanished");
        assert_eq!(live_count(), live_before + 1);
        assert!(release_borrowed(id, dma), "a live device was not released");
    }
    assert_eq!(
        live_count(),
        live_before,
        "a released slot did not come back"
    );
}

/// Milestone 647's exit criterion, second half: a name to a released device is refused, and does
/// not resolve to the device that takes the slot next. The successor lands in the same slot (first
/// fit), so only the generation tells the two names apart.
#[test_case]
fn a_name_to_a_released_device_is_refused_and_never_names_its_successor() {
    if borrow_block_transport().is_none() {
        return;
    }
    let (first, first_dma) = register_borrowed().expect("a block device vanished");
    assert!(read_register(first, REG_STATUS).is_some());
    assert!(release_borrowed(first, first_dma));
    assert!(
        !unregister(first),
        "a second release found the device again"
    );

    let (second, second_dma) = register_borrowed().expect("a block device vanished");
    assert_eq!(
        first & 0xffff_ffff,
        second & 0xffff_ffff,
        "the successor should reuse the released slot, or this test proves nothing"
    );
    assert_ne!(
        first, second,
        "the successor carries the slot's next generation"
    );

    // Every method a capability can invoke refuses the stale name; the live one still answers.
    assert_eq!(read_register(first, REG_STATUS), None);
    assert_eq!(
        write_register(first, REG_STATUS, 0),
        Err(TransportError::NoDevice)
    );
    assert_eq!(setup_queue(first, 1, 0), Err(TransportError::NoDevice));
    assert_eq!(notify(first, 0), Err(TransportError::NoDevice));
    assert!(read_register(second, REG_STATUS).is_some());
    assert!(release_borrowed(second, second_dma));
}

/// Release resets the device: a status the departed driver left behind reads back as zero.
#[test_case]
fn releasing_a_device_resets_its_status_register() {
    let Some(transport) = borrow_block_transport() else {
        return;
    };
    let mut probe = transport; // the same device, reached without the table
    let (id, dma) = register_borrowed().expect("a block device vanished");
    probe.write_reg(REG_STATUS, 1); // ACKNOWLEDGE, as a driver that never finished would leave it
    assert_eq!(probe.read_reg(REG_STATUS), 1);
    assert!(release_borrowed(id, dma));
    assert_eq!(probe.read_reg(REG_STATUS), 0, "the device was not reset");
}

/// The hook that makes this "when a driver dies": a thread that binds a device owns it, and its
/// removal from the thread table releases the slot, with no call from the owner.
#[test_case]
fn a_dying_owner_releases_its_device() {
    if borrow_block_transport().is_none() {
        return;
    }
    let (id, dma) = register_borrowed().expect("a block device vanished");
    let tid = crate::sched::spawn(move || {
        assert!(bind_to_current_thread(id));
    })
    .expect("spawn failed");
    assert!(
        crate::user::wait_for(|| read_register(id, REG_STATUS).is_none()),
        "the owner died and its device stayed registered"
    );
    let _ = tid;
    let dma = PhysicalMemoryAddress::new(dma);
    crate::memory::free(page_frames::PageFrame::from_physical_address(dma));
}

/// **A direct grant takes the function from its mediated driver**: the mediated names, owned and
/// not, are refused from then on, and the owner's death leaves the device alone. The owner parks
/// until the new driver's status is written, so its death falls after the grant and a reset it made
/// would reach the new driver's device (nifeos/nife#4439).
///
/// Falsification: replayable `kernel/falsifications/virtual_io.tests.a_direct_grant_ends_the_mediated_grants_of_its_function.patch`
#[test_case]
fn a_direct_grant_ends_the_mediated_grants_of_its_function() {
    use core::sync::atomic::{AtomicBool, Ordering};
    static BOUND: AtomicBool = AtomicBool::new(false);
    static LEAVE: AtomicBool = AtomicBool::new(false);
    BOUND.store(false, Ordering::Relaxed);
    LEAVE.store(false, Ordering::Relaxed);

    let Some(d) = crate::pci::find_block_device() else {
        crate::testing::skip!("no virtio block device on the PCI bus");
    };
    // An earlier test may leave an entry on this function; the count below starts without it.
    take_for_direct_grant(&d);
    let live_before = live_count();
    let mut transport = Transport::pci(&d);
    let register_on_function = || {
        let dma = crate::memory::alloc_zeroed()
            .expect("no DMA frame")
            .physical_address()
            .get();
        let id = register(
            Transport::pci(&d),
            PhysicalMemoryAddress::new(dma),
            page_frames::FRAME_BYTES,
            None,
        )
        .expect("registered with no IOMMU attach");
        (id, dma)
    };
    let (owned, owned_dma) = register_on_function();
    let (unowned, unowned_dma) = register_on_function();
    let owner = crate::sched::spawn(move || {
        assert!(bind_to_current_thread(owned));
        BOUND.store(true, Ordering::Release);
        while !LEAVE.load(Ordering::Acquire) {
            crate::sched::yield_now();
        }
    })
    .expect("spawn failed");
    assert!(crate::user::wait_for(|| BOUND.load(Ordering::Acquire)));

    take_for_direct_grant(&d);
    assert_eq!(transport.read_reg(REG_STATUS), 0);
    assert_eq!(live_count(), live_before);
    for id in [owned, unowned] {
        assert_eq!(read_register(id, REG_STATUS), None);
        assert_eq!(
            write_register(id, REG_STATUS, 0),
            Err(TransportError::NoDevice)
        );
        assert!(!unregister(id));
    }

    transport.write_reg(REG_STATUS, 1); // ACKNOWLEDGE, the direct driver's first step
    LEAVE.store(true, Ordering::Release);
    assert!(crate::user::wait_for(|| !crate::sched::is_thread_present(
        owner
    )));
    assert_eq!(
        transport.read_reg(REG_STATUS),
        1,
        "the mediated driver's death reset the device under the direct driver"
    );
    transport.write_reg(REG_STATUS, 0);
    for dma in [owned_dma, unowned_dma] {
        let dma = PhysicalMemoryAddress::new(dma);
        crate::memory::free(page_frames::PageFrame::from_physical_address(dma));
    }
}

/// **A mediated release and a direct grant never reset one function at once**, on the GPU, the one
/// device whose reset under QEMU gives up its global lock part way: a second access to it then is
/// refused, and the kernel store that made it panics (nifeos/nife#4439). One thread registers and
/// releases the function while this one takes it for direct grants.
///
/// Falsification: replayable `kernel/falsifications/virtual_io.tests.a_mediated_release_never_overlaps_a_direct_grant.patch`
#[test_case]
fn a_mediated_release_never_overlaps_a_direct_grant() {
    use core::sync::atomic::{AtomicBool, Ordering};
    const ROUNDS: usize = 50;
    static DONE: AtomicBool = AtomicBool::new(false);
    DONE.store(false, Ordering::Relaxed);

    let Some(d) = crate::pci::find_gpu_device() else {
        crate::testing::skip!("no virtio-gpu-pci function on the bus (NIFE_GPU not set?)");
    };
    // An earlier test may leave an entry on this function; the count below starts without it.
    take_for_direct_grant(&d);
    let live_before = live_count();
    let dma = crate::memory::alloc_zeroed()
        .expect("no DMA frame")
        .physical_address()
        .get();
    let releaser = crate::sched::spawn(move || {
        while !DONE.load(Ordering::Acquire) {
            let id = register(
                Transport::pci(&d),
                PhysicalMemoryAddress::new(dma),
                page_frames::FRAME_BYTES,
                None,
            )
            .expect("registered with no IOMMU attach");
            unregister(id);
            crate::sched::yield_now();
        }
    })
    .expect("spawn failed");
    for _ in 0..ROUNDS {
        take_for_direct_grant(&d);
        high_feature_word(&d);
        crate::sched::yield_now();
    }
    DONE.store(true, Ordering::Release);
    assert!(crate::user::wait_for(|| !crate::sched::is_thread_present(
        releaser
    )));
    assert_eq!(live_count(), live_before);
    let dma = PhysicalMemoryAddress::new(dma);
    crate::memory::free(page_frames::PageFrame::from_physical_address(dma));
}

/// An unowned device survives any thread's death: only a bound owner releases.
#[test_case]
fn a_device_nobody_bound_outlives_other_threads() {
    if borrow_block_transport().is_none() {
        return;
    }
    let (id, dma) = register_borrowed().expect("a block device vanished");
    let tid = crate::sched::spawn(|| {}).expect("spawn failed");
    assert!(crate::user::wait_for(|| !crate::sched::is_thread_present(
        tid
    )));
    assert!(read_register(id, REG_STATUS).is_some());
    assert!(release_borrowed(id, dma));
}

/// A slot whose `Version` is not 2 is refused whatever the device type, so a legacy or undefined
/// layout never reaches the kernel's modern queue setup or a driver written for it.
///
/// Falsification: replayable `kernel/falsifications/virtual_io.tests.a_slot_whose_version_is_not_2_is_refused.patch`
#[test_case]
fn a_slot_whose_version_is_not_2_is_refused() {
    for version in [0, 1, 3, u32::MAX] {
        assert_eq!(
            classify(MAGIC, version, DEVICE_ID_BLOCK),
            SlotIdentity::Refused {
                version,
                device_id: DEVICE_ID_BLOCK
            }
        );
    }
    assert_eq!(
        classify(MAGIC, 2, DEVICE_ID_BLOCK),
        SlotIdentity::Device(DEVICE_ID_BLOCK)
    );
}

/// Slots that are not devices stay quiet whatever their version.
#[test_case]
fn a_slot_without_magic_or_device_is_not_reported_as_refused() {
    assert_eq!(classify(0, 1, DEVICE_ID_NET), SlotIdentity::NotVirtualIo);
    assert_eq!(classify(MAGIC, 1, 0), SlotIdentity::Empty);
    assert_eq!(classify(MAGIC, 2, 0), SlotIdentity::Empty);
}

/// The PCI transport answers the configuration generation from the device's common configuration,
/// not a constant, so a driver's bracketed capacity read sees a resize on that bus too.
///
/// A real frame stands in for the common configuration block, so the test needs no PCI function:
/// it writes a generation byte where the device keeps it and reads it back in the mmio vocabulary.
///
/// Falsification: replayable `kernel/falsifications/virtual_io.tests.the_pci_transport_answers_the_device_configuration_generation.patch`
#[test_case]
fn the_pci_transport_answers_the_device_configuration_generation() {
    let common = crate::memory::alloc()
        .expect("no frame")
        .physical_address()
        .get();
    let t = Transport::Pci {
        common,
        notify_base: 0,
        notify_mult: 0,
        device_type: DEVICE_ID_BLOCK,
        notify_addr: [0; MAXIMUM_QUEUES],
        isr: 0,
        msix_vector: crate::pci::VIRTUAL_IO_MSIX_NO_VECTOR,
        device_config: None,
    };
    for generation in [0x5a_u8, 0xff, 0x01] {
        // SAFETY: `common` is a frame this test allocated, reached through the direct map, and
        // `PCI_CONFIGURATION_GENERATION` lies inside it.
        unsafe {
            core::ptr::write_volatile(
                mmu::phys_to_virt(PhysicalMemoryAddress::new(
                    common + PCI_CONFIGURATION_GENERATION,
                ))
                .get() as *mut u8,
                generation,
            );
        }
        assert_eq!(
            t.read_reg(REG_CONFIGURATION_GENERATION),
            u32::from(generation),
            "the PCI transport did not answer the device's configuration generation, so a \
             bracketed configuration read on that bus checks nothing",
        );
    }
    let common = PhysicalMemoryAddress::new(common);
    crate::memory::free(page_frames::PageFrame::from_physical_address(common));
}

/// The PCI arm answers a word anywhere inside the device-specific region, as the mmio arm does at
/// the same offsets, so a block driver reads `blk_size` (offset 20) on either bus; a word past the
/// region's end answers 0, as an mmio hole would.
#[test_case]
fn the_pci_transport_answers_the_device_configuration_region_to_its_end() {
    let config = crate::memory::alloc()
        .expect("no frame")
        .physical_address()
        .get();
    let t = Transport::Pci {
        common: 0,
        notify_base: 0,
        notify_mult: 0,
        device_type: DEVICE_ID_BLOCK,
        notify_addr: [0; MAXIMUM_QUEUES],
        isr: 0,
        msix_vector: crate::pci::VIRTUAL_IO_MSIX_NO_VECTOR,
        device_config: Some((config, 24)),
    };
    for (offset, word) in [(0_u64, 0x1111_u32), (4, 0x2222), (20, 4096), (24, 0x3333)] {
        // SAFETY: `config` is a frame this test allocated, reached through the direct map, and
        // every offset written lies inside it.
        unsafe {
            core::ptr::write_volatile(
                mmu::phys_to_virt(PhysicalMemoryAddress::new(config + offset)).get() as *mut u32,
                word,
            );
        }
    }
    assert_eq!(t.read_reg(REG_DEVICE_CONFIG), 0x1111);
    assert_eq!(t.read_reg(REG_DEVICE_CONFIG + 4), 0x2222);
    assert_eq!(
        t.read_reg(REG_DEVICE_CONFIG + 20),
        4096,
        "the PCI transport did not answer blk_size, so a block server on that bus cannot say its \
         device's logical block size",
    );
    assert_eq!(
        t.read_reg(REG_DEVICE_CONFIG + 24),
        0,
        "a word past the region answered"
    );
    let config = PhysicalMemoryAddress::new(config);
    crate::memory::free(page_frames::PageFrame::from_physical_address(config));
}

/// The kernel's mmio register offsets, device IDs and virtio-pci common-configuration offsets are the
/// ones the virtio 1.2 specification gives. The host test in `components` checks the drivers'
/// copies against the same tables (`components/src/virtual_io_specification.rs`); these constants are
/// private to the kernel, so the check runs here.
///
/// Sources: mmio registers, section 4.2.2 Table 4.1; device IDs, section 5 Table 5.1; the common
/// configuration, section 4.1.4.3; the mmio queue setup order, section 4.2.3.2.
#[test_case]
fn the_register_map_is_the_one_in_the_virtual_io_specification() {
    // Section 4.2.2, Table 4.1.
    assert_eq!(REG_MAGIC, 0x000);
    assert_eq!(REG_VERSION, 0x004);
    assert_eq!(REG_DEVICE_ID, 0x008);
    assert_eq!(REG_MAGIC_RO, 0x000);
    assert_eq!(REG_VERSION_RO, 0x004);
    assert_eq!(REG_DEVICE_ID_RO, 0x008);
    assert_eq!(REG_DEVICE_FEATURES, 0x010);
    assert_eq!(REG_DEVICE_FEATURES_SEL, 0x014);
    assert_eq!(REG_DRIVER_FEATURES, 0x020);
    assert_eq!(REG_DRIVER_FEATURES_SEL, 0x024);
    assert_eq!(REG_QUEUE_SEL, 0x030);
    assert_eq!(REG_QUEUE_NUM_MAX, 0x034);
    assert_eq!(REG_QUEUE_NUM, 0x038);
    assert_eq!(REG_QUEUE_READY, 0x044);
    assert_eq!(REG_QUEUE_NOTIFY, 0x050);
    assert_eq!(REG_INTERRUPT_STATUS, 0x060);
    assert_eq!(REG_INTERRUPT_ACK, 0x064);
    assert_eq!(REG_STATUS, 0x070);
    assert_eq!(REG_QUEUE_DESC_LOW, 0x080);
    assert_eq!(REG_QUEUE_DESC_HIGH, 0x084);
    assert_eq!(REG_QUEUE_DRIVER_LOW, 0x090);
    assert_eq!(REG_QUEUE_DRIVER_HIGH, 0x094);
    assert_eq!(REG_QUEUE_DEVICE_LOW, 0x0a0);
    assert_eq!(REG_QUEUE_DEVICE_HIGH, 0x0a4);
    assert_eq!(REG_CONFIGURATION_GENERATION, 0x0fc);
    assert_eq!(REG_DEVICE_CONFIG, 0x100);
    // Section 5, Table 5.1.
    assert_eq!(DEVICE_ID_NET, 1);
    assert_eq!(DEVICE_ID_BLOCK, 2);
    assert_eq!(DEVICE_ID_ENTROPY, 4);
    // Section 4.1.4.3, each field at the offset the structure gives it.
    assert_eq!(PCI_DEVICE_FEATURE_SEL, 0x00);
    assert_eq!(PCI_DEVICE_FEATURE, 0x04);
    assert_eq!(PCI_DRIVER_FEATURE_SEL, 0x08);
    assert_eq!(PCI_DRIVER_FEATURE, 0x0c);
    assert_eq!(PCI_DEVICE_STATUS, 0x14);
    assert_eq!(PCI_CONFIGURATION_GENERATION, 0x15);
    assert_eq!(PCI_QUEUE_SEL, 0x16);
    assert_eq!(PCI_QUEUE_SIZE, 0x18);
    assert_eq!(PCI_QUEUE_MSIX_VECTOR, 0x1a);
    assert_eq!(PCI_QUEUE_ENABLE, 0x1c);
    assert_eq!(PCI_QUEUE_NOTIFY_OFF, 0x1e);
    assert_eq!(PCI_QUEUE_DESC, 0x20);
    assert_eq!(PCI_QUEUE_DRIVER, 0x28);
    assert_eq!(PCI_QUEUE_DEVICE, 0x30);
}

/// **A virtio-mmio device is not registered without the owner's word** (§23 (multi-queue DMA
/// confinement)): `register` returns `None` before it touches the device or allocates its shadow
/// ring, and the gate records the refusal. The address is never read, so any value serves.
#[test_case]
fn a_virtual_io_mmio_device_is_refused_without_the_owners_word() {
    use machine_discovery::unconfined_direct_memory_access::{Driver, Refusal, Verdict};
    let driver = Driver::VirtualIoMmio;
    let [(no_word, want), ..] = crate::unconfined_device::three_cases(driver);
    assert_eq!(want, Verdict::Refused(Refusal::NoOwnerOptIn));
    let _held = crate::unconfined_device::ForcedFacts::hold(no_word);
    let before = live_count();
    let got = register(
        Transport::Mmio {
            mmio_phys: 0xdead_0000,
        },
        PhysicalMemoryAddress::new(0),
        0,
        None,
    );
    assert_eq!(got, None);
    assert_eq!(live_count(), before);
    assert_eq!(
        crate::unconfined_device::last_decision(),
        Some((driver, want))
    );
}
