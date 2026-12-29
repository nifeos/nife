//! **Which grant a starter gives a virtio driver, and the direct grant's carve-out.** Mediated: a
//! `VirtualIo` capability, and the kernel validates every descriptor on `NOTIFY`. Direct: the
//! function's structure pages, a DMA region the IOMMU confines, and a read-only device handoff
//! record (`driver_process_contract::device_hand_off`, milestone 1202 (direct transports for the
//! other four virtio drivers)) that names the device type and the role, with its block. See
//! nifeos/record:design/roadmap/1062-the-device-control-planes-leave-the-kernel.md, "Step 7".
//!
//! The default, ruled 2026-11-11 (UTC), lives here: [`choose`] grants direct only when the active
//! IOMMU owns the function's requester id, the function offers `VIRTIO_F_ACCESS_PLATFORM`, no
//! structure page shares a page with its MSI-X table or pending-bit array, and [`CARVED`] can
//! remember its region. Every other function, and every virtio-mmio device, gets the mediated
//! grant.
//!
//! # BUGS
//!
//! - A function granted direct again while its first driver runs shares its region with that
//!   driver and is reset under it; the starters wait for its report. QEMU refuses one of two
//!   overlapping accesses, and the kernel has no recovery if it is its own (nifeos/nife#4439).
//!
//! Name: provisional, minted 2026-11-11 (UTC) by lane/1062-virtio-direct-starter.

use driver_process_contract::device_hand_off::{self, DirectRole};
use driver_process_contract::virtual_io::{
    self as contract, HandOff, RegisterWindow, WindowRefusal,
};
use memory_address_kinds::PhysicalMemoryAddress;

use super::*;
use crate::pci::PciVirtualIoDevice;
use crate::sync::{InterruptSafeMutualExclusionLock, rank};

/// Where a direct driver's register window starts. The driver reads it from the startup page.
const REGISTERS_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0100_0000,
    ))
    .start()
    .get();

/// Where a direct driver's DMA region starts. The driver reads it from the startup page.
const DMA_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0200_0000,
    ))
    .start()
    .get();

/// Where a direct driver's device handoff record sits, one read-only page past the largest DMA
/// region a starter grants (the GPU's). The driver reads it from the startup page.
const HAND_OFF_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0300_0000,
    ))
    .start()
    .get();

/// The most DMA pages a direct grant carries, so the mappings fit a fixed array: the block server's
/// rings page and its transfer pages.
///
/// Name: provisional, minted 2026-11-11 (UTC) by lane/1062-virtio-direct-starter.
pub(crate) const MAXIMUM_DATA_PLANE_PAGES: usize = 1 + moho_abi::block::TRANSFER_BLOCKS;

/// `VIRTIO_F_ACCESS_PLATFORM`, feature bit 33: bit 1 of the device's second feature word.
const ACCESS_PLATFORM_HIGH: u32 = 1 << 1;
/// How many functions [`carve`] remembers a region for: more than any runner attaches. [`choose`]
/// grants the function past it mediated.
const MAXIMUM_CARVED_FUNCTIONS: usize = 16;

/// **One function's carve-out**, kept for the boot: its requester id, its DMA region and the
/// region's page count, the frame that holds its device handoff record, and whether the function's
/// IOMMU domain still maps the region.
#[derive(Clone, Copy)]
struct Carved {
    rid: u32,
    dma: PhysicalMemoryAddress,
    pages: usize,
    record: PhysicalMemoryAddress,
    confined: bool,
}

/// **Each function's DMA region and record frame**, by requester id. A function granted direct
/// again gets its first region back, reset and zeroed, and its record frame rewritten. It is
/// confined to the region again only when a mediated grant replaced the domain in between
/// ([`domain_replaced`]): each attach leaks the tables of the one before.
static CARVED: InterruptSafeMutualExclusionLock<[Option<Carved>; MAXIMUM_CARVED_FUNCTIONS]> =
    InterruptSafeMutualExclusionLock::new(rank::VIRTUAL_IO, [None; MAXIMUM_CARVED_FUNCTIONS]);

/// **Why a function gets the mediated grant.**
///
/// Name: provisional, minted 2026-11-11 (UTC) by lane/1062-virtio-direct-starter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mediated {
    /// No IOMMU this kernel brought up owns the function's requester id, so nothing would confine
    /// a driver that held its registers.
    Unconfined,
    /// The function does not offer `VIRTIO_F_ACCESS_PLATFORM`, so it may treat a driver's
    /// addresses as untranslated (virtio 1.2 section 6).
    NoAccessPlatform,
    /// No register window could be drawn, most often because a structure shares a page with the
    /// MSI-X table.
    Window(WindowRefusal),
    /// [`CARVED`] remembers as many functions as it can, and not this one, so a second direct
    /// grant of it could not find the region the first one confined it to.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1202-block-server-direct.
    NoRecordSlot,
    /// The register window's pages are not one contiguous physical run, so one `DeviceFrame` run
    /// cannot name them, and only such a run is handed to a process that builds the driver. A
    /// driver the kernel maps itself does not need this.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
    ScatteredWindow,
}

/// **The default, as a function of its four conditions.** Direct only when all four hold; the
/// first that fails names the reason. Kept apart from [`choose`] so its tests need no machine.
fn decide(
    confining: bool,
    offers_access_platform: bool,
    window: Result<RegisterWindow, WindowRefusal>,
    record_slot: bool,
) -> Result<RegisterWindow, Mediated> {
    if !confining {
        return Err(Mediated::Unconfined);
    }
    if !offers_access_platform {
        return Err(Mediated::NoAccessPlatform);
    }
    let window = window.map_err(Mediated::Window)?;
    if !record_slot {
        return Err(Mediated::NoRecordSlot);
    }
    Ok(window)
}

/// **Which grant `d` gets**: `Ok` with the register window for a direct grant, `Err` with the
/// reason for a mediated one. Reads the function's second feature word, which selects nothing the
/// device acts on.
///
/// Name: provisional, minted 2026-11-11 (UTC) by lane/1062-virtio-direct-starter.
pub(crate) fn choose(d: &PciVirtualIoDevice) -> Result<RegisterWindow, Mediated> {
    let confining = crate::iommu::is_active() && crate::iommu::scope_of(d.rid).is_confining();
    let high = crate::virtual_io::high_feature_word(d);
    let record_slot = has_record_slot(&*CARVED.lock(), d.rid);
    decide(
        confining,
        high & ACCESS_PLATFORM_HIGH != 0,
        contract::register_window(
            &d.direct.structures,
            &d.direct.bar_size_bytes,
            &d.direct.withheld,
        ),
        record_slot,
    )
}

/// **[`choose`], for a grant handed to a process that builds the driver itself**: direct only when
/// the window is also one physical run. Returns the window and the run's physical base.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
pub(crate) fn choose_for_hand_over(
    d: &PciVirtualIoDevice,
) -> Result<(RegisterWindow, u64), Mediated> {
    let window = choose(d)?;
    let pages = window
        .pages()
        .iter()
        .map(|page| d.direct.bar_bases[usize::from(page.bar)] + page.offset);
    let base = one_run(pages).ok_or(Mediated::ScatteredWindow)?;
    Ok((window, base))
}

/// The base of `pages` when each one follows the one before it, and `None` for none at all.
fn one_run(mut pages: impl Iterator<Item = u64>) -> Option<u64> {
    let base = pages.next()?;
    let mut next = base + FRAME_BYTES;
    for page in pages {
        if page != next {
            return None;
        }
        next += FRAME_BYTES;
    }
    Some(base)
}

/// **A direct grant, carved out for a process that builds the driver**: what its capabilities
/// name. The device handoff record is on its page already.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
#[derive(Clone, Copy)]
pub(crate) struct HandOver {
    /// The register run's physical base.
    pub registers: u64,
    /// How many pages the register run spans.
    pub register_pages: u64,
    /// The DMA region's physical base.
    pub region: PhysicalMemoryAddress,
    /// The device handoff record's frame.
    pub record: PhysicalMemoryAddress,
}

/// **[`carve`], for a process that builds the driver and rebuilds it**: `registers` is the run
/// [`choose_for_hand_over`] answered. The kernel never learns when that process lets go, so a
/// function is handed over once a boot and never after a direct grant of another kind: a second
/// carve would reset it under its driver.
///
/// # Panics
///
/// When this boot already granted the function direct.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
pub(crate) fn carve_for_hand_over(
    d: &PciVirtualIoDevice,
    (window, registers): (&RegisterWindow, u64),
    role: impl DirectRole,
    pages: usize,
) -> Option<HandOver> {
    assert!(
        !CARVED.lock().iter().flatten().any(|c| c.rid == d.rid),
        "requester {:#x} was granted direct before it was handed over",
        d.rid
    );
    let Carved { dma, record, .. } = carve_recorded(d, window, role, pages)?;
    Some(HandOver {
        registers,
        register_pages: window.pages().len() as u64,
        region: dma,
        record,
    })
}

/// **A direct grant, carved out**: the mappings, and the startup page windows, for a spawn closure
/// to hand to `run`. The device handoff record is on its page already.
///
/// Name: provisional, minted 2026-11-11 (UTC) by lane/1062-virtio-direct-starter.
#[derive(Clone, Copy)]
pub(crate) struct Direct {
    maps: [Mapping; contract::MAXIMUM_REGISTER_PAGES + MAXIMUM_DATA_PLANE_PAGES + 1],
    count: usize,
    /// The register window, the DMA region, then the device handoff record.
    pub windows: [startup_page_contract::Window; 3],
    /// The DMA region's physical base, for a starter that shares part of the region or maps it
    /// itself.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1202-block-server-direct.
    pub region: PhysicalMemoryAddress,
}

impl Direct {
    /// Every page the driver is mapped beyond its image: the register pages, device memory, then
    /// the DMA region, normal memory, then the device handoff record, read-only.
    ///
    /// Name: provisional, minted 2026-11-11 (UTC) by lane/1062-virtio-direct-starter.
    pub(crate) fn maps(&self) -> &[Mapping] {
        &self.maps[..self.count]
    }
}

/// **Carve out a direct grant of `d`** for a driver that runs `role`, with `pages` pages of DMA,
/// in the step 7 order: confine the function to a zeroed region before any queue exists, map the
/// window's pages and nothing else of its BARs, and write the device handoff record (`role`, with
/// its arguments, and the function's handoff) on a page the driver maps read-only. `None`
/// when no contiguous run of `pages` or no record frame is free, or when the IOMMU refuses to
/// attach the function. The region is never returned to the allocator, because the domain maps it
/// for as long as the function lives; a function granted again gets the same region, zeroed again
/// after the reset. Either way [`crate::virtual_io::take_for_direct_grant`] resets the function
/// first and ends every mediated grant of it.
///
/// Name: provisional, minted 2026-11-11 (UTC) by lane/1062-virtio-direct-starter.
pub(crate) fn carve(
    d: &PciVirtualIoDevice,
    window: &RegisterWindow,
    role: impl DirectRole,
    pages: usize,
) -> Option<Direct> {
    assert!(
        (1..=MAXIMUM_DATA_PLANE_PAGES).contains(&pages),
        "a direct grant of {pages} DMA pages"
    );
    carve_region(d, window, role, pages, true).map(|(direct, _)| direct)
}

/// **[`carve`] for a region too long for [`Mapping`]s**: a direct grant whose `pages` DMA pages
/// are confined and listed in the startup page but left out of [`Direct::maps`], for the spawner
/// to map as one spawn-time run at the listed address, as the GPU's does (its region holds the
/// scanout surface, far past [`MAXIMUM_DATA_PLANE_PAGES`]). Returns the grant and the region's
/// physical base.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
pub(crate) fn carve_unmapped(
    d: &PciVirtualIoDevice,
    window: &RegisterWindow,
    role: impl DirectRole,
    pages: usize,
) -> Option<(Direct, PhysicalMemoryAddress)> {
    assert!(pages >= 1, "a direct grant of no DMA pages");
    carve_region(d, window, role, pages, false)
}

/// The body of [`carve`] and [`carve_unmapped`]: `mapped` says whether the region's pages go in
/// the mappings.
fn carve_region(
    d: &PciVirtualIoDevice,
    window: &RegisterWindow,
    role: impl DirectRole,
    pages: usize,
    mapped: bool,
) -> Option<(Direct, PhysicalMemoryAddress)> {
    let Carved { dma, record, .. } = carve_recorded(d, window, role, pages)?;
    let mut maps = [Mapping {
        va: 0,
        phys: PhysicalMemoryAddress::new(0),
        flags: Flags::user_data(),
    }; contract::MAXIMUM_REGISTER_PAGES + MAXIMUM_DATA_PLANE_PAGES + 1];
    let registers = window.pages();
    for (n, page) in registers.iter().enumerate() {
        maps[n] = Mapping {
            va: REGISTERS_VA + n as u64 * FRAME_BYTES,
            phys: PhysicalMemoryAddress::new(
                d.direct.bar_bases[usize::from(page.bar)] + page.offset,
            ),
            flags: Flags::user_device(),
        };
    }
    let mapped_pages = if mapped { pages } else { 0 };
    for k in 0..mapped_pages {
        maps[registers.len() + k] = Mapping {
            va: DMA_VA + k as u64 * FRAME_BYTES,
            phys: PhysicalMemoryAddress::new(dma.get() + k as u64 * FRAME_BYTES),
            flags: Flags::user_data(),
        };
    }
    maps[registers.len() + mapped_pages] = Mapping {
        va: HAND_OFF_VIRTUAL_ADDRESS,
        phys: record,
        flags: Flags::user_read_only_data(),
    };
    let direct = Direct {
        maps,
        count: registers.len() + mapped_pages + 1,
        windows: [
            startup_page_contract::Window {
                kind: contract::REGISTER_KIND,
                virtual_address: REGISTERS_VA,
                pages: registers.len() as u32,
            },
            startup_page_contract::Window {
                kind: contract::DATA_PLANE_KIND,
                virtual_address: DMA_VA,
                pages: pages as u32,
            },
            startup_page_contract::Window {
                kind: contract::DEVICE_HAND_OFF_KIND,
                virtual_address: HAND_OFF_VIRTUAL_ADDRESS,
                pages: 1,
            },
        ],
        region: dma,
    };
    Some((direct, dma))
}

/// [`region`], with the device handoff record written: `role`, its arguments and the function's
/// handoff.
fn carve_recorded(
    d: &PciVirtualIoDevice,
    window: &RegisterWindow,
    role: impl DirectRole,
    pages: usize,
) -> Option<Carved> {
    assert_eq!(
        d.device_type,
        role.device_type(),
        "a starter grants a role the device type it drives"
    );
    let carved = region(d, pages)?;
    let Carved { dma, record, .. } = carved;
    // SAFETY: `record` is this function's record frame, which only this module writes and the
    // driver maps read-only.
    let page = unsafe {
        core::slice::from_raw_parts_mut(
            mmu::phys_to_virt(record).get() as *mut u8,
            FRAME_BYTES as usize,
        )
    };
    let hand_off = HandOff {
        common: window.common,
        notify: window.notify,
        interrupt_status: window.interrupt_status,
        device: window.device,
        notify_off_multiplier: d.notify_mult,
        interrupt_vector: (d.msix_vector != crate::pci::VIRTUAL_IO_MSIX_NO_VECTOR)
            .then_some(d.msix_vector),
        data_plane_physical_address: dma.get(),
    };
    device_hand_off::write(role, &hand_off, page);
    Some(carved)
}

/// **`d`'s DMA region of at least `pages` pages and its record frame**: the ones carved for it
/// earlier this boot, with the region zeroed, or a new zeroed region the IOMMU confines `d` to and a
/// new record frame. Either way [`crate::virtual_io::take_for_direct_grant`] resets the function
/// first. `None` when no contiguous run of `pages` or no frame is free, or when the IOMMU refuses to
/// attach the function.
fn region(d: &PciVirtualIoDevice, pages: usize) -> Option<Carved> {
    let carved = CARVED
        .lock()
        .iter()
        .flatten()
        .find(|c| c.rid == d.rid)
        .copied();
    if let Some(c) = carved.filter(|c| pages <= c.pages) {
        crate::virtual_io::take_for_direct_grant(d);
        if !c.confined {
            confine_to(d.rid, c.dma, c.pages).ok()?;
            remember(Carved {
                confined: true,
                ..c
            });
        }
        // SAFETY: `c.dma` is this function's region of `c.pages` frames, which no other owner
        // holds, and the reset has stopped the device writing it.
        unsafe {
            core::ptr::write_bytes(
                mmu::phys_to_virt(c.dma).get() as *mut u8,
                0,
                c.pages * FRAME_BYTES as usize,
            );
        }
        return Some(c);
    }
    let record = crate::memory::alloc_zeroed()?.physical_address();
    let free = |base: PhysicalMemoryAddress, n: usize| {
        for k in 0..n as u64 {
            let page = PhysicalMemoryAddress::new(base.get() + k * FRAME_BYTES);
            crate::memory::free(page_frames::PageFrame::from_physical_address(page));
        }
    };
    let Some(dma) = crate::memory::alloc_contiguous_zeroed(pages).map(|f| f.physical_address())
    else {
        free(record, 1);
        return None;
    };
    crate::virtual_io::take_for_direct_grant(d);
    if confine_to(d.rid, dma, pages).is_err() {
        // The device stays blocked, and the frames go back: no domain maps them.
        free(dma, pages);
        free(record, 1);
        return None;
    }
    let c = Carved {
        rid: d.rid,
        dma,
        pages,
        record,
        confined: true,
    };
    remember(c);
    Some(c)
}

/// Confine `rid` to the `pages` frames at `dma`, writable.
fn confine_to(
    rid: u32,
    dma: PhysicalMemoryAddress,
    pages: usize,
) -> Result<(), crate::iommu::AttachError> {
    crate::iommu::confine(
        rid,
        &[page_tables::domain::DirectMemoryAccessRegion {
            base: dma,
            size: pages as u64 * FRAME_BYTES,
            writable: true,
        }],
    )
}

/// Whether `table` already remembers `rid` or has room to.
fn has_record_slot(table: &[Option<Carved>], rid: u32) -> bool {
    table.iter().any(|e| e.is_none_or(|e| e.rid == rid))
}

/// Enter `c` in [`CARVED`], in place of its function's last entry.
fn remember(c: Carved) {
    let mut table = CARVED.lock();
    let slot = table
        .iter()
        .position(|e| e.is_some_and(|e| e.rid == c.rid))
        .or_else(|| table.iter().position(Option::is_none));
    if let Some(slot) = slot {
        table[slot] = Some(c);
    }
}

/// **A mediated grant confined `rid` to its own region**, so the next direct grant of the function
/// must confine it to its carved region again. `virtual_io::register` calls this.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
pub(crate) fn domain_replaced(rid: u32) {
    for c in CARVED.lock().iter_mut().flatten() {
        if c.rid == rid {
            c.confined = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use driver_process_contract::device_hand_off::BlockDriverRole;

    use super::*;

    fn some_window() -> Result<RegisterWindow, WindowRefusal> {
        let s = |offset| contract::Structure {
            bar: 4,
            offset,
            length: 0x1000,
        };
        contract::register_window(
            &contract::Structures {
                common: s(0),
                notify: s(0x3000),
                interrupt_status: s(0x1000),
                device: None,
            },
            &[0, 0, 0, 0, 0x4000, 0],
            &[],
        )
    }

    /// **The default's four conditions**: direct only when all four hold, and each one alone
    /// sends the function to the mediated grant.
    #[test_case]
    fn the_default_grants_direct_only_when_all_four_conditions_hold() {
        assert!(decide(true, true, some_window(), true).is_ok());
        assert_eq!(
            decide(false, true, some_window(), true).err(),
            Some(Mediated::Unconfined)
        );
        assert_eq!(
            decide(true, false, some_window(), true).err(),
            Some(Mediated::NoAccessPlatform)
        );
        let refusal = WindowRefusal::SharesTheInterruptPage {
            bar: 4,
            offset: 0x1000,
        };
        assert_eq!(
            decide(true, true, Err(refusal), true).err(),
            Some(Mediated::Window(refusal))
        );
        assert_eq!(
            decide(true, true, some_window(), false).err(),
            Some(Mediated::NoRecordSlot)
        );
    }

    /// **A full table keeps the functions it remembers and refuses any other**, which the starter
    /// then grants mediated.
    #[test_case]
    fn a_full_table_has_a_slot_only_for_a_function_it_remembers() {
        let carved = |rid| {
            Some(Carved {
                rid,
                dma: PhysicalMemoryAddress::new(0),
                pages: 1,
                record: PhysicalMemoryAddress::new(0),
                confined: true,
            })
        };
        assert!(has_record_slot(&[carved(1), None], 2));
        assert!(has_record_slot(&[carved(1), carved(2)], 2));
        assert!(!has_record_slot(&[carved(1), carved(2)], 3));
    }

    /// **One register run is every page following the last**: a gap, a repeat or an order reversed
    /// sends the function to the mediated grant.
    #[test_case]
    fn only_consecutive_pages_are_one_run() {
        let run = |pages: &[u64]| one_run(pages.iter().copied());
        assert_eq!(run(&[0x4000, 0x5000, 0x6000]), Some(0x4000));
        assert_eq!(run(&[0x4000]), Some(0x4000));
        assert_eq!(run(&[]), None);
        assert_eq!(run(&[0x4000, 0x6000]), None);
        assert_eq!(run(&[0x4000, 0x4000]), None);
        assert_eq!(run(&[0x5000, 0x4000]), None);
        assert_eq!(run(&[0x4000, 0x5000, 0x7000]), None);
    }

    /// **The carve-out maps the window and the region and nothing else**, on the machine's PCI
    /// disk: every register mapping is a page of a structure the capability list names, the DMA
    /// mappings are the region, the record is one read-only page that reads back as the disk's,
    /// the windows list exactly them, and the record's handoff names the window's offsets and
    /// the region's base.
    #[test_case]
    fn a_direct_grant_maps_the_structure_pages_and_its_region_only() {
        let Some(d) = crate::pci::find_block_device() else {
            crate::testing::skip!("no PCIe disk on the bus, so there is nothing to grant");
        };
        let window = match choose(&d) {
            Ok(w) => w,
            Err(Mediated::Unconfined) if !crate::iommu::is_active() => {
                crate::testing::skip!("no IOMMU on this machine, so every grant is mediated");
            }
            Err(why) => {
                panic!("the runners' PCI disk is confined, yet the starter chose mediated: {why:?}")
            }
        };
        let direct =
            carve(&d, &window, BlockDriverRole::Read, 2).expect("two pages for the DMA region");
        // A mediated grant in between replaces the domain, and the next direct one takes it back
        // on the same region.
        let domain_maps_region = || {
            CARVED
                .lock()
                .iter()
                .flatten()
                .any(|c| c.rid == d.rid && c.confined)
        };
        assert!(domain_maps_region());
        domain_replaced(d.rid);
        assert!(!domain_maps_region());
        let again =
            carve(&d, &window, BlockDriverRole::Read, 2).expect("the region is kept for the boot");
        assert!(domain_maps_region());
        assert_eq!(again.region, direct.region);
        let maps = direct.maps();
        let registers = window.pages().len();
        assert_eq!(maps.len(), registers + 3);
        for (n, page) in window.pages().iter().enumerate() {
            assert_eq!(maps[n].va, REGISTERS_VA + n as u64 * FRAME_BYTES);
            assert_eq!(
                maps[n].phys,
                PhysicalMemoryAddress::new(d.direct.bar_bases[usize::from(page.bar)] + page.offset)
            );
        }
        assert_eq!(maps[registers + 1].va, DMA_VA + FRAME_BYTES);
        assert_eq!(direct.windows[0].pages as usize, registers);
        assert_eq!(direct.windows[1].pages, 2);

        // The device handoff record: one page past the region, read-only, listed third.
        let record = maps[registers + 2];
        assert_eq!(record.va, HAND_OFF_VIRTUAL_ADDRESS);
        assert!(record.flags == Flags::user_read_only_data());
        assert_eq!(
            direct.windows[2],
            startup_page_contract::Window {
                kind: contract::DEVICE_HAND_OFF_KIND,
                virtual_address: HAND_OFF_VIRTUAL_ADDRESS,
                pages: 1,
            }
        );
        // SAFETY: `record.phys` is the record frame `carve` just wrote, which nothing else writes.
        let bytes = unsafe {
            core::slice::from_raw_parts(
                mmu::phys_to_virt(record.phys).get() as *const u8,
                FRAME_BYTES as usize,
            )
        };
        let (role, h) = device_hand_off::read::<BlockDriverRole>(bytes)
            .expect("the record a starter writes reads back");
        assert_eq!(role, BlockDriverRole::Read);
        assert_eq!(
            (h.common, h.notify, h.interrupt_status),
            (window.common, window.notify, window.interrupt_status)
        );
        assert_eq!(h.data_plane_physical_address, maps[registers].phys.get());
        assert!(h.fits(direct.windows[0].pages));
        // The common configuration the driver will find at its window offset is the one the
        // mediated transport drives.
        let page = window.pages()[usize::from(h.common) / FRAME_BYTES as usize];
        assert_eq!(
            d.direct.bar_bases[usize::from(page.bar)]
                + page.offset
                + u64::from(h.common) % FRAME_BYTES,
            d.common
        );
    }
}
