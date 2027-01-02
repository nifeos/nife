//! **The loader**: build a child from an ELF image and an endowment, into an address space and a
//! thread made from the caller's budget.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.

use supervision_contract::{
    CHILD_STACK_VA, CHILDS_OWN_PROCESS, CHILDS_OWN_SPACE, CHILDS_OWN_THREAD, Child, ChildEndowment,
};
use user_mode_runtime::{
    address_space_layout_into, capability_delete, invoke, thread_control_block_capability_insert,
    thread_control_block_configure,
};

use crate::memory_regions::{retype_into_kernel_object_from, retype_into_page_frame_from};
use crate::scratch_window::{PAGE, PAGE_BYTES, give_up_own_page, map_scratch};

/// Name: provisional, minted 2026-10-29 (UTC) by lane `milestone/607-item-3-contracts-drop-the-runtime`; it moved here from
/// `supervision_contract` with the split, and calef names it.
/// Build a child from `elf` and configure it, ready for [`start_child`](crate::start_child). The whole job in one call,
/// which is what every caller but the hot-swap operator wants.
///
/// `own_ut` pays for **our** scratch mappings (they are ours, and a child's region must not have our
/// page tables freed under it when the child is reaped). `build_ut` is what the child itself is made
/// of: its address space, frames, stack, and TCB. Passing a per-child region as `build_ut` is what
/// makes a single `DESTROY` reap the whole instance.
///
/// **`build_ut` must be budget the caller owns** (DECISIONS §303 (the retention declaration says
/// nothing about the region)): a region it created, a `SPLIT` child of its own region, or a root
/// handed to it as its whole budget. Building from a retained, delegated region is forbidden,
/// because the reap of §40 (a supervisor's death is its subtree's death) holds only when a child is
/// built from its supervisor's own region. Nothing enforces this yet: the kernel check that
/// compares `build_ut`'s recorded parent with a presented owning region is the work of milestone 356
/// (retention declares the thread capability and says nothing about the region).
///
/// # Examples
///
/// ```no_run
/// # use supervision_contract::{ChildEndowment, Retention};
/// # use process_builder::{build_child, start_child};
/// # fn demo(own: u64, per_child: u64, elf: &static_elf::Elf) -> Result<(), ()> {
/// let endow = ChildEndowment { fault: Some(7), ..ChildEndowment::new(Retention::Nothing) };
///
/// // `own` pays for OUR scratch mappings; `per_child` is what the child is made of. Passing a
/// // per-child region as the second argument is what makes a single `DESTROY` reap the whole
/// // instance, and passing our own would free our page tables under the child.
/// let child = build_child(own, per_child, elf, &endow)?;
/// start_child(child, 0, 0, 0); // and the tcb capability goes back here, as declared
/// # Ok(())
/// # }
/// ```
pub fn build_child(
    own_ut: u64,
    build_ut: u64,
    elf: &static_elf::Elf,
    endow: &ChildEndowment,
) -> Result<Child, ()> {
    let (child, aspace) = build_child_space(own_ut, build_ut, elf, endow)?;
    configure(build_ut, child, aspace, elf.entry(), endow)
}

/// The `CONFIGURE` that ends [`build_child`] and [`finish_child`]: as a process when the endowment
/// places the child's own process, plainly otherwise. [`configure_child`] consumes the address
/// space through `CONFIGURE` when it succeeds; the process path deletes the space after the join.
/// On `Err` the TCB and the address space are deleted.
fn configure(
    build_memory_region: u64,
    child: Child,
    address_space: u64,
    entry: u64,
    endow: &ChildEndowment,
) -> Result<Child, ()> {
    let process = endow
        .placed
        .iter()
        .find(|&&(_, ours, _)| ours == CHILDS_OWN_PROCESS);
    let configured = match process {
        None => configure_child(child.tcb, address_space, entry),
        Some(&(slot, _, rights)) => configure_child_as_process(
            build_memory_region,
            child.tcb,
            address_space,
            entry,
            slot,
            rights,
        ),
    };
    if configured.is_err() {
        capability_delete(child.tcb);
        capability_delete(address_space);
        return Err(());
    }
    Ok(child)
}

/// Name: provisional, minted 2026-10-29 (UTC) by lane `milestone/607-item-3-contracts-drop-the-runtime`; it moved here from
/// `supervision_contract` with the split, and calef names it.
/// Everything [`build_child`] does **except** the final `CONFIGURE`: lay each segment W^X at the VA
/// it names, map a stack, copy the blobs in, map `maps`, retype a TCB, insert the endowment.
/// Returns `(child, address space)`, both still held by us; the [`Child`] carries the retention.
///
/// Split out for milestone 23 (a capability-routed component OS with live replacement)'s live
/// replacement (DECISIONS §41 (the endpoint is the broker)), which maps a device in before
/// `CONFIGURE` consumes the address space (`nifeos/record:notes/live-replacement.md`). A failure gives back every
/// capability slot it took (milestone 757 (a test kernel fails a process on its Nth retype),
/// provisional); the memory is the caller's, given back by destroying `build_ut`.
pub fn build_child_space(
    own_ut: u64,
    build_ut: u64,
    elf: &static_elf::Elf,
    endow: &ChildEndowment,
) -> Result<(Child, u64), ()> {
    // The map's image band, checked before anything is retyped, the same check `kernel::user::load`
    // makes. This loader has no channel for the reason (every refusal is `Err(())`, see BUGS above),
    // so a too-large image still reads as "could not build"; what the check buys is that it fails
    // here, cleanly, rather than half-built at the first stack page it would have collided with.
    let (mut lo, mut hi) = (u64::MAX, 0);
    for seg in elf.segments() {
        let pages = seg.page_range(PAGE_BYTES);
        lo = lo.min(pages.start);
        hi = hi.max(pages.end);
    }
    if moho_abi::layout::check_image(
        memory_address_kinds::VirtualCpuAddress::new(lo),
        memory_address_kinds::VirtualCpuAddress::new(hi),
    )
    .is_err()
        || endow.stack_pages > moho_abi::layout::MAXIMUM_STACK_PAGES
    {
        return Err(());
    }

    let aspace = retype_into_kernel_object_from(build_ut, moho_abi::object_type::ADDRESS_SPACE)?;
    match lay_out_child(own_ut, build_ut, elf, endow, aspace) {
        Ok(tcb) => Ok((
            Child {
                tcb,
                retention: endow.retention,
            },
            aspace,
        )),
        Err(()) => {
            capability_delete(aspace);
            Err(())
        }
    }
}

/// [`build_child_space`] after the address space exists: the segments, then [`lay_out_rest`].
/// Returns the TCB's slot. On `Err` it holds nothing it made; the address space is its caller's to
/// delete.
fn lay_out_child(
    own_ut: u64,
    build_ut: u64,
    elf: &static_elf::Elf,
    endow: &ChildEndowment,
    aspace: u64,
) -> Result<u64, ()> {
    for seg in elf.segments() {
        let mode = if seg.is_executable() {
            moho_abi::address_space::MAP_CODE
        } else if seg.is_writable() {
            moho_abi::address_space::MAP_READ_WRITE
        } else {
            moho_abi::address_space::MAP_READ_ONLY
        };
        let pages = seg.page_range(PAGE_BYTES);
        let mut va = pages.start;
        while va < pages.end {
            let file_lo = seg.virtual_address();
            let file_hi = seg.virtual_address() + seg.data().len() as u64;
            let lo = va.max(file_lo);
            let hi = (va + PAGE).min(file_hi);
            let src = if lo < hi {
                Some((
                    (lo - va) as usize,
                    &seg.data()[(lo - file_lo) as usize..(hi - file_lo) as usize],
                ))
            } else {
                None
            };
            fill_and_map(own_ut, build_ut, aspace, va, mode, copy_in(src))?;
            va += PAGE;
        }
    }
    lay_out_rest(own_ut, build_ut, endow, aspace)
}

/// Name: provisional, minted 2026-12-09 (UTC) by lane/spawn-image-ceiling.
/// **The mapping mode a loadable segment's pages get from its `p_flags`**: code for an executable
/// segment, read/write for a writable one, read-only otherwise. W^X, as [`build_child`] lays them.
pub fn segment_mode(flags: u32) -> u64 {
    if flags & static_elf::EXECUTABLE != 0 {
        moho_abi::address_space::MAP_CODE
    } else if flags & static_elf::WRITABLE != 0 {
        moho_abi::address_space::MAP_READ_WRITE
    } else {
        moho_abi::address_space::MAP_READ_ONLY
    }
}

/// Name: provisional, minted 2026-12-09 (UTC) by lane/spawn-image-ceiling.
/// **Lay one page of a child that a caller builds page by page**: retype a page from `build_memory_region`,
/// zero it, hand it to `fill` through this builder's scratch window, and map it into `address_space` at
/// `virtual_address` with `mode`. What a loader that copies an image straight from its sender's pages into the
/// child uses (the image-bound ruling of 2026-12-09 UTC: one copy), with [`finish_child`] after
/// the last segment page. `own_memory_region` pays for the scratch mapping, as in [`build_child`].
///
/// # Errors
///
/// `Err` when `build_memory_region` has no page left, the page will not map, or `fill` refuses; the page is
/// then not in the child.
pub fn fill_child_page(
    own_memory_region: u64,
    build_memory_region: u64,
    address_space: u64,
    virtual_address: u64,
    mode: u64,
    fill: impl FnOnce(&mut [u8]) -> Result<(), ()>,
) -> Result<(), ()> {
    fill_and_map(
        own_memory_region,
        build_memory_region,
        address_space,
        virtual_address,
        mode,
        fill,
    )
}

/// Name: provisional, minted 2026-12-09 (UTC) by lane/spawn-image-ceiling.
/// **Finish a child whose segments a caller laid with [`fill_child_page`]**: everything
/// [`build_child`] does after the segments (the stack, the startup page, the blobs, the maps, the
/// TCB and its endowment) and then the `CONFIGURE` at `entry`. On success `address_space` is
/// consumed, as [`configure_child`] consumes it, or deleted after the join when the child is a
/// process; on `Err` it is deleted here, with everything else this call made, and the memory is
/// the caller's, given back by destroying `build_memory_region`.
///
/// # Errors
///
/// `Err` for a stack larger than `moho_abi::layout::MAXIMUM_STACK_PAGES` and every refusal
/// [`build_child`] has after its segments.
pub fn finish_child(
    own_memory_region: u64,
    build_memory_region: u64,
    address_space: u64,
    entry: u64,
    endow: &ChildEndowment,
) -> Result<Child, ()> {
    if endow.stack_pages > moho_abi::layout::MAXIMUM_STACK_PAGES {
        capability_delete(address_space);
        return Err(());
    }
    let Ok(thread) = lay_out_rest(own_memory_region, build_memory_region, endow, address_space)
    else {
        capability_delete(address_space);
        return Err(());
    };
    configure(
        build_memory_region,
        Child {
            tcb: thread,
            retention: endow.retention,
        },
        address_space,
        entry,
        endow,
    )
}

/// The stack, the startup page, the timebase page, the blobs, the maps, then the TCB and its
/// endowment: [`lay_out_child`] after the segments. Returns the TCB's slot; on `Err` it holds
/// nothing it made, and the address space is its caller's to delete.
fn lay_out_rest(
    own_memory_region: u64,
    build_memory_region: u64,
    endow: &ChildEndowment,
    address_space: u64,
) -> Result<u64, ()> {
    for k in 0..endow.stack_pages {
        let stack_frame = retype_into_page_frame_from(build_memory_region)?;
        let virtual_address = CHILD_STACK_VA - k * PAGE;
        if address_space_layout_into(
            address_space,
            virtual_address,
            stack_frame,
            moho_abi::address_space::MAP_READ_WRITE,
        ) != 0
        {
            capability_delete(stack_frame);
            return Err(());
        }
        capability_delete(stack_frame);
    }

    // The startup page: read-only to the child, written here with the windows the endowment lists,
    // so the child reads where its windows sit and compiles no address in
    // (`startup_page_contract`). Every child gets one, empty or not, as the kernel's loader does.
    fill_and_map(
        own_memory_region,
        build_memory_region,
        address_space,
        startup_page_contract::PAGE_VIRTUAL_ADDRESS,
        moho_abi::address_space::MAP_READ_ONLY,
        |page| startup_page_contract::write(page, endow.windows).map_err(|_| ()),
    )?;

    // The timebase page: the builder's own rate, written into a fresh page from `build_memory_region`, so
    // every child of this, the only userspace loader, inherits it. A builder that does not know
    // the rate writes a zeroed page and the child refuses (calef, 2026-09-21: only accurate
    // numbers). See `nifeos/record:notes/progenitor-and-loading.md`.
    #[cfg(any(target_arch = "x86_64", target_arch = "riscv64"))]
    {
        let page = user_mode_runtime::counter_hertz_checked()
            .and_then(|hertz| moho_abi::counter_frequency::build_page(hertz).ok());
        fill_and_map(
            own_memory_region,
            build_memory_region,
            address_space,
            moho_abi::counter_frequency::PAGE_VIRTUAL_ADDRESS.get(),
            moho_abi::address_space::MAP_READ_ONLY,
            copy_in(page.as_ref().map(|bytes| (0usize, &bytes[..]))),
        )?;
    }

    // The blobs: fresh read-only pages carrying bytes we chose. Read-only because a program image
    // is data the child reads, and a child that could rewrite the image it was handed could hand a
    // different one on.
    for &(base, bytes) in endow.blobs {
        let mut off = 0usize;
        while off < bytes.len() {
            let n = core::cmp::min(PAGE as usize, bytes.len() - off);
            fill_and_map(
                own_memory_region,
                build_memory_region,
                address_space,
                base + off as u64,
                moho_abi::address_space::MAP_READ_ONLY,
                copy_in(Some((0, &bytes[off..off + n]))),
            )?;
            off += n;
        }
    }

    for &(virtual_address, our_slot, mode) in endow.maps {
        if address_space_layout_into(address_space, virtual_address, our_slot, mode) != 0 {
            return Err(());
        }
    }

    let thread = retype_into_kernel_object_from(
        build_memory_region,
        moho_abi::object_type::THREAD_CONTROL_BLOCK,
    )?;
    if endow_child(thread, endow, address_space).is_err() {
        capability_delete(thread);
        return Err(());
    }
    Ok(thread)
}

/// Insert the endowment's capabilities into the embryo `tcb`: [`ChildEndowment::capabilities`] first-free,
/// then the placed ones (one of which may be the child's own address space, [`CHILDS_OWN_SPACE`]),
/// then the fault endpoint in its reserved slot.
fn endow_child(tcb: u64, endow: &ChildEndowment, aspace: u64) -> Result<(), ()> {
    for &(our_slot, rights) in endow.capabilities {
        if thread_control_block_capability_insert(tcb, our_slot, rights, 0) < 0 {
            return Err(());
        }
    }
    for &(child_slot, our_slot, rights) in endow.placed {
        let source = if our_slot == CHILDS_OWN_SPACE {
            // `WRITE` to shape it, or `READ` alone for the address waits a `std` program's locks make
            // on it (milestone 812); never `GRANT`.
            if rights != moho_abi::rights::WRITE && rights != moho_abi::rights::READ {
                return Err(());
            }
            aspace
        } else if our_slot == CHILDS_OWN_THREAD {
            if rights != moho_abi::rights::WRITE {
                return Err(());
            }
            tcb
        } else if our_slot == CHILDS_OWN_PROCESS {
            continue; // placed once the process exists, by `configure_child_as_process`
        } else {
            our_slot
        };
        // `target = n` lands the capability in slot `n - 1`; 0 would mean "first free", which is the
        // behaviour this call exists to avoid.
        if thread_control_block_capability_insert(tcb, source, rights, child_slot + 1) < 0 {
            return Err(());
        }
    }
    if let Some(fault) = endow.fault {
        // The spawn-slot convention: target slot `n + 1` means "slot n", so the supervision endpoint
        // lands in the reserved last slot rather than wherever first-free fell.
        let target = moho_abi::fault::FAULT_RENDEZVOUS_SLOT + 1;
        if thread_control_block_capability_insert(tcb, fault, moho_abi::rights::READ, target) < 0 {
            return Err(());
        }
    }
    Ok(())
}

/// **[`configure_child`] for a child that is a process** (milestone 812): the process is made in
/// `build_ut` around `aspace`; the retype keeps the space capability with the builder, and the
/// builder deletes it once the child has joined the process. The process's capability goes to the
/// child at `slot` with `rights` (exactly `BIND`), and the child joins it. The builder keeps no
/// capability to the process.
fn configure_child_as_process(
    build_ut: u64,
    tcb: u64,
    aspace: u64,
    entry: u64,
    slot: u64,
    rights: u64,
) -> Result<(), ()> {
    if rights != moho_abi::rights::BIND {
        return Err(());
    }
    // SAFETY: `invoke` is the system call; the kernel validates the region, the object_type and the
    // address space before it builds anything. Raw because a process takes the space as its second
    // argument, which `retype_into_kernel_object` does not pass.
    let process = unsafe {
        invoke(
            build_ut,
            moho_abi::memory_region::RETYPE_OBJECT,
            moho_abi::object_type::PROCESS,
            aspace,
            0,
        )
    };
    if process < 0 {
        return Err(());
    }
    let process = process as u64;
    let joined = thread_control_block_capability_insert(tcb, process, rights, slot + 1) >= 0
        && thread_control_block_configure(tcb, entry, CHILD_STACK_VA + PAGE, process) >= 0;
    capability_delete(process);
    if joined {
        capability_delete(aspace);
    }
    if joined { Ok(()) } else { Err(()) }
}

/// Name: provisional, minted 2026-10-29 (UTC) by lane `milestone/607-item-3-contracts-drop-the-runtime`; it moved here from
/// `supervision_contract` with the split, and calef names it.
/// Bind the address space and set the entry point: the last step before [`start_child`](crate::start_child). The `aspace`
/// capability is **consumed** by the kernel here, so this is the moment after which the builder can
/// no longer shape the child's memory.
pub fn configure_child(tcb: u64, aspace: u64, entry: u64) -> Result<(), ()> {
    if thread_control_block_configure(tcb, entry, CHILD_STACK_VA + PAGE, aspace) < 0 {
        // A negative answer is a refusal. Since milestone 812 (`std::thread::spawn` runs real
        // threads in one address space) a success answers the child's current-CPU page address
        // rather than zero.
        return Err(());
    }
    Ok(())
}

/// Retype one page out of `build_ut`, fill it through our own scratch window, and map it into
/// `aspace` at `va`. The one place a page's contents are written, so segments, blobs and the startup
/// page cannot drift apart. `fill` gets the page zeroed; its `Err` leaves the child without the
/// page and fails the build.
fn fill_and_map(
    own_ut: u64,
    build_ut: u64,
    aspace: u64,
    va: u64,
    mode: u64,
    fill: impl FnOnce(&mut [u8]) -> Result<(), ()>,
) -> Result<(), ()> {
    let frame = retype_into_page_frame_from(build_ut)?;
    let Ok(scratch) = map_scratch(frame, true, own_ut) else {
        capability_delete(frame);
        return Err(());
    };
    // SAFETY: `scratch` is a page we just mapped read/write in our own address space.
    let dst = unsafe { core::slice::from_raw_parts_mut(scratch as *mut u8, PAGE as usize) };
    dst.fill(0);
    let filled = fill(dst);
    let mapped = filled.is_ok() && address_space_layout_into(aspace, va, frame, mode) == 0;
    capability_delete(frame);
    // The page is written and in the child (or the build failed): either way this builder is done
    // with its own window onto it. Given up here, one page at a time, rather than after the child
    // is built, so the window is never wider than the page being filled.
    give_up_own_page(scratch);
    if mapped { Ok(()) } else { Err(()) }
}

/// **A fill for [`fill_and_map`] that copies `bytes` in at `at`**, or leaves the zeroed page alone
/// for `None`: what a segment's page and a blob's page hold.
fn copy_in(content: Option<(usize, &[u8])>) -> impl FnOnce(&mut [u8]) -> Result<(), ()> {
    move |page| {
        if let Some((at, bytes)) = content {
            page[at..at + bytes.len()].copy_from_slice(bytes);
        }
        Ok(())
    }
}
