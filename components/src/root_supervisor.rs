//! **The root supervisor: a first process that gives its authority away** (milestone 22 phase B.2).
//!
//! It holds full construction authority exactly as long as it takes to build its servers, a
//! `spawner` for each program its parent's plan names, each able to build only that one image, and
//! a `sub_server_supervisor` that holds no memory, then **deletes it** and becomes a `RECEIVE` loop on its own supervision endpoint. After
//! that it cannot build a process, endow anyone with memory, or reach the sub-servers' internals: a
//! compromised `root_supervisor` can lie about deaths on one endpoint, and that is the entire blast
//! radius. The restart policy is `sub_server_supervisor`'s; the kernel never relaunches anything
//! (DECISIONS §26 (the fault endpoint)). nifeos/record:notes/trusted-init/supervision-tree.md draws the tree.
//!
//! Name: ratified 2026-08-01 (calef, milestone 63), replacing `rootsup`. Refused `rootsup` and
//! `root_sup` (`sup` was the abbreviation, so putting a separator in it would have relocated the
//! problem rather than fixed it).

#![no_std]
// Program entry points, not the crates/ library surface milestone 68's ratchet tracks
// (DECISIONS §107): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use static_elf::Elf;
use supervision_contract::tree_plan::{
    IMAGES_VIRTUAL_ADDRESS, OWN_ADDRESS_SPACE_SLOT, PASSED_MAXIMUM, PLAN_BYTES,
    PLAN_VIRTUAL_ADDRESS, SUPERVISED_MAXIMUM, Supervised, TreePlan, supervisor_reply_slot,
    supervisor_request_slot,
};
use supervision_contract::{
    ChildEndowment, REPORT_CONSTRUCTION_AUTHORITY_DROPPED, REPORT_FAILED, REPORT_SUP_SAW_DEATH,
    Retention,
};
use user_mode_runtime::{
    capability_delete, receive, retype_into_kernel_object, retype_into_page_frame, send,
};

/// What our parent grants us, and nothing else. The plan and the images arrive as blobs
/// (`supervision_contract::tree_plan`); we never hold the archive they came from. After these two
/// come the capabilities passed for each program, in plan order (`TreePlan::passed_slot`), which
/// we hand to that program's spawner and then delete (fork 5).
const ROOT_UT: u64 = 0; // the construction budget: ours briefly, then deleted
const REPORT: u64 = 1; // WRITE|GRANT, so we can endow the servers with a narrowed view

/// The channels one supervised program's spawner serves: `sub_server_supervisor` asks on `req` and
/// hears on `rep`.
#[derive(Clone, Copy)]
struct Pair {
    req: u64,
    rep: u64,
}

user_mode_runtime::program_entry!(start);

fn start(_a0: u64, _a1: u64, _a2: u64) -> ! {
    let page = plan_page();
    let Some(plan) = TreePlan::decode(page) else {
        bail(1)
    };
    let offsets = plan.image_offsets();
    let Some(spawner) = Elf::parse(image(offsets[0], plan.spawn_server_size_bytes)).ok() else {
        bail(2)
    };
    let Some(sub_server_supervisor) =
        Elf::parse(image(offsets[1], plan.sub_server_supervisor_size_bytes)).ok()
    else {
        bail(3)
    };

    // `childfault` is where the supervised programs' deaths go (sub_server_supervisor receives
    // them); `rootfault` is where OUR children's deaths go.
    let childfault = rendezvous(7);
    let rootfault = rendezvous(8);

    // 1. One construction sub-server per supervised program (§148 (a supervisor restarts by
    //    asking)). Each holds a budget (`SPEND_ONLY`, every right but GRANT: it may *spend* memory,
    //    never lend it, nor since milestone 824 (a retype mints no right its budget lacks)
    //    anything it retypes from it; `spawner_budget_rights` is the one exception), its request
    //    pair, a grantable report endpoint so it can endow the children it builds, a grantable
    //    view of the child fault endpoint so children are born supervised, the plan, its one
    //    program image, and the capabilities passed for that program, which it lends each
    //    instance and which we then delete (fork 5). One whose program drives a device granted
    //    direct also holds its own address space (WRITE), to map that device's registers in and
    //    reset it before each build. It cannot build anything else, because it has nothing else to
    //    build.
    let mut pairs = [Pair { req: 0, rep: 0 }; SUPERVISED_MAXIMUM];
    for (i, pair) in pairs.iter_mut().take(plan.supervised().len()).enumerate() {
        *pair = start_spawner(&plan, i, &spawner, (childfault, rootfault));
    }

    // 2. The supervisor. **It holds no memory at all**: a death channel, a way to report, a
    //    request pair per program, and the plan, which says whom to ask for and as what. Its
    //    restart policy is code, not authority, so a compromised sub_server_supervisor can ask for
    //    rebuilds of the plan's programs and nothing more.
    let count = plan.supervised().len();
    let mut capabilities = [(0u64, 0u64); 2 + 2 * SUPERVISED_MAXIMUM];
    capabilities[0] = (childfault, moho_abi::rights::READ);
    capabilities[1] = (REPORT, moho_abi::rights::WRITE);
    for (i, pair) in pairs[..count].iter().enumerate() {
        capabilities[supervisor_request_slot(i) as usize] = (pair.req, moho_abi::rights::WRITE);
        capabilities[supervisor_reply_slot(i) as usize] = (pair.rep, moho_abi::rights::READ);
    }
    let Ok(child) = process_builder::build_child(
        ROOT_UT,
        ROOT_UT,
        &sub_server_supervisor,
        &ChildEndowment {
            capabilities: &capabilities[..2 + 2 * count],
            blobs: &[(PLAN_VIRTUAL_ADDRESS, page)],
            fault: Some(rootfault),
            ..ChildEndowment::new(Retention::Nothing)
        },
    ) else {
        bail(12)
    };
    if !process_builder::start_child(child, 0, 0, 0) {
        bail(13)
    }

    // 3. Give it all away. The wiring caps first (the servers hold their own narrowed copies), then
    //    the construction budget itself. From here we cannot make a page, an address space, a
    //    thread, or an endpoint.
    for pair in &pairs[..count] {
        capability_delete(pair.req);
        capability_delete(pair.rep);
    }
    capability_delete(childfault);
    capability_delete(ROOT_UT);

    // And prove it, from the inside, on the two primitives that build things: retype a page, and
    // retype a kernel object. Both must now fail with `NoSuchSlot` (-1), which is what
    // no-ambient-authority feels like: there is nothing there, and no way to name what used to be.
    let frame = retype_into_page_frame(ROOT_UT);
    let object = retype_into_kernel_object(ROOT_UT, moho_abi::object_type::THREAD_CONTROL_BLOCK);
    send(
        REPORT,
        REPORT_CONSTRUCTION_AUTHORITY_DROPPED,
        (frame < 0 && object < 0) as u64,
        (-frame) as u64,
    );

    // 4. What is left: the irreducible root. Its whole policy is "hear it, say it, stop." It cannot
    //    restart a dead tier-one server, because reaping and rebuilding both need WRITE on a region,
    //    which is the construction authority we just gave up on purpose. That tradeoff is recorded in
    //    DECISIONS §26's phase B block: a root that can restart is a root that can build, and the
    //    fail-closed floor is the more valuable of the two.
    loop {
        let (event, tid, _pc) = receive(rootfault);
        send(REPORT, REPORT_SUP_SAW_DEATH, tid, event);
    }
}

/// Build and start the spawner for the plan's `i`th program, as step 1 of `start` says, and return
/// the request pair its supervisor will ask it through.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
fn start_spawner(
    plan: &TreePlan,
    i: usize,
    spawner: &Elf,
    (childfault, rootfault): (u64, u64),
) -> Pair {
    let program = &plan.supervised()[i];
    let pair = Pair {
        req: rendezvous(5),
        rep: rendezvous(6),
    };
    let Ok(budget) = process_builder::memory_region_split(ROOT_UT, program.budget_pages) else {
        bail(9)
    };
    let bytes = image(plan.image_offsets()[2 + i], program.image_size_bytes);
    let mut capabilities = [(0u64, 0u64); 5 + PASSED_MAXIMUM];
    capabilities[..5].copy_from_slice(&[
        (pair.req, moho_abi::rights::READ),
        (pair.rep, moho_abi::rights::WRITE),
        (budget, spawner_budget_rights(program)),
        (REPORT, moho_abi::rights::WRITE | moho_abi::rights::GRANT),
        (childfault, moho_abi::rights::READ | moho_abi::rights::GRANT),
    ]);
    let passed = program.passed as usize;
    for n in 0..passed {
        capabilities[5 + n] = (plan.passed_slot(i, n as u64), program.passed_rights[n]);
    }
    let Ok(child) = process_builder::build_child(
        ROOT_UT,
        ROOT_UT,
        spawner,
        &ChildEndowment {
            capabilities: &capabilities[..5 + passed],
            blobs: &[
                (PLAN_VIRTUAL_ADDRESS, plan_page()),
                (IMAGES_VIRTUAL_ADDRESS, bytes),
            ],
            placed: if program.reset.is_some() {
                &[(
                    OWN_ADDRESS_SPACE_SLOT,
                    supervision_contract::CHILDS_OWN_SPACE,
                    moho_abi::rights::WRITE,
                )]
            } else {
                &[]
            },
            fault: Some(rootfault),
            ..ChildEndowment::new(Retention::Nothing)
        },
    ) else {
        bail(10)
    };
    if !process_builder::start_child(child, i as u64, 0, 0) {
        bail(11)
    }
    capability_delete(budget);
    for &(slot, _) in &capabilities[5..5 + passed] {
        capability_delete(slot);
    }
    pair
}

/// The plan page our parent copied in.
fn plan_page() -> &'static [u8] {
    // SAFETY: our parent copied one plan page in at PLAN_VIRTUAL_ADDRESS, read-only, for our life.
    unsafe { core::slice::from_raw_parts(PLAN_VIRTUAL_ADDRESS as *const u8, PLAN_BYTES) }
}

/// The image at `offset` past `IMAGES_VIRTUAL_ADDRESS`, `len` bytes long.
fn image(offset: u64, len: u64) -> &'static [u8] {
    // SAFETY: our parent copied every image the plan names in at these offsets, read-only, for
    // our life, and `TreePlan::decode` refused a plan whose images leave the runtime band.
    unsafe {
        core::slice::from_raw_parts((IMAGES_VIRTUAL_ADDRESS + offset) as *const u8, len as usize)
    }
}

/// A fresh rendezvous from the construction budget, or `bail(stage)`.
fn rendezvous(stage: u64) -> u64 {
    let Ok(ep) =
        process_builder::retype_into_kernel_object_from(ROOT_UT, moho_abi::object_type::RENDEZVOUS)
    else {
        bail(stage)
    };
    ep
}

/// Report which stage failed, then trap. A half-built tree is not worth limping along, and the stage
/// code turns "nothing happened" into a legible failure.
fn bail(stage: u64) -> ! {
    send(REPORT, REPORT_FAILED, stage, 0);
    process_builder::fail()
}

/// **The rights a spawner holds its budget with**: spend-only, unless its plan entry lends each
/// instance the region it is built in, which the kernel refuses without `GRANT` (fork 6 of
/// milestone 811 (the boot services leave the kernel)). Derived from the plan rather than set beside
/// it, so a spawner can lend memory only to the instances it builds.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
fn spawner_budget_rights(program: &Supervised) -> u64 {
    if program.lends_its_region() {
        moho_abi::rights::SPEND_ONLY | moho_abi::rights::GRANT
    } else {
        moho_abi::rights::SPEND_ONLY
    }
}

user_mode_runtime::panic_handler!();
