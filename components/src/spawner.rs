//! **The construction sub-server: process building, and nothing else** (milestone 22 phase B.2).
//!
//! It holds one untyped budget (WRITE only, so it may spend memory but never lend it), a request
//! channel, and one program image `root_supervisor` copied into its address space, and no initial
//! ramdisk, so it can build only that image. Each instance gets its own region split off the
//! budget, so one corpse cannot pin another's memory, and the region capability is deleted once the
//! child starts (§32). The supervisor's reap returns the pages LIFO (the return-of-pages of §16
//! (object revocation)), so a restart loop is not a leak. It reads no fault message, holds no
//! policy and answers requests in arrival order. See nifeos/record:notes/trusted-init/supervision-tree.md.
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
use supervision_contract::{ChildEndowment, REP_BUILT, REP_FAILED, REQ_BUILD, Retention};
use user_mode_runtime::{badge, capability_delete, receive, send};

/// The capabilities `root_supervisor` endowed us with, in order.
const REQ: u64 = 0; // READ: build/reap requests arrive here
const REP: u64 = 1; // WRITE: answers go back here
const BUDGET: u64 = 2; // WRITE: the memory every instance is made of
const REPORT: u64 = 3; // WRITE|GRANT: so each instance can report for itself
const CHILDFAULT: u64 = 4; // READ|GRANT: so each instance is born supervised

/// Where `root_supervisor` copied the one program image we may build. Must match `root_supervisor.rs`.
const IMAGE_VA: u64 = address_space_layout::runtime_window(0x3000_0000);

user_mode_runtime::program_entry!(start);

/// `image_len` is the image's length, and `instance_pages` the pages each instance's region holds:
/// its segments, its stack, its address-space tables and its thread (the plan's
/// `Supervised::instance_pages`).
fn start(_a0: u64, image_len: u64, instance_pages: u64) -> ! {
    // SAFETY: root_supervisor mapped `image_len` bytes of program image read-only at IMAGE_VA.
    let image = unsafe { core::slice::from_raw_parts(IMAGE_VA as *const u8, image_len as usize) };
    let Ok(elf) = static_elf::Elf::parse(image) else {
        process_builder::fail()
    };

    loop {
        let (operation, attempt, label) = receive(REQ);
        match operation {
            REQ_BUILD => {
                let ok = build(&elf, instance_pages, attempt, label);
                send(REP, if ok { REP_BUILT } else { REP_FAILED }, 0, 0);
            }
            _ => {
                send(REP, REP_FAILED, 0, 0);
            }
        }
    }
}

/// Build one instance in its own region, endowed with a report endpoint and its supervision endpoint,
/// started with `attempt` in its second argument register; `false` on any refusal.
///
/// `label` is stamped on a badged copy of our supervision endpoint that goes in the child's fault
/// slot, so the kernel hands it back with the child's death message, and the child, started with
/// nothing but `attempt`, can neither learn it nor lie about it (DECISIONS §148 (resolves by asking
/// the kernel) as amended 2026-10-04). We keep nothing afterwards: the TCB capability is not the
/// thread, and the region capability is not the reap (§32 (a supervisor may collect a corpse
/// without being able to build one)). See nifeos/record:notes/trusted-init/supervision-tree.md.
fn build(elf: &static_elf::Elf, instance_pages: u64, attempt: u64, label: u64) -> bool {
    let labelled = badge(CHILDFAULT, label);
    if labelled < 0 {
        return false; // a zero label, which BADGE refuses, or a full capability table
    }
    let labelled = labelled as u64;
    let built = build_labelled(elf, instance_pages, attempt, labelled);
    capability_delete(labelled);
    built
}

/// [`build`] with the labelled supervision capability already minted in slot `fault`.
fn build_labelled(elf: &static_elf::Elf, instance_pages: u64, attempt: u64, fault: u64) -> bool {
    let Ok(region) = process_builder::memory_region_split(BUDGET, instance_pages) else {
        return false;
    };
    let Ok(child) = process_builder::build_child(
        BUDGET,
        region,
        elf,
        &ChildEndowment {
            capabilities: &[(REPORT, moho_abi::rights::WRITE)],
            maps: &[],
            blobs: &[],
            fault: Some(fault),
            ..ChildEndowment::new(Retention::Nothing)
        },
    ) else {
        return false;
    };
    if !process_builder::start_child(child, 0, attempt, 0) {
        return false;
    }
    capability_delete(region);
    true
}

user_mode_runtime::panic_handler!();
