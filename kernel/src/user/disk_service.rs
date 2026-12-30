//! The block-device roster, the disk surveyor, and the blank disk's partitioner and `ext4_formatter`.
//!
//! The kernel's part is two separate authorities. It writes one roster page
//! (`moho_abi::block_roster`) that lists every block device and is handed out read-only, a listing
//! and not a handle. It hands one device to one process: a block server owns one disk's DMA and
//! transport (`fs_service::spawn_block_server`), and a client holds an endpoint to it and a page
//! they share. The kernel never reads a partition table.
//!
//! Every page is a `PageFrame` capability the program maps itself, out of a budget it also holds;
//! only the stack is wired at spawn. See nifeos/record:notes/block-devices.md.
//!
//! # BUGS
//!
//! - The roster is one page, 510 entries, and a machine with more block devices is refused, not
//!   truncated: `start` prints `REFUSED` and starts nothing. Lifting the one-page limit itself is
//!   pending fork 6 of the open bounds round (no record file yet); the layout and capacity stay as
//!   they are.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use memory_address_kinds::PhysicalMemoryAddress;
use moho_abi::block_roster::{self, Transport};

use super::*;
use crate::capability_object::{
    Rights, memory_region_capability, page_frame_capability, rendezvous_capability,
};
use crate::sched::RendezvousId;

/// Which mmio block device the surveyor is given. The runners attach the GPT-partitioned image as
/// the third block device, after nifefs (0) and the file disk (1); see `helpers/qemu-runner-*.sh`,
/// which explain why command-line order is reversed.
const GPT_DISK: usize = 2;

/// Which mmio block device the write half is given: the fourth, a 64 MiB image of zeros the runner
/// regenerates every boot and no other test reads (§27 (the filesystem service)).
const BLANK_DISK: usize = 3;

/// Where the surveyor maps the roster in its own address space. The program chooses it; the
/// kernel names it only so the probe's test can assert its fault landed exactly here.
pub const ROSTER_VA: u64 = moho_abi::layout::SERVICE_WINDOWS
    .page(memory_address_kinds::VirtualCpuAddress::new(0x5001_0000))
    .start()
    .get();

/// The budget, in pages, every program on this path draws its page tables from.
///
/// `PageFrame::MAP` retypes tables out of the caller's untyped. Two mappings 64 KiB apart share an
/// L3, so the cost is one L3 plus the levels above it; eight pages is `page_frame_service`'s number.
/// It is a reservation, like [`MAKER_BUDGET_PAGES`].
const MAP_BUDGET_PAGES: u64 = 8;

// The roles, in `a0`. Must match components/src/disk_surveyor.rs.
const ROLE_SURVEY: u64 = 0;
const ROLE_PROBE: u64 = 1;
const ROLE_HOLDER: u64 = 2;

// The surveyor's capability table, one layout for every role. Must match
// components/src/disk_surveyor.rs. A role that lacks a capability leaves its slot empty.
const SURVEY_SLOT_REPORT: u64 = 0;
const SURVEY_SLOT_BLK: u64 = 1;
const SURVEY_SLOT_BUDGET: u64 = 2;
const SURVEY_SLOT_BLK_PAGE: u64 = 3;
const SURVEY_SLOT_ROSTER: u64 = 4;
const SURVEY_SLOT_RESUME: u64 = 5;

/// Stack pages below the single one `run` maps, for the survey role. With none the surveyor
/// overflowed by about 200 bytes: `GloballyUniqueIdPartitionTable::parse` walks 128
/// entries of 128 bytes each in a debug build, and `check_backup` decodes a second header.
const SURVEY_EXTRA_STACK: usize = 4;

/// What the surveyor was wired with, so a test can take its reports.
pub struct Wiring {
    /// The surveyor's report endpoint: two messages, the roster summary then the table verdict.
    pub report: RendezvousId,
    /// The block server's readiness endpoint, so a hang in device bring-up is distinguishable from
    /// a hang in the first read.
    pub ready: RendezvousId,
    /// The roster's physical frame, so the kernel's own tests can read the same bytes the surveyor
    /// sees without holding a mapping of their own.
    pub roster_phys: PhysicalMemoryAddress,
    /// How many devices the kernel put in the roster.
    pub devices: usize,
}

/// More block devices than the one roster page can name.
#[derive(Debug, PartialEq, Eq)]
struct RosterOverflow {
    /// How many entries the page holds.
    capacity: usize,
    /// How many devices the kernel found.
    needed: usize,
}

/// Fill `out` from `counts`, one `(transport, how many)` pair per kind in roster order, and say how
/// many entries it wrote. When the devices do not fit it writes nothing it cannot name and returns
/// the overflow, so a drive is never left out of the roster without a word.
///
/// The capacity is `out.len()`, so a test can overflow a small array.
fn fill_roster(
    out: &mut [block_roster::Device],
    counts: &[(Transport, usize)],
) -> Result<usize, RosterOverflow> {
    let needed: usize = counts.iter().map(|&(_, count)| count).sum();
    if needed > out.len() {
        return Err(RosterOverflow {
            capacity: out.len(),
            needed,
        });
    }
    let mut n = 0;
    for &(transport, count) in counts {
        for i in 0..count {
            out[n] = block_roster::Device::new(transport, i as u32);
            n += 1;
        }
    }
    Ok(n)
}

/// Every block device the kernel can see, in roster order, and how many there are.
///
/// mmio first in slot order, then virtio-blk on PCIe, then NVMe controllers. Each `ordinal` is the
/// number the matching finder counts by (`virtual_io::find_block_device_n`, the walk
/// `pci::find_nvme_device` takes), so a listing and a wiring agree on which disk is which. NVMe
/// comes last so that adding it moved no virtio entry. A device is listed whether or not a server
/// has been wired for it. More devices than the page holds is an error and not a shorter list.
fn devices(out: &mut [block_roster::Device]) -> Result<usize, RosterOverflow> {
    fill_roster(
        out,
        &[
            (
                Transport::VIRTUAL_IO_MEMORY_MAPPED_IO,
                crate::virtual_io::count_block_devices(),
            ),
            (Transport::VIRTUAL_IO_PCI, crate::pci::count_block_devices()),
            (
                Transport::NON_VOLATILE_MEMORY_EXPRESS,
                crate::pci::count_non_volatile_memory_express_controllers(),
            ),
        ],
    )
}

/// Allocate and fill the roster page. Returns its physical frame and how many devices it names,
/// or the overflow when the devices do not fit on one page.
fn roster_page() -> Result<(PhysicalMemoryAddress, usize), RosterOverflow> {
    let mut devs = [block_roster::Device::new(Transport::VIRTUAL_IO_MEMORY_MAPPED_IO, 0);
        block_roster::entry_capacity(FRAME_BYTES as usize)];
    let n = devices(&mut devs)?;
    let phys = crate::memory::alloc()
        .expect("no frame for the block-device roster")
        .physical_address();
    // SAFETY: a freshly allocated frame, reachable through the direct map, owned by nobody yet.
    let page = unsafe {
        core::slice::from_raw_parts_mut(
            mmu::phys_to_virt(phys).get() as *mut u8,
            FRAME_BYTES as usize,
        )
    };
    page.fill(0);
    block_roster::write(page, &devs[..n]).expect("the roster page sizes its own array");
    Ok((phys, n))
}

/// Wire and spawn the surveyor over the GPT-partitioned test disk.
///
/// `None` when the machine has no third mmio block device, which is every boot the runner did not
/// build the GPT image for. That is a fact about the machine and not a failure: the caller skips.
pub fn start(blk_image: &'static [u8], surveyor_image: &'static [u8]) -> Option<Wiring> {
    let dev = crate::virtual_io::find_block_device_n(GPT_DISK)?;
    let (blk_ep, ready, blk_shared) = fs_service::spawn_block_server(blk_image, dev)?;
    let (roster_phys, devices) = match roster_page() {
        Ok(roster) => roster,
        Err(overflow) => {
            crate::println!(
                "  disk surveyor: REFUSED, {} block devices do not fit the roster page of {}",
                overflow.needed,
                overflow.capacity
            );
            return None;
        }
    };
    let report = crate::sched::create_rendezvous();
    let budget =
        crate::memory_region::create(MAP_BUDGET_PAGES).expect("no map budget for the surveyor");

    crate::sched::spawn(move || {
        // The stack is wired at spawn: a process needs one before it can make the system call that
        // would map it.
        let mut stack = [Mapping {
            va: 0,
            phys: PhysicalMemoryAddress::new(0),
            flags: Flags::user_data(),
        }; SURVEY_EXTRA_STACK];
        for (k, m) in stack.iter_mut().enumerate() {
            m.va = USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES;
            m.phys = crate::memory::alloc()
                .expect("no frame for the surveyor's stack")
                .physical_address();
        }
        crate::sched::grant_at(
            SURVEY_SLOT_REPORT,
            rendezvous_capability(report, Rights::WRITE),
        )
        .expect("surveyor slot 0 was occupied");
        crate::sched::grant_at(
            SURVEY_SLOT_BLK,
            rendezvous_capability(blk_ep, Rights::WRITE),
        )
        .expect("surveyor slot 1 was occupied");
        crate::sched::grant_at(SURVEY_SLOT_BUDGET, memory_region_capability(budget))
            .expect("surveyor slot 2 was occupied");
        // `WRITE`, because a read is a round trip through the shared page in both directions.
        crate::sched::grant_at(
            SURVEY_SLOT_BLK_PAGE,
            page_frame_capability(blk_shared, Rights::READ.union(Rights::WRITE)),
        )
        .expect("surveyor slot 3 was occupied");
        // `READ` alone: `PageFrame::MAP` refuses a writable mapping of it ([`start_probe`]).
        crate::sched::grant_at(
            SURVEY_SLOT_ROSTER,
            page_frame_capability(roster_phys, Rights::READ),
        )
        .expect("surveyor slot 4 was occupied");
        run(
            surveyor_image,
            Spawn {
                arg0: ROLE_SURVEY,
                arg1: 0,
                arg2: 0,
                grants: &[], // every one of them is placed above, at its own slot
                maps: &stack,
                windows: &[],
            },
        )
    })
    .expect("could not spawn the disk surveyor");

    Some(Wiring {
        report,
        ready,
        roster_phys,
        devices,
    })
}

/// Spawn the negative control and return its report endpoint: the same binary and roster frame,
/// held `READ`, and no disk, so the claim is about the page alone.
///
/// It asks for a writable mapping (refused before a page table is written), maps the page
/// read-only instead, announces the address, and writes (a fault). See nifeos/record:notes/block-devices.md.
pub fn start_probe(surveyor_image: &'static [u8]) -> RendezvousId {
    let (roster_phys, _) = roster_page().expect("more block devices than the roster page holds");
    let report = crate::sched::create_rendezvous();
    let budget =
        crate::memory_region::create(MAP_BUDGET_PAGES).expect("no map budget for the probe");

    crate::sched::spawn(move || {
        crate::sched::grant_at(
            SURVEY_SLOT_REPORT,
            rendezvous_capability(report, Rights::WRITE),
        )
        .expect("probe slot 0 was occupied");
        crate::sched::grant_at(SURVEY_SLOT_BUDGET, memory_region_capability(budget))
            .expect("probe slot 2 was occupied");
        crate::sched::grant_at(
            SURVEY_SLOT_ROSTER,
            page_frame_capability(roster_phys, Rights::READ),
        )
        .expect("probe slot 4 was occupied");
        run(
            surveyor_image,
            Spawn {
                arg0: ROLE_PROBE,
                arg1: 0,
                arg2: 0,
                grants: &[], // every one of them is placed above, at its own slot
                maps: &[],
                windows: &[],
            },
        )
    })
    .expect("could not spawn the roster probe");

    report
}

/// What the revocation witness was wired with. See [`start_holder`].
pub struct HolderWiring {
    /// Its report endpoint: the word it read, then (only if the kernel is broken) a second one.
    pub report: RendezvousId,
    /// The go-ahead. The kernel revokes the frame and then sends here.
    pub resume: RendezvousId,
    /// The roster's physical frame, so the test can revoke exactly the page the program holds and
    /// can read the same bytes back through the direct map.
    pub roster_phys: PhysicalMemoryAddress,
}

/// Spawn a program that holds the roster as a `PageFrame` and is about to lose it to
/// `PageFrame::REVOKE`, which reaches it because the mapping is recorded.
///
/// It gets no disk and no shared block page, as [`start_probe`] does not. See
/// nifeos/record:notes/block-devices.md.
pub fn start_holder(surveyor_image: &'static [u8]) -> HolderWiring {
    let (roster_phys, _) = roster_page().expect("more block devices than the roster page holds");
    let report = crate::sched::create_rendezvous();
    let resume = crate::sched::create_rendezvous();
    let budget =
        crate::memory_region::create(MAP_BUDGET_PAGES).expect("no map budget for the holder");

    crate::sched::spawn(move || {
        crate::sched::grant_at(
            SURVEY_SLOT_REPORT,
            rendezvous_capability(report, Rights::WRITE),
        )
        .expect("holder slot 0 was occupied");
        crate::sched::grant_at(SURVEY_SLOT_BUDGET, memory_region_capability(budget))
            .expect("holder slot 2 was occupied");
        crate::sched::grant_at(
            SURVEY_SLOT_ROSTER,
            page_frame_capability(roster_phys, Rights::READ),
        )
        .expect("holder slot 4 was occupied");
        crate::sched::grant_at(
            SURVEY_SLOT_RESUME,
            rendezvous_capability(resume, Rights::READ),
        )
        .expect("holder slot 5 was occupied");
        run(
            surveyor_image,
            Spawn {
                arg0: ROLE_HOLDER,
                arg1: 0,
                arg2: 0,
                grants: &[], // every one of them is placed above, at its own slot
                maps: &[],
                windows: &[],
            },
        )
    })
    .expect("could not spawn the roster holder");

    HolderWiring {
        report,
        resume,
        roster_phys,
    }
}

impl HolderWiring {
    /// The roster as the kernel sees it, through the direct map: the witness the test grades the
    /// program's report against, belonging to no process in userspace.
    pub fn first_word(&self) -> u64 {
        // SAFETY: a frame this module allocated and still owns, named through the direct map.
        unsafe { core::ptr::read_volatile(mmu::phys_to_virt(self.roster_phys).get() as *const u64) }
    }
}

// =============================================================================================
// The write half: partitioning and formatting the blank disk
// =============================================================================================

/// Stack pages below the single one `run` maps, for the partitioner: the surveyor's four, for the
/// same parse, plus room for a 512-byte block of scratch.
const PARTITION_EXTRA_STACK: usize = 4;

// The partitioner's capability table. Must match components/src/disk_partitioner.rs. Slot 2 is the hole the
// entropy experiment turns on; see [`start_partitioner`].
const PARTITION_SLOT_REPORT: u64 = 0;
const PARTITION_SLOT_BLK: u64 = 1;
const PARTITION_SLOT_ENTROPY: u64 = 2;
const PARTITION_SLOT_BUDGET: u64 = 3;
const PARTITION_SLOT_BLK_PAGE: u64 = 4;

// `ext4_formatter`'s capability table. Must match nifeos/ext4's
// `ext4/ext4_server_program/src/bin/ext4_formatter.rs`. Slots 1 and 2 are the holes; slot 0 is the
// heap budget, which is also what pays for the tables that map slot 4.
const MAKER_SLOT_BUDGET: u64 = 0;
const MAKER_SLOT_BLK: u64 = 1;
const MAKER_SLOT_ENTROPY: u64 = 2;
const MAKER_SLOT_REPORT: u64 = 3;
const MAKER_SLOT_BLK_PAGE: u64 = 4;

/// Stack pages for the filesystem maker, `ext4_formatter`. 48 was sized for the maker it replaced;
/// `ext4_formatter`'s own depth is not measured. It is not the server's 96 because a boot runs five
/// of these and never frees their stacks. See nifeos/record:notes/block-devices.md, "The kernel's
/// wiring".
const MAKER_STACK_PAGES: u64 = 48;

/// The untyped budget every filesystem maker process draws its heap from, the same for the runs
/// meant to be refused, so a refusal cannot be explained by a smaller budget.
///
/// 384 pages (1.5 MiB) was sized for the maker it replaced; `ext4_formatter`'s own heap use is not
/// measured. No more, because an untyped is a reservation and a test boot has 128 MiB.
const MAKER_BUDGET_PAGES: u64 = 384;

/// The blank disk's block server, wired once per boot, since a second server on the device would
/// reset its queue under the first. Its clients run in sequence, which makes one shared page safe.
static BLANK_WIRED: AtomicBool = AtomicBool::new(false);
static BLANK_BLK_EP: AtomicU64 = AtomicU64::new(0);
static BLANK_SHARED: AtomicU64 = AtomicU64::new(0);

/// The untyped region the last filesystem maker process was given, so the next one can hand it
/// back first. Zero means none yet. See [`start_maker`].
static LAST_BUDGET: AtomicU64 = AtomicU64::new(0);

/// The blank disk's block service: the endpoint clients `CALL`, the page they share with the
/// server, and (only for the caller that wired it) the server's readiness endpoint.
pub struct BlankDisk {
    pub blk_ep: RendezvousId,
    pub blk_shared: PhysicalMemoryAddress,
    /// `None` for every caller after the first, because the readiness word is sent once.
    pub blk_ready: Option<RendezvousId>,
}

/// Bring the blank disk up under a block server, or hand back the one already running.
///
/// `None` when the machine has no fourth mmio block device, which is every boot the runner did not
/// build the blank image for. A fact about the machine, so the caller skips.
pub fn blank_disk(blk_image: &'static [u8]) -> Option<BlankDisk> {
    if BLANK_WIRED.load(Ordering::Acquire) {
        return Some(BlankDisk {
            blk_ep: BLANK_BLK_EP.load(Ordering::Relaxed),
            blk_shared: PhysicalMemoryAddress::new(BLANK_SHARED.load(Ordering::Relaxed)),
            blk_ready: None,
        });
    }
    let dev = crate::virtual_io::find_block_device_n(BLANK_DISK)?;
    let (blk_ep, ready, blk_shared) = fs_service::spawn_block_server(blk_image, dev)?;
    BLANK_BLK_EP.store(blk_ep, Ordering::Relaxed);
    BLANK_SHARED.store(blk_shared.get(), Ordering::Relaxed);
    BLANK_WIRED.store(true, Ordering::Release);
    Some(BlankDisk {
        blk_ep,
        blk_shared,
        blk_ready: Some(ready),
    })
}

/// Spawn the partitioner over the blank disk in `role`, and return its report endpoint.
///
/// `entropy` is the experiment: `Some(ep)` lets the program draw a GPT's unique ids, and `None`
/// leaves slot 2 empty, so its first `CALL` there is a kernel error that
/// `moho_abi::entropy::delivered_length_bytes` reports as "no entropy". Nothing else differs.
pub fn start_partitioner(
    image: &'static [u8],
    disk: &BlankDisk,
    role: u64,
    entropy: Option<RendezvousId>,
) -> RendezvousId {
    let report = crate::sched::create_rendezvous();
    let blk_ep = disk.blk_ep;
    let blk_shared = disk.blk_shared;
    let budget =
        crate::memory_region::create(MAP_BUDGET_PAGES).expect("no map budget for the partitioner");
    let ep = entropy.unwrap_or_default();

    crate::sched::spawn(move || {
        let mut stack = [Mapping {
            va: 0,
            phys: PhysicalMemoryAddress::new(0),
            flags: Flags::user_data(),
        }; PARTITION_EXTRA_STACK];
        for (k, m) in stack.iter_mut().enumerate() {
            m.va = USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES;
            m.phys = crate::memory::alloc()
                .expect("no frame for the partitioner's stack")
                .physical_address();
        }
        crate::sched::grant_at(
            PARTITION_SLOT_REPORT,
            rendezvous_capability(report, Rights::WRITE),
        )
        .expect("partitioner slot 0 was occupied");
        crate::sched::grant_at(
            PARTITION_SLOT_BLK,
            rendezvous_capability(blk_ep, Rights::WRITE),
        )
        .expect("partitioner slot 1 was occupied");
        if entropy.is_some() {
            crate::sched::grant_at(
                PARTITION_SLOT_ENTROPY,
                rendezvous_capability(ep, Rights::WRITE),
            )
            .expect("partitioner slot 2 was occupied");
        }
        crate::sched::grant_at(PARTITION_SLOT_BUDGET, memory_region_capability(budget))
            .expect("partitioner slot 3 was occupied");
        crate::sched::grant_at(
            PARTITION_SLOT_BLK_PAGE,
            page_frame_capability(blk_shared, Rights::READ.union(Rights::WRITE)),
        )
        .expect("partitioner slot 4 was occupied");
        run(
            image,
            Spawn {
                arg0: role,
                arg1: 0,
                arg2: 0,
                grants: &[], // every one of them is placed above, at its own slot
                maps: &stack,
                windows: &[],
            },
        )
    })
    .expect("could not spawn the disk partitioner");

    report
}

/// Spawn the filesystem maker, `ext4_formatter`, over the blank disk in `role`, with or without
/// either half of the pair it needs (`entropy`, `with_disk`), and return its report endpoint.
///
/// The budget, the stack and the shared page are the same in every wiring, so only the missing
/// capability can explain a refusal.
pub fn start_maker(
    image: &'static [u8],
    disk: &BlankDisk,
    role: u64,
    entropy: Option<RendezvousId>,
    with_disk: bool,
) -> RendezvousId {
    let report = crate::sched::create_rendezvous();
    // Give the previous run's reservation back first: five at once cost 7.5 MiB of a 128 MiB
    // machine. That run has exited, so `destroy` revokes nothing live; a region it refuses is left.
    let previous = LAST_BUDGET.swap(0, Ordering::Relaxed);
    if previous != 0 {
        crate::memory_region::destroy(previous);
    }
    let budget = crate::memory_region::create(MAKER_BUDGET_PAGES)
        .expect("no heap budget for the filesystem maker");
    LAST_BUDGET.store(budget, Ordering::Relaxed);
    let blk_ep = disk.blk_ep;
    let blk_shared = disk.blk_shared;
    let has_entropy = entropy.is_some();
    let ep = entropy.unwrap_or_default();
    let mut stack = [PhysicalMemoryAddress::new(0); MAKER_STACK_PAGES as usize];
    for f in stack.iter_mut() {
        *f = crate::memory::alloc()
            .expect("no frame for the filesystem maker's stack")
            .physical_address();
    }

    crate::sched::spawn(move || {
        let mut maps = [Mapping {
            va: 0,
            phys: PhysicalMemoryAddress::new(0),
            flags: Flags::user_data(),
        }; MAKER_STACK_PAGES as usize];
        for (i, &phys) in stack.iter().enumerate() {
            maps[i] = Mapping {
                va: USER_STACK_VA - (i as u64 + 1) * FRAME_BYTES,
                phys,
                flags: Flags::user_data(),
            };
        }
        // Every slot placed with `grant_at`, so a withheld capability leaves a hole rather than
        // renumbering the slots above it (nifeos/record:notes/abi.md, section 4).
        crate::sched::grant_at(MAKER_SLOT_BUDGET, memory_region_capability(budget))
            .expect("filesystem maker slot 0 was occupied");
        if with_disk {
            crate::sched::grant_at(MAKER_SLOT_BLK, rendezvous_capability(blk_ep, Rights::WRITE))
                .expect("filesystem maker slot 1 was occupied");
        }
        if has_entropy {
            crate::sched::grant_at(MAKER_SLOT_ENTROPY, rendezvous_capability(ep, Rights::WRITE))
                .expect("filesystem maker slot 2 was occupied");
        }
        crate::sched::grant_at(
            MAKER_SLOT_REPORT,
            rendezvous_capability(report, Rights::WRITE),
        )
        .expect("filesystem maker slot 3 was occupied");
        // Granted in every run, even those meant to be refused, so a missing page cannot explain a
        // refusal. Its tables come out of slot 0, the program's own heap budget.
        crate::sched::grant_at(
            MAKER_SLOT_BLK_PAGE,
            page_frame_capability(blk_shared, Rights::READ.union(Rights::WRITE)),
        )
        .expect("filesystem maker slot 4 was occupied");
        run(
            image,
            Spawn {
                arg0: role,
                arg1: 0,
                arg2: 0,
                grants: &[], // every one of them is placed above, at its own slot
                maps: &maps,
                windows: &[],
            },
        )
    })
    .expect("could not spawn the filesystem maker");

    report
}

impl Wiring {
    /// The roster as the kernel sees it, through the direct map. The surveyor holds a read-only
    /// mapping of the same frame; the layout comes from the one contract crate, so both sides are
    /// reading the same bytes with the same code.
    pub fn roster(&self) -> &'static [u8] {
        // SAFETY: a frame this module allocated and still owns, named through the direct map.
        unsafe {
            core::slice::from_raw_parts(
                mmu::phys_to_virt(self.roster_phys).get() as *const u8,
                FRAME_BYTES as usize,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// More devices than the array holds is reported with both numbers, never a shorter list.
    #[test_case]
    fn a_roster_that_overflows_is_reported_not_cut() {
        let mut out = [block_roster::Device::new(Transport::VIRTUAL_IO_PCI, 0); 4];
        let counts = [
            (Transport::VIRTUAL_IO_MEMORY_MAPPED_IO, 3),
            (Transport::NON_VOLATILE_MEMORY_EXPRESS, 2),
        ];
        assert_eq!(
            fill_roster(&mut out, &counts),
            Err(RosterOverflow {
                capacity: 4,
                needed: 5
            })
        );
    }

    /// Exactly full fits, in order: the first kind, then the next.
    #[test_case]
    fn a_roster_that_just_fits_is_filled_in_order() {
        let mut out = [block_roster::Device::new(Transport::VIRTUAL_IO_PCI, 0); 3];
        let counts = [
            (Transport::VIRTUAL_IO_MEMORY_MAPPED_IO, 2),
            (Transport::NON_VOLATILE_MEMORY_EXPRESS, 1),
        ];
        assert_eq!(fill_roster(&mut out, &counts), Ok(3));
        assert_eq!(
            out[2],
            block_roster::Device::new(Transport::NON_VOLATILE_MEMORY_EXPRESS, 0)
        );
    }
}
