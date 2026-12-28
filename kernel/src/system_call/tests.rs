use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use super::*;
use crate::arch::mmu;

/// **A run that fails partway through leaves nothing mapped**, driven through the real `MAP_INTO`
/// handler: after the error, page 0 is not mapped and the squatter's page still is.
///
/// The run's middle virtual address is occupied first, so the loop's second iteration takes
/// `AlreadyMapped`: the cheapest deterministic mid-run failure, and one that depends on no
/// arithmetic about region sizes.
#[test_case]
fn a_partly_mapped_run_is_rolled_all_the_way_back() {
    let mut trap = TrapFrame::for_user_entry(0, 0, [0; 4]);

    let space_region = crate::memory_region::create(16).expect("no space region");
    let name = crate::user::user_address_space_create(space_region).expect("no address space");
    let root = crate::user::user_address_space_root(name).expect("no root");
    let space_slot = sched::grant(crate::capability_object::address_space_capability(
        name,
        crate::capability_object::INTERFACE_RIGHTS,
    ))
    .expect("grant the address space");

    let frame_region = crate::memory_region::create(8).expect("no frame region");
    let base = crate::memory_region::retype_page(frame_region).expect("retype 0");
    let second = crate::memory_region::retype_page(frame_region).expect("retype 1");
    let third = crate::memory_region::retype_page(frame_region).expect("retype 2");
    assert_eq!(
        second.get(),
        base.get() + page_tables::PAGE_SIZE,
        "run must be contiguous"
    );
    assert_eq!(
        third.get(),
        second.get() + page_tables::PAGE_SIZE,
        "run must be contiguous"
    );
    let frame_slot = sched::grant(crate::capability_object::page_frame_run_capability(
        base.get(),
        crate::capability_object::page_frame_run_len(3),
        crate::capability_object::INTERFACE_RIGHTS,
    ))
    .expect("grant the run");

    // Occupy the middle of where the run wants to go, out of a page the run does not name.
    let va = 0x40_0000u64;
    let squatter = crate::memory_region::retype_page(frame_region).expect("retype squatter");
    crate::user::user_address_space_map(
        name,
        va + page_tables::PAGE_SIZE,
        squatter,
        page_tables::Flags::user_data(),
        crate::revoke::PageMapSource::NoCapability,
    )
    .expect("the squatter maps");

    let outcome = invoke(
        &mut trap,
        space_slot,
        moho_abi::address_space::MAP_INTO,
        va,
        moho_abi::address_space::MAP_READ_WRITE,
        frame_slot,
    );
    assert_eq!(
        outcome,
        Err(Error::BadPointer),
        "MAP_INTO over an occupied page must refuse",
    );
    assert!(
        mmu::translate_at(root, va).is_none(),
        "a failed MAP_INTO left the run's first page mapped: silent partial state",
    );
    assert_eq!(
        mmu::translate_at(root, va + page_tables::PAGE_SIZE).map(|(phys, _)| phys),
        Some(squatter),
        "the rollback unmapped a page the failed call never mapped",
    );

    // The space's region is pinned by its root page, so it comes back through `reclaim_region`,
    // which reaps the space, not through `destroy`.
    let _ = sched::delete_current_capability(space_slot);
    let _ = sched::delete_current_capability(frame_slot);
    let _ = sched::reclaim_region(space_region);
    crate::memory_region::destroy(frame_region);
}

/// **A slice maps only its window** (milestone 599, calef's option-4 ruling of 2026-09-27).
/// The progenitor's pool is one capability over every client's window; `SLICE` is what lets it
/// hand a client exactly one. Through the real handlers: slice page 2 of a four-page pool,
/// `MAP_INTO` a space with the slice, and the space holds that page and none of its
/// neighbours. Then the refusals: out of range, empty, and without `GRANT`.
#[test_case]
fn a_slice_maps_only_its_window() {
    let mut trap = TrapFrame::for_user_entry(0, 0, [0; 4]);
    let space_region = crate::memory_region::create(16).expect("no space region");
    let name = crate::user::user_address_space_create(space_region).expect("no address space");
    let root = crate::user::user_address_space_root(name).expect("no root");
    let space_slot = sched::grant(crate::capability_object::address_space_capability(
        name,
        crate::capability_object::INTERFACE_RIGHTS,
    ))
    .expect("grant the address space");

    let frame_region = crate::memory_region::create(4).expect("no frame region");
    let region_slot = sched::grant(crate::capability_object::memory_region_root_capability(
        frame_region,
    ))
    .expect("grant");
    let pool = invoke(
        &mut trap,
        region_slot,
        moho_abi::memory_region::RETYPE,
        4,
        0,
        0,
    )
    .expect("a four-page pool") as u64;
    let Object::PageFrame(base, _) = *sched::current_capability(pool).expect("the pool").object()
    else {
        panic!("RETYPE must mint a PageFrame");
    };

    let slice = invoke(&mut trap, pool, moho_abi::page_frame::SLICE, 2, 1, 0)
        .expect("page 2 of four is inside the pool") as u64;
    let capability = sched::current_capability(slice).expect("the slice");
    assert_eq!(
        *capability.object(),
        Object::PageFrame(
            base + 2 * page_tables::PAGE_SIZE,
            crate::capability_object::page_frame_run_len(1)
        ),
        "a slice names exactly the pages asked for",
    );

    // Map the slice, then look at the window and both neighbours' would-be addresses.
    let va = 0x40_0000u64;
    invoke(
        &mut trap,
        space_slot,
        moho_abi::address_space::MAP_INTO,
        va,
        moho_abi::address_space::MAP_READ_WRITE,
        slice,
    )
    .expect("the slice maps");
    assert_eq!(
        mmu::translate_at(root, va).map(|(phys, _)| phys),
        Some(PhysicalMemoryAddress::new(
            base + 2 * page_tables::PAGE_SIZE
        )),
        "the slice mapped its own page",
    );
    for off in [va - page_tables::PAGE_SIZE, va + page_tables::PAGE_SIZE] {
        assert!(
            mmu::translate_at(root, off).is_none(),
            "a slice's mapping reached past its window",
        );
    }

    // Refusals: past the end, empty, overflowing, and a source without GRANT.
    for (first, len) in [(3, 2), (4, 1), (1, 0), (u64::MAX, 2)] {
        assert_eq!(
            invoke(&mut trap, pool, moho_abi::page_frame::SLICE, first, len, 0),
            Err(Error::InvalidArgument),
            "slice ({first}, {len}) of a four-page pool",
        );
    }
    let narrow = sched::grant(crate::capability_object::page_frame_run_capability(
        base,
        crate::capability_object::page_frame_run_len(4),
        Rights::WRITE,
    ))
    .expect("a pool without GRANT");
    assert_eq!(
        invoke(&mut trap, narrow, moho_abi::page_frame::SLICE, 0, 1, 0),
        Err(Error::NotPermitted),
        "slicing without GRANT",
    );

    for s in [space_slot, slice, narrow, pool, region_slot] {
        let _ = sched::delete_current_capability(s);
    }
    let _ = sched::reclaim_region(space_region);
    crate::memory_region::destroy(frame_region);
}

/// **`RETYPE` mints a run, `0` still means one page, and a run that does not fit moves
/// nothing** (calef's ruling of 2026-09-26, option A of
/// nifeos/record:design/roadmap/0659-a-region-retypes-a-frame-run.md). Through the real handler, so the
/// argument reaches the proved arithmetic and the capability names the whole run.
#[test_case]
fn retype_mints_a_run_and_a_refused_run_moves_nothing() {
    let mut trap = TrapFrame::for_user_entry(0, 0, [0; 4]);
    let region = crate::memory_region::create(4).expect("a region to retype from");
    let slot = sched::grant(crate::capability_object::memory_region_root_capability(
        region,
    ))
    .expect("grant it");

    let run = invoke(&mut trap, slot, moho_abi::memory_region::RETYPE, 3, 0, 0)
        .expect("three pages fit in four") as u64;
    let Object::PageFrame(phys, count) = *sched::current_capability(run)
        .expect("the run's cap")
        .object()
    else {
        panic!("RETYPE must mint a PageFrame");
    };
    assert_eq!(count.get(), 3, "one capability names the whole run");
    // SAFETY: the run's pages are ours, retyped above; reading the direct map is how the zeroing
    // is observed rather than assumed.
    let zeroed = (0..3 * page_tables::PAGE_SIZE)
        .step_by(512)
        .all(|off| unsafe {
            core::ptr::read_volatile(
                (mmu::phys_to_virt(PhysicalMemoryAddress::new(phys)).get() + off) as *const u64,
            ) == 0
        });
    assert!(
        zeroed,
        "every page of the run must be zeroed, not only the first"
    );
    assert_eq!(crate::memory_region::usage(region), Some((3, 4)));

    assert_eq!(
        invoke(&mut trap, slot, moho_abi::memory_region::RETYPE, 2, 0, 0),
        Err(Error::OutOfMemory),
        "two pages do not fit in one",
    );
    assert_eq!(
        crate::memory_region::usage(region),
        Some((3, 4)),
        "a refused run moved the region's watermark",
    );

    let one = invoke(&mut trap, slot, moho_abi::memory_region::RETYPE, 0, 0, 0)
        .expect("the last page, asked for the way every existing caller asks") as u64;
    let Object::PageFrame(last, one_count) = *sched::current_capability(one).expect("cap").object()
    else {
        panic!("RETYPE must mint a PageFrame");
    };
    assert_eq!(one_count.get(), 1, "0 means one page");
    assert_eq!(
        last,
        phys + 3 * page_tables::PAGE_SIZE,
        "the watermark is contiguous"
    );

    let _ = sched::delete_current_capability(run);
    let _ = sched::delete_current_capability(one);
    let _ = sched::delete_current_capability(slot);
    crate::memory_region::destroy(region);
}

/// **`SPLIT` never widens rights: a spend-only untyped splits into spend-only children.** SPLIT
/// gates only on `WRITE`, and mints a fresh capability to the child budget, so it must honor the
/// derive-never-widens invariant by hand or a process could manufacture authority it was denied:
/// hold a deliberately `GRANT`-less untyped, `SPLIT` it, and receive a `GRANT`-bearing child over
/// the same memory, then delegate what its own capability could not. This drives the real system call
/// path (not the region-level `memory_region::split`, which carries no rights) and pins the child's
/// rights to the parent capability's, at the mint site the Kani proofs do not cover. The contrast
/// arm shows the delegable root does pass `GRANT` down, so the inheritance is real, not a blanket
/// deny. Milestone 31; see DECISIONS §16 amendment.
#[test_case]
fn split_inherits_the_parent_capabilitys_rights_never_widening() {
    // `for_user_entry` is the portable frame constructor (both ISAs); SPLIT does not read it.
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);

    // A spend-only (every right but GRANT) untyped, exactly what a leaf child is handed.
    let spend_only_region = crate::memory_region::create(8).expect("a region to split");
    let parent = sched::grant(crate::capability_object::memory_region_capability(
        spend_only_region,
    ))
    .expect("grant parent");
    assert!(
        !sched::current_capability(parent)
            .unwrap()
            .rights()
            .allows(Rights::GRANT),
        "the parent capability must lack GRANT for this test to mean anything",
    );

    // SPLIT through the real handler. WRITE permits it; the child must inherit WRITE only.
    let child_slot = invoke(&mut frame, parent, moho_abi::memory_region::SPLIT, 2, 0, 0)
        .expect("split succeeds: the parent holds WRITE") as u64;
    let child = sched::current_capability(child_slot).expect("the child capability exists");
    assert!(
        !child.rights().allows(Rights::GRANT),
        "escalation: a GRANT-less untyped split into a GRANT-bearing child",
    );
    // Without GRANT it cannot be delegated: `SEND_CAPABILITY` and `CAPABILITY_INSERT` both refuse.
    assert!(
        !child.rights().allows(Rights::GRANT),
        "a spend-only child must be un-delegatable",
    );
    let Object::MemoryRegion(child_region) = *child.object() else {
        panic!("SPLIT must mint an untyped");
    };

    // Contrast: the delegable root (READ|WRITE|GRANT, what the progenitor holds) passes GRANT to its
    // children, so a spawner can hand a budget on. Inheritance, not a blanket deny.
    let root_region = crate::memory_region::create(8).expect("a root region");
    let root = sched::grant(crate::capability_object::memory_region_root_capability(
        root_region,
    ))
    .expect("grant root");
    let root_child_slot = invoke(&mut frame, root, moho_abi::memory_region::SPLIT, 2, 0, 0)
        .expect("split the root") as u64;
    let root_child = sched::current_capability(root_child_slot).expect("root child exists");
    assert!(
        root_child.rights().allows(Rights::GRANT),
        "a delegable root must split into delegable children",
    );
    let Object::MemoryRegion(root_child_region) = *root_child.object() else {
        panic!("SPLIT must mint an untyped");
    };

    // Children before parents: each child is the top of its parent's watermark.
    sched::reclaim_region(child_region).expect("reclaim the spend-only child");
    sched::reclaim_region(spend_only_region).expect("reclaim the spend-only parent");
    sched::reclaim_region(root_child_region).expect("reclaim the root child");
    sched::reclaim_region(root_region).expect("reclaim the root parent");
    for slot in [parent, child_slot, root, root_child_slot] {
        let _ = sched::delete_current_capability(slot);
    }
}

/// **A `SPLIT` refused for a full capability table leaves the parent as it found it.** The
/// child is minted before its capability, so a caller whose table has no free slot used to get
/// a refusal with an orphaned child still live: a region slot nobody could name, and a
/// parent that `reclaim_region` refused for the rest of the boot. The last assertion is the
/// one that failed before the fix; the `usage` check pins that the carve was given back too,
/// not merely uncounted. Milestone 601 (the region table prints its peak).
#[test_case]
fn split_refused_for_a_full_capability_table_orphans_no_child() {
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    let region = crate::memory_region::create(8).expect("a region to split");
    let parent = sched::grant(crate::capability_object::memory_region_root_capability(
        region,
    ))
    .expect("grant");

    // Fill every remaining slot. Bounded by the table's capacity, which `grant` enforces.
    let mut filler = [0u64; crate::capability_object::CAPABILITY_TABLE_SLOTS];
    let mut filled = 0;
    while let Ok(slot) = sched::grant(crate::capability_object::memory_region_root_capability(
        region,
    )) {
        filler[filled] = slot;
        filled += 1;
    }

    let refused = invoke(&mut frame, parent, moho_abi::memory_region::SPLIT, 2, 0, 0);
    assert_eq!(
        refused,
        Err(Error::TableFull),
        "no slot for the child's capability"
    );
    assert!(
        !crate::memory_region::has_children(region),
        "the refused split left a child nobody holds a capability to",
    );
    assert_eq!(
        crate::memory_region::usage(region),
        Some((0, 8)),
        "the child's pages went back to the parent",
    );

    for &slot in filler[..filled].iter().chain([&parent]) {
        let _ = sched::delete_current_capability(slot);
    }
    sched::reclaim_region(region).expect("the parent is reclaimable, as if SPLIT never ran");
}

/// **The dispatcher's own arms write their results**, driven through `dispatch` with a frame
/// built here, not through `invoke`: `yield` and `capability_delete` return 0 in argument 0.
/// `capability_delete`'s frame starts with its slot in argument 0, so an arm that stopped writing
/// shows. `yield` defines no argument word, so its frame is all zeros and a stray word would fault
/// the test thread. An unknown number is not dispatched here: it faults the caller and does not
/// return, and `a_refused_word_is_named_in_the_argument_message` checks that it has no definition.
#[test_case]
fn the_dispatcher_writes_each_arms_result() {
    let mut trap = TrapFrame::for_user_entry(0, 0, [0; 4]);
    trap.set_system_call_nr(moho_abi::SYSTEM_CALL_YIELD);
    dispatch(&mut trap);
    assert_eq!(trap.arg(0), 0, "yield must return 0");

    let region = crate::memory_region::create(1).expect("a region to name");
    let slot = sched::grant(crate::capability_object::memory_region_root_capability(
        region,
    ))
    .expect("grant a slot to delete");
    let mut trap = TrapFrame::for_user_entry(0, 0, [slot, 0, 0, 0]);
    trap.set_system_call_nr(moho_abi::SYSTEM_CALL_CAPABILITY_DELETE);
    dispatch(&mut trap);
    assert_eq!(trap.arg(0), 0, "capability_delete must return 0");
    assert!(
        sched::current_capability(slot).is_err(),
        "capability_delete must empty the slot it names",
    );
    crate::memory_region::destroy(region);
}

/// **A refused call's frame holds its code in word 0 and nothing else** (decision 1128 step 10):
/// the method and the words it was called with, which sit in words 1 to 4 going in, are zero
/// coming out. Word 5 goes in as zero, because `SEND` does not define it.
///
/// Name: provisional.
#[test_case]
fn a_refused_call_carries_nothing_but_its_code() {
    let empty = crate::capability_object::CAPABILITY_TABLE_SLOTS as u64 - 1;
    assert!(
        sched::current_capability(empty).is_err(),
        "the test needs an empty slot to name"
    );
    let mut trap = TrapFrame::for_user_entry(0, 0, [empty, moho_abi::rendezvous::SEND, 2, 3]);
    // x86_64's fourth argument register is not the one a program's entry word 3 goes in.
    trap.set_arg(3, 3);
    trap.set_arg(4, 4);
    trap.set_system_call_nr(moho_abi::SYSTEM_CALL_INVOKE);
    dispatch(&mut trap);
    assert!((trap.arg(0) as i64) < 0, "an empty slot must be refused");
    for k in 1..6 {
        assert_eq!(trap.arg(k), 0, "the refusal left a value in word {k}");
    }
}

/// **`UNMAP` answers 0 when only one of its two halves finds something.**
///
/// `UNMAP` takes the page out of the tables and its record out of the log, and refuses only when
/// neither was there. A page whose record is gone is still a window into the frame, and a record
/// whose page is gone is still one a later revoke would act on, so either half alone is a page
/// given up. Each state is built by taking one half away by hand: the record through the mapping
/// hold, the page through `mmu::unmap_user_at`. An `UNMAP` that wanted both would take the
/// remaining half and still answer `BadPointer`, telling the caller it gave up nothing.
#[test_case]
fn unmap_answers_0_when_only_one_half_finds_something() {
    let listed = crate::revoke::records_mapping_at;
    let unmap = |slot: u64, va: u64| {
        let mut trap = TrapFrame::for_user_entry(0, 0, [0, 0, 0, 0]);
        invoke(&mut trap, slot, moho_abi::address_space::UNMAP, va, 0, 0)
    };

    let space_region = crate::memory_region::create(16).expect("no space region");
    let name = crate::user::user_address_space_create(space_region).expect("no address space");
    let root = crate::user::user_address_space_root(name).expect("no root");
    let space_slot = sched::grant(crate::capability_object::address_space_capability(
        name,
        crate::capability_object::INTERFACE_RIGHTS,
    ))
    .expect("grant the address space");
    let frame_region = crate::memory_region::create(2).expect("no frame region");
    let (va, next) = (0x40_0000u64, 0x40_0000u64 + page_tables::PAGE_SIZE);
    let mut pages = [0; 2];
    for (page, at) in pages.iter_mut().zip([va, next]) {
        *page = crate::memory_region::retype_page(frame_region)
            .expect("no frame")
            .get();
        crate::user::user_address_space_map(
            name,
            at,
            PhysicalMemoryAddress::new(*page),
            page_tables::Flags::user_data(),
            crate::revoke::PageMapSource::NoCapability,
        )
        .expect("the page maps");
        assert!(
            listed(root, VirtualCpuAddress::new(at)),
            "premise: the map recorded {at:#x}"
        );
    }

    // A page with no record.
    crate::revoke::hold().forget_mapping(
        PhysicalMemoryAddress::new(pages[0]),
        root,
        VirtualCpuAddress::new(va),
    );
    assert!(
        !listed(root, VirtualCpuAddress::new(va)),
        "premise: the record of va is gone"
    );
    assert_eq!(
        unmap(space_slot, va),
        Ok(0),
        "UNMAP refused a page it took out of the tables because the page had no record",
    );
    assert!(
        mmu::translate_at(root, va).is_none(),
        "UNMAP left the page with no record mapped",
    );

    // A record with no page.
    assert!(
        mmu::unmap_user_at(root, VirtualCpuAddress::new(next)).is_some(),
        "premise: the page at next is taken out of the tables",
    );
    assert_eq!(
        unmap(space_slot, next),
        Ok(0),
        "UNMAP refused a record it forgot because the record had no page",
    );
    assert!(
        !listed(root, VirtualCpuAddress::new(next)),
        "UNMAP left the record with no page listed"
    );

    let _ = sched::delete_current_capability(space_slot);
    let _ = sched::reclaim_region(space_region);
    crate::memory_region::destroy(frame_region);
}

/// **A `Reboot` capability answers `WrongObject` for any method but `REBOOT`.** `REBOOT` itself
/// restarts the machine, which a kernel test cannot survive; the refusal is the half of the
/// handler a test can watch, and a handler that answered 0 to everything would also never restart.
#[test_case]
fn a_reboot_capability_refuses_an_unknown_method() {
    let slot = sched::grant(crate::capability_object::reboot_capability(
        crate::capability_object::INTERFACE_RIGHTS,
    ))
    .expect("grant the reboot capability");
    let mut trap = TrapFrame::for_user_entry(0, 0, [0, 0, 0, 0]);
    assert_eq!(
        invoke(&mut trap, slot, moho_abi::reboot::REBOOT + 1, 0, 0, 0),
        Err(Error::WrongObject),
        "a Reboot capability answered a method it does not have",
    );
    let _ = sched::delete_current_capability(slot);
}

/// **`MAP_INTO` answers `OutOfMemory` when the space's region cannot pay for what the map needs.**
/// The space's region is one page, which its root takes, so the first map finds no page for a
/// table or a record. That refusal is the region's budget, not the address, and a caller told
/// `BadPointer` would look for the fault in the wrong place.
#[test_case]
fn map_into_a_space_whose_region_is_spent_is_out_of_memory() {
    let space_region = crate::memory_region::create(1).expect("no space region");
    let name = crate::user::user_address_space_create(space_region).expect("no address space");
    let root = crate::user::user_address_space_root(name).expect("no root");
    let space_slot = sched::grant(crate::capability_object::address_space_capability(
        name,
        crate::capability_object::INTERFACE_RIGHTS,
    ))
    .expect("grant the address space");
    let frame_region = crate::memory_region::create(1).expect("no frame region");
    let page = crate::memory_region::retype_page(frame_region).expect("no frame");
    let frame_slot = sched::grant(crate::capability_object::page_frame_capability(
        page.get(),
        crate::capability_object::INTERFACE_RIGHTS,
    ))
    .expect("grant the frame");

    let va = 0x40_0000u64;
    let mut trap = TrapFrame::for_user_entry(0, 0, [0, 0, 0, 0]);
    assert_eq!(
        invoke(
            &mut trap,
            space_slot,
            moho_abi::address_space::MAP_INTO,
            va,
            moho_abi::address_space::MAP_READ_WRITE,
            frame_slot,
        ),
        Err(Error::OutOfMemory),
        "a map the space's region could not pay for was not refused as OutOfMemory",
    );
    assert!(
        mmu::translate_at(root, va).is_none(),
        "the refused map left a page mapped"
    );

    let _ = sched::delete_current_capability(space_slot);
    let _ = sched::delete_current_capability(frame_slot);
    let _ = sched::reclaim_region(space_region);
    crate::memory_region::destroy(frame_region);
}

/// **A rolled-back run forgets the record of every page it unmapped, not only the first.** A
/// three-page `MAP_INTO` meets a squatter at its third page, so the rollback undoes two. A record
/// it left behind would name the run's second page at an address the space then maps to another
/// page, and revoking the run would unmap that other page through the stale record.
#[test_case]
fn a_rolled_back_run_leaves_no_record_past_its_first_page() {
    let mut trap = TrapFrame::for_user_entry(0, 0, [0, 0, 0, 0]);
    let space_region = crate::memory_region::create(16).expect("no space region");
    let name = crate::user::user_address_space_create(space_region).expect("no address space");
    let root = crate::user::user_address_space_root(name).expect("no root");
    let space_slot = sched::grant(crate::capability_object::address_space_capability(
        name,
        crate::capability_object::INTERFACE_RIGHTS,
    ))
    .expect("grant the address space");

    let frame_region = crate::memory_region::create(8).expect("no frame region");
    let base = crate::memory_region::retype_page(frame_region).expect("retype 0");
    let second = crate::memory_region::retype_page(frame_region).expect("retype 1");
    let third = crate::memory_region::retype_page(frame_region).expect("retype 2");
    assert_eq!(
        (second.get(), third.get()),
        (
            base.get() + page_tables::PAGE_SIZE,
            base.get() + 2 * page_tables::PAGE_SIZE
        ),
        "run must be contiguous"
    );
    let frame_slot = sched::grant(crate::capability_object::page_frame_run_capability(
        base.get(),
        crate::capability_object::page_frame_run_len(3),
        crate::capability_object::INTERFACE_RIGHTS,
    ))
    .expect("grant the run");

    let va = 0x40_0000u64;
    let squatter = crate::memory_region::retype_page(frame_region).expect("retype squatter");
    crate::user::user_address_space_map(
        name,
        va + 2 * page_tables::PAGE_SIZE,
        squatter,
        page_tables::Flags::user_data(),
        crate::revoke::PageMapSource::NoCapability,
    )
    .expect("the squatter maps");
    assert_eq!(
        invoke(
            &mut trap,
            space_slot,
            moho_abi::address_space::MAP_INTO,
            va,
            moho_abi::address_space::MAP_READ_WRITE,
            frame_slot,
        ),
        Err(Error::BadPointer),
        "MAP_INTO over an occupied third page must refuse",
    );
    for k in 0..2 {
        assert!(
            mmu::translate_at(root, va + k * page_tables::PAGE_SIZE).is_none(),
            "the rollback left page {k} of the run mapped",
        );
    }

    // The space maps another page where the run's second page was, then the run is revoked.
    let other = crate::memory_region::retype_page(frame_region).expect("retype other");
    crate::user::user_address_space_map(
        name,
        va + page_tables::PAGE_SIZE,
        other,
        page_tables::Flags::user_data(),
        crate::revoke::PageMapSource::NoCapability,
    )
    .expect("the other page maps");
    crate::revoke::revoke_page_frame_run(base.get(), 3, None).expect("an unchecked revoke refused");
    assert_eq!(
        mmu::translate_at(root, va + page_tables::PAGE_SIZE).map(|(phys, _)| phys),
        Some(other),
        "revoking the run unmapped another page through a record the rollback left behind",
    );

    let _ = sched::delete_current_capability(space_slot);
    let _ = sched::delete_current_capability(frame_slot);
    let _ = sched::reclaim_region(space_region);
    crate::memory_region::destroy(frame_region);
}

/// **`PageFrame::MAP` checks the run's last page as well as its first.** A two-page run starting
/// at the last page of the user half ends in the kernel half; the first page alone is a user
/// address, so a check that refused only when both ends were outside would let the run through.
/// The memory region slot is empty on purpose: the refusal must come before it is read, and a
/// run that slipped past the check stops there, with `NoSuchSlot`, before anything is mapped.
#[test_case]
fn page_frame_map_refuses_a_run_that_ends_past_the_user_half() {
    use page_tables::PageFormat;
    let mut trap = TrapFrame::for_user_entry(0, 0, [0, 0, 0, 0]);
    let frame_region = crate::memory_region::create(2).expect("no frame region");
    let base = crate::memory_region::retype_page(frame_region).expect("retype 0");
    let second = crate::memory_region::retype_page(frame_region).expect("retype 1");
    assert_eq!(
        second.get(),
        base.get() + page_tables::PAGE_SIZE,
        "run must be contiguous"
    );
    let frame_slot = sched::grant(crate::capability_object::page_frame_run_capability(
        base.get(),
        crate::capability_object::page_frame_run_len(2),
        crate::capability_object::INTERFACE_RIGHTS,
    ))
    .expect("grant the run");

    let last_user_page = <mmu::Format as PageFormat>::LOW_HALF_MAPPING_END - page_tables::PAGE_SIZE;
    assert_eq!(
        invoke(
            &mut trap,
            frame_slot,
            moho_abi::page_frame::MAP,
            last_user_page,
            0,
            u64::MAX,
        ),
        Err(Error::BadPointer),
        "a run whose last page is past the mappable end of the user half must be refused as a bad pointer",
    );

    let _ = sched::delete_current_capability(frame_slot);
    crate::memory_region::destroy(frame_region);
}

/// **The method table holds every method `moho_abi` defines and nothing else** (decision 1128 step
/// 10): exactly 45 numbers in `0..=0xFFFF` have a definition, the ones the interface names among
/// them, and a number with any bit above 15 has none, so a stray high bit in word 1 cannot alias a
/// real method.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/1128-step-10-numbers-and-refusals.
#[test_case]
fn the_method_table_defines_exactly_the_interfaces_methods() {
    let defined = (0..=0xFFFFu64)
        .filter(|&m| arguments::method_definition(m).is_some())
        .count();
    assert_eq!(
        defined, 46,
        "the table does not hold exactly the 46 methods moho_abi defines"
    );
    for method in [
        moho_abi::rendezvous::SEND,
        moho_abi::rendezvous::SURVEY,
        moho_abi::memory_region::USAGE,
        moho_abi::memory_region::DESTROY_SUBTREE,
        moho_abi::address_space::UNMAP,
        moho_abi::reboot::REBOOT,
    ] {
        assert!(
            arguments::method_definition(method).is_some(),
            "method {method:#06x} has no definition"
        );
    }
    for method in [
        0u64,
        0x00FF,
        moho_abi::rendezvous::SEND | 1 << 16,
        moho_abi::rendezvous::SEND | 1 << 63,
        u64::MAX,
    ] {
        assert!(
            arguments::method_definition(method).is_none(),
            "undefined method {method:#x} has a definition"
        );
    }
}

/// **The inline half of the check never admits what the whole check refuses**: for every method
/// number in `0..=0xFFFF` and a few word patterns, and one bit at a time in every subset of the
/// words for each of the 128 numbers the table has room for, [`arguments::plainly_admitted`] passes
/// a call only when its definition admits it; and the IPC round trip's methods pass it, so the
/// out-of-line half is never on that path.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/1128-step-10-numbers-and-refusals.
#[test_case]
fn the_inline_check_agrees_with_the_whole_check() {
    let patterns = [[0u64; 4], [u64::MAX, 0, 0, 0], [0, 0, 0, 1], [1, 1, 1, 0]];
    let mut plain = 0;
    for method in (0..=0xFFFFu64).chain([1 << 16, 1 << 63, u64::MAX]) {
        let definition = arguments::method_definition(method);
        for words in patterns {
            let fast = arguments::plainly_admitted(method, words);
            let whole = definition.is_some_and(|d| d.admits(words));
            assert!(
                !fast || whole,
                "method {method:#x} passed inline with words the interface refuses"
            );
            plain += usize::from(fast);
        }
    }
    // Every set of words holding one bit, the same in each, for every number the table has room
    // for: a stray bit in one word alone, and stray bits that would cancel if the words were
    // combined by anything but `or`.
    for method in (0..0x10u64).flat_map(|kind| (0..8).map(move |index| kind << 8 | index)) {
        let definition = arguments::method_definition(method);
        for bit in 0..64 {
            for held in 1..16u32 {
                let words = core::array::from_fn(|k| u64::from(held >> k & 1) << bit);
                let whole = definition.is_some_and(|d| d.admits(words));
                assert!(
                    whole || !arguments::plainly_admitted(method, words),
                    "method {method:#x} passed inline with {words:x?}, which the interface refuses"
                );
            }
        }
    }
    for method in [
        moho_abi::rendezvous::SEND,
        moho_abi::rendezvous::RECEIVE,
        moho_abi::rendezvous::CALL,
        moho_abi::rendezvous::RECEIVE_CAPABILITY,
        moho_abi::reply::REPLY,
    ] {
        assert!(
            arguments::plainly_admitted(method, [0; 4]),
            "method {method:#06x}, on the IPC round trip, is not decided inline"
        );
    }
    assert!(plain >= 5);
}

/// **The words a definition refuses are the ones the death message names**: a bit in `SEND`'s
/// word 5, which it does not define, is wrong word 5; an unlisted `SURVEY` record in word 3 is
/// wrong word 3; and the packed `w3` puts the method, the system call and that mask where
/// `moho_abi::fault::EVENT_ARGUMENT` says.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/1128-step-10-numbers-and-refusals.
#[test_case]
fn a_refused_word_is_named_in_the_argument_message() {
    let send = arguments::method_definition(moho_abi::rendezvous::SEND).expect("SEND defined");
    assert!(
        send.admits([u64::MAX, u64::MAX, u64::MAX, 0]),
        "SEND refused its defined bits"
    );
    assert!(!send.admits([0, 0, 0, 1]), "SEND admitted a bit in word 5");
    assert_eq!(arguments::wrong_method_words(send, [0, 0, 0, 1]), 1 << 5);

    let survey =
        arguments::method_definition(moho_abi::rendezvous::SURVEY).expect("SURVEY defined");
    let unlisted = u64::MAX;
    assert!(
        !survey.admits([0, unlisted, 0, 0]),
        "SURVEY admitted an unlisted record"
    );
    assert_ne!(
        arguments::wrong_method_words(survey, [0, unlisted, 0, 0]) & 1 << 3,
        0
    );
    assert!(
        survey.admits([0, moho_abi::survey::record::STATE, 0, 0]),
        "SURVEY refused a listed record"
    );

    use moho_abi::fault::{ARGUMENT_SYSTEM_CALL_SHIFT, ARGUMENT_WORDS_SHIFT};
    assert_eq!(
        arguments::packed(
            moho_abi::SYSTEM_CALL_INVOKE,
            moho_abi::rendezvous::SEND,
            1 << 5
        ),
        moho_abi::rendezvous::SEND
            | moho_abi::SYSTEM_CALL_INVOKE << ARGUMENT_SYSTEM_CALL_SHIFT
            | (1 << 5) << ARGUMENT_WORDS_SHIFT
    );
    assert!(arguments::system_call_bits(moho_abi::SYSTEM_CALL_EXIT).is_some());
    assert!(
        arguments::system_call_bits(0xFF).is_none(),
        "an undefined system call has bits"
    );
}
