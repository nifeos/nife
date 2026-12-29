//! The `std` program spawn every `start_std*` in [`super`] shares: the heap, the stack, the shared
//! file page, and the argument and clock pages when the caller gives them.

use memory_address_kinds::PhysicalMemoryAddress;

use super::*;

/// The spawn every `start_std*` shares: a std program whose directory is whatever `file_ep`
/// serves (badged with `badge` if nonzero), its file page mapped where the PAL expects it, writing
/// to `report`. Returns the heap's region, the thread, the stack frames and the argument page.
///
/// `line` goes onto a fresh page through `grant_plan::write_argument_page`, handed over as the progenitor does: a
/// `READ` page frame capability at `ARGS_SLOT`, mapped read-only at `ARGS_PAGE`. `None` leaves the
/// slot empty: no arguments.
///
/// BUGS: [`super::start_std_full`] drops the stack frames, so every program it spawns keeps its 32
/// for the boot; its `std_exerciser` is spawned once and the frame ledger carries it.
pub(super) fn spawn_std(
    file_ep: RendezvousId,
    badge: u64,
    file_shared: PhysicalMemoryAddress,
    report: RendezvousId,
    std_image: &'static [u8],
    line: Option<&[u8]>,
    clock_page: Option<PhysicalMemoryAddress>,
) -> (
    u64,
    crate::thread::ThreadId,
    [PhysicalMemoryAddress; STD_FS_STACK_PAGES as usize],
    Option<PhysicalMemoryAddress>,
) {
    let heap =
        crate::memory_region::create(STD_FS_HEAP_PAGES).expect("no untyped for the std fs heap");
    let args = line.map(|line| {
        let phys = page_frame();
        // SAFETY: a frame just allocated and zeroed, reached through the direct map, which nothing
        // else holds until the program below is given it read-only.
        let page =
            unsafe { &mut *(mmu::phys_to_virt(phys).get() as *mut [u8; FRAME_BYTES as usize]) };
        grant_plan::write_argument_page(line, page)
            .expect("the harness's own command line is not an argv");
        phys
    });

    // The shared file page, then the deep stack std needs: its startup and formatting overflow
    // the one page `run` maps.
    let mut maps = [Mapping {
        va: 0,
        phys: PhysicalMemoryAddress::new(0),
        flags: Flags::user_data(),
    }; 3 + STD_FS_STACK_PAGES as usize];
    maps[0] = Mapping {
        va: FS_PAGE_STD,
        phys: file_shared,
        flags: Flags::user_data(),
    };
    let mut stack = [PhysicalMemoryAddress::new(0); STD_FS_STACK_PAGES as usize];
    for ((k, m), phys) in maps[1..=STD_FS_STACK_PAGES as usize]
        .iter_mut()
        .enumerate()
        .zip(stack.iter_mut())
    {
        m.va = USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES;
        m.phys = page_frame();
        *phys = m.phys;
    }
    let mut maps_used = 1 + STD_FS_STACK_PAGES as usize;
    if let Some(phys) = args {
        maps[maps_used] = Mapping {
            va: std_runtime_contract::ARGS_PAGE,
            phys,
            flags: Flags::user_read_only_data(),
        };
        maps_used += 1;
    }
    // The clock service's page, read-only: this program is a reader, and the mapping says so.
    if let Some(phys) = clock_page {
        maps[maps_used] = Mapping {
            va: std_runtime_contract::CLOCK_PAGE,
            phys,
            flags: Flags::user_read_only_data(),
        };
        maps_used += 1;
    }

    let tid = crate::sched::spawn(move || {
        // The directory goes in at its named slot before `run` grants in order, so `run`'s two
        // grants land at 0 and 1 and slots 2 and 3 stay empty. A bound grant carries its badge.
        let dir = if badge == 0 {
            rendezvous_capability(file_ep, Rights::WRITE)
        } else {
            rendezvous_capability_badged(file_ep, Rights::WRITE, badge)
        };
        crate::sched::grant_at(FS_DIR_SLOT, dir).expect("the std fs slot was already occupied");
        let pages = [
            (std_runtime_contract::ARGS_SLOT, args),
            (std_runtime_contract::CLOCK_SLOT, clock_page),
        ];
        for (slot, phys) in pages {
            if let Some(phys) = phys {
                crate::sched::grant_at(slot, page_frame_capability(phys.get(), Rights::READ))
                    .expect("a std page slot was already occupied");
            }
        }
        run(
            std_image,
            Spawn {
                arg0: 0,
                arg1: 0,
                arg2: 0,
                grants: &[
                    memory_region_capability(heap), // slot 0: the heap's budget
                    rendezvous_capability(report, Rights::WRITE), // slot 1: stdout/stderr
                ],
                maps: &maps[..maps_used],
                windows: &[],
            },
        )
    })
    .expect("could not spawn the std fs program");
    (heap, tid, stack, args)
}
