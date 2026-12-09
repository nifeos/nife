//! **The construction sub-server: process building, and nothing else** (milestone 22 phase B.2).
//!
//! It holds one untyped budget (spend-only unless its plan entry lends each instance its own region,
//! so it may spend memory but lend it only to the instances it builds), a request channel, its
//! tree's plan and one program image `root_supervisor` copied into its address space, the
//! capabilities its parent passed for that program, and no initial ramdisk, so it can build only
//! that image, endowed as the plan says. It holds the passed capabilities for its life, so a rebuilt
//! instance is endowed as the first was and nobody hands them in again (fork 5 of milestone 811
//! (the boot services leave the kernel), ruled 2026-11-29 UTC); an instance holds a page frame's
//! window, never its name. Each instance gets its own region split off the budget, so one corpse
//! cannot pin another's memory, and our region capability is deleted once the child starts (§32).
//! The supervisor's reap returns the pages LIFO (the return-of-pages of §16 (object revocation)),
//! so a restart loop is not a leak. It reads no fault message, holds no policy and answers requests
//! in arrival order. See nifeos/record:notes/trusted-init/supervision-tree.md.
//!
//! Name: ratified 2026-07-30 (calef, DECISIONS §39), among the names recorded there as always
//! right.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68's ratchet tracks
// (DECISIONS §107): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

// Each binary in the tree compiles the shared module but uses a different slice of it (the sub-server
// builds nothing, the supervisor holds no memory), so the unused halves are expected, not dead. This
// is the one shape where a blanket allow is the honest one: no single binary uses all of it (§38).
use supervision_contract::tree_plan::{
    GRANTS_MAXIMUM, IMAGES_VIRTUAL_ADDRESS, MAPS_MAXIMUM, OWN_ADDRESS_SPACE_SLOT, PLAN_BYTES,
    PLAN_VIRTUAL_ADDRESS, SUB_SERVER_PASSED_SLOT, Source, Supervised, TreePlan, WindowKind,
};
use supervision_contract::{ChildEndowment, REP_BUILT, REP_FAILED, REQ_BUILD, Retention};
use user_mode_runtime::{
    badge, capability_delete, notification_bind, receive, retype_into_kernel_object, send,
};

/// The capabilities `root_supervisor` endowed us with, in order.
const REQ: u64 = 0; // READ: build/reap requests arrive here
const REP: u64 = 1; // WRITE: answers go back here
const BUDGET: u64 = 2; // WRITE: the memory every instance is made of
const REPORT: u64 = 3; // WRITE|GRANT: so each instance can report for itself
const CHILDFAULT: u64 = 4; // READ|GRANT: so each instance is born supervised
// From SUB_SERVER_PASSED_SLOT on: the capabilities passed for our program, in the plan's order.
// OWN_ADDRESS_SPACE_SLOT, WRITE, only when our program has a reset: our own address space.

user_mode_runtime::program_entry!(start);

/// `index` is our program's place in the plan `root_supervisor` copied in at
/// `PLAN_VIRTUAL_ADDRESS`; its image is at `IMAGES_VIRTUAL_ADDRESS`.
fn start(index: u64, _a1: u64, _a2: u64) -> ! {
    // SAFETY: root_supervisor copied the plan page in at PLAN_VIRTUAL_ADDRESS, read-only, for our
    // life.
    let page =
        unsafe { core::slice::from_raw_parts(PLAN_VIRTUAL_ADDRESS as *const u8, PLAN_BYTES) };
    let Some(program) =
        TreePlan::decode(page).and_then(|plan| plan.supervised().get(index as usize).copied())
    else {
        process_builder::fail()
    };
    // SAFETY: root_supervisor copied the program's image in at IMAGES_VIRTUAL_ADDRESS, read-only,
    // for our life, `image_size_bytes` long.
    let image = unsafe {
        core::slice::from_raw_parts(
            IMAGES_VIRTUAL_ADDRESS as *const u8,
            program.image_size_bytes as usize,
        )
    };
    let Ok(elf) = static_elf::Elf::parse(image) else {
        process_builder::fail()
    };
    // Our scratch window's tables are retyped from what we build with as our own. Split off first,
    // they sit below every instance, so each instance is the budget's topmost child and its reap
    // returns all of its pages (§16's return is LIFO). Retyped from the budget itself, they would
    // land above the first instance and strand its pages when it is reaped.
    let Ok(scratch) = process_builder::memory_region_split(
        BUDGET,
        program.budget_pages.saturating_sub(program.instance_pages),
    ) else {
        process_builder::fail()
    };

    loop {
        let (operation, attempt, label) = receive(REQ);
        match operation {
            REQ_BUILD => {
                let ok = build((&elf, scratch), &program, attempt, label);
                send(REP, if ok { REP_BUILT } else { REP_FAILED }, 0, 0);
            }
            _ => {
                send(REP, REP_FAILED, 0, 0);
            }
        }
    }
}

/// Build one instance in its own region, endowed as the plan says and with its supervision
/// endpoint, started with the plan's first arguments when `attempt` is zero and its restart
/// arguments otherwise; `false` on any refusal.
///
/// A program with a [`Source::BoundNotification`] grant gets a fresh notification made in the
/// instance's region and bound to its thread before the thread starts: `start_child` consumes the
/// [`supervision_contract::Child`] and deletes our thread capability, so no binding can follow it.
/// We delete our copy of the notification too, so a rebuild makes another and nothing of the old
/// instance outlives its reap.
///
/// `label` is stamped on a badged copy of our supervision endpoint that goes in the child's fault
/// slot, so the kernel hands it back with the child's death message, and the child, started with
/// nothing but its arguments, can neither learn it nor lie about it (DECISIONS §148 (resolves by
/// asking the kernel) as amended 2026-10-04). We keep nothing afterwards: the TCB capability is not the
/// thread, and the region capability is not the reap (§32 (a supervisor may collect a corpse
/// without being able to build one)). See nifeos/record:notes/trusted-init/supervision-tree.md.
fn build(
    (elf, scratch): (&static_elf::Elf, u64),
    program: &Supervised,
    attempt: u64,
    label: u64,
) -> bool {
    let labelled = badge(CHILDFAULT, label);
    if labelled < 0 {
        return false; // a zero label, which BADGE refuses, or a full capability table
    }
    let labelled = labelled as u64;
    let built = build_labelled((elf, scratch), program, attempt, labelled);
    capability_delete(labelled);
    built
}

/// [`build`] with the labelled supervision capability already minted in slot `fault`.
fn build_labelled(
    (elf, scratch): (&static_elf::Elf, u64),
    program: &Supervised,
    attempt: u64,
    fault: u64,
) -> bool {
    if !device_is_quiet(program) {
        return false;
    }
    let Ok(region) = process_builder::memory_region_split(BUDGET, program.instance_pages) else {
        return false;
    };
    // Each badged grant is a copy minted for this instance, deleted once it is built or refused,
    // and so is our copy of its bound notification.
    let mut badged = [None; GRANTS_MAXIMUM];
    let built = match bound_notification(program, region) {
        Ok(notification) => {
            let built = build_in_region(
                (elf, scratch),
                program,
                (attempt, fault, region, notification),
                &mut badged,
            );
            if let Some(notification) = notification {
                capability_delete(notification);
            }
            built
        }
        Err(()) => false,
    };
    for slot in badged.into_iter().flatten() {
        capability_delete(slot);
    }
    if built {
        capability_delete(region);
    }
    built
}

/// A fresh notification in `region` for a program with a [`Source::BoundNotification`] grant, or
/// `None` for any other program; `Err` when `region` cannot hold one.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/ext4-commit-wakeup-notification.
fn bound_notification(program: &Supervised, region: u64) -> Result<Option<u64>, ()> {
    if !program
        .grants()
        .iter()
        .any(|g| g.source == Source::BoundNotification)
    {
        return Ok(None);
    }
    let made = retype_into_kernel_object(region, moho_abi::object_type::NOTIFICATION);
    if made < 0 {
        Err(())
    } else {
        Ok(Some(made as u64))
    }
}

/// Reset the device a program with a [`Supervised::reset`] drives; `true` at once for any other
/// program.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
fn device_is_quiet(program: &Supervised) -> bool {
    let Some(reset) = program.reset else {
        return true;
    };
    // `TreePlan::decode` refuses a reset whose register run no map lists.
    let Some(register_pages) = program.reset_register_pages() else {
        return false;
    };
    let passed = |n: u8| SUB_SERVER_PASSED_SLOT + u64::from(n);
    process_builder::device_reset::reset(&process_builder::device_reset::DirectDevice {
        own_space: OWN_ADDRESS_SPACE_SLOT,
        interrupt: passed(reset.interrupt),
        registers: passed(reset.registers),
        register_pages,
        direct_memory_access: passed(reset.direct_memory_access),
        record: passed(reset.record),
    })
    .is_ok()
}

/// The build itself, in `region`, keeping in `badged` each badged copy it minted, and binding
/// `notification`, made in `region` for a [`Source::BoundNotification`] grant, to the instance's
/// thread before it starts.
fn build_in_region(
    (elf, scratch): (&static_elf::Elf, u64),
    program: &Supervised,
    (attempt, fault, region, notification): (u64, u64, u64, Option<u64>),
    badged: &mut [Option<u64>; GRANTS_MAXIMUM],
) -> bool {
    let mut capabilities = [(0u64, 0u64); GRANTS_MAXIMUM];
    for ((c, g), copy) in capabilities
        .iter_mut()
        .zip(program.grants())
        .zip(badged.iter_mut())
    {
        let slot = match g.source {
            Source::Passed(n) => SUB_SERVER_PASSED_SLOT + u64::from(n),
            Source::Report => REPORT,
            Source::OwnRegion => region,
            Source::BoundNotification => match notification {
                Some(notification) => notification,
                None => return false,
            },
            // `TreePlan::decode` refuses a used grant of nothing.
            Source::Nothing => return false,
        };
        let slot = if g.badge == 0 {
            slot
        } else {
            let minted = badge(slot, g.badge);
            if minted < 0 {
                return false;
            }
            *copy = Some(minted as u64);
            minted as u64
        };
        *c = (slot, g.rights);
    }
    let mut windows = [startup_page_contract::Window {
        kind: WindowKind(0),
        virtual_address: 0,
        pages: 0,
    }; MAPS_MAXIMUM];
    let mut listed = 0;
    for map in program.maps().iter().filter(|m| m.pages != 0) {
        windows[listed] = startup_page_contract::Window {
            kind: map.kind,
            virtual_address: map.virtual_address,
            pages: map.pages,
        };
        listed += 1;
    }
    let mut maps = [(0u64, 0u64, 0u64); MAPS_MAXIMUM];
    for (m, map) in maps.iter_mut().zip(program.maps()) {
        *m = (
            map.virtual_address,
            SUB_SERVER_PASSED_SLOT + u64::from(map.passed),
            u64::from(map.mode),
        );
    }
    let Ok(child) = process_builder::build_child(
        scratch,
        region,
        elf,
        &ChildEndowment {
            capabilities: &capabilities[..program.grants().len()],
            maps: &maps[..program.maps().len()],
            blobs: &[],
            fault: Some(fault),
            stack_pages: program.stack_pages,
            windows: &windows[..listed],
            ..ChildEndowment::new(Retention::Nothing)
        },
    ) else {
        return false;
    };
    // `BIND` takes `WRITE` on the thread, which we hold until `start_child` consumes `child`: the
    // binding is in place before the instance's first instruction, so its first receive can end
    // on the notification.
    if let Some(notification) = notification
        && notification_bind(notification, child.tcb) != 0
    {
        process_builder::forget_thread_control_block(child.tcb);
        return false;
    }
    let [a0, a1, a2] = if attempt == 0 {
        program.first_arguments
    } else {
        program.restart_arguments
    };
    process_builder::start_child(child, a0, a1, a2)
}

user_mode_runtime::panic_handler!();
