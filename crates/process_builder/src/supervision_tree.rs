//! **Build `root_supervisor` with its tree's plan and the checked bytes of every program in it**
//! (milestone 811 (the boot services leave the kernel), fork 4, ruled 2026-11-28 UTC). The one
//! path a parent starts a supervision tree by: the progenitor on a real boot, and
//! `supervision_tree_parent` in the kernel's `authority_tests`. The parent has already checked
//! each image; `root_supervisor` gets the bytes and never the archive they came from. The layout
//! is `supervision_contract::tree_plan`'s.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.

use supervision_contract::tree_plan::{
    IMAGES_VIRTUAL_ADDRESS, PLAN_BYTES, PLAN_VIRTUAL_ADDRESS, SUPERVISED_MAXIMUM, Supervised,
    TreePlan,
};
use supervision_contract::{Child, ChildEndowment, Retention};

/// **One program the tree supervises**, with its image.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
#[derive(Clone, Copy, Debug)]
pub struct Program<'a> {
    /// [`Supervised::label`].
    pub label: u64,
    /// [`Supervised::first_attempt`].
    pub first_attempt: u64,
    /// [`Supervised::instance_pages`].
    pub instance_pages: u64,
    /// [`Supervised::budget_pages`].
    pub budget_pages: u64,
    /// Its checked image.
    pub image: &'a [u8],
}

/// **The tree's programs**: `root_supervisor` itself, the two it builds for every tree, and those
/// it supervises.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
#[derive(Clone, Copy, Debug)]
pub struct Tree<'a> {
    /// `root_supervisor`, parsed from checked bytes.
    pub root: &'a static_elf::Elf<'a>,
    /// `spawner`'s checked image.
    pub spawn_server: &'a [u8],
    /// `sub_server_supervisor`'s checked image.
    pub sub_server_supervisor: &'a [u8],
    /// The programs supervised, at most [`SUPERVISED_MAXIMUM`].
    pub supervised: &'a [Program<'a>],
}

/// Build `root_supervisor` from `build_memory`, holding `budget` (every right, so it can narrow what
/// it hands on) and `report` (`WRITE` and `GRANT`), with the plan page and every image copied in
/// as blobs. Not started: the caller starts it with [`crate::start_child`], all three arguments
/// zero. `Err` when the plan refuses a program (too many, a zero or repeated label, images too
/// large) or the build fails; the memory is the caller's either way.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
#[inline(never)]
pub fn build_supervision_tree(
    own_memory: u64,
    build_memory: u64,
    tree: &Tree,
    budget: u64,
    report: u64,
    fault: Option<u64>,
) -> Result<Child, ()> {
    let mut plan = TreePlan::new(
        tree.spawn_server.len() as u64,
        tree.sub_server_supervisor.len() as u64,
    );
    for p in tree.supervised {
        let program = Supervised {
            label: p.label,
            first_attempt: p.first_attempt,
            image_bytes: p.image.len() as u64,
            instance_pages: p.instance_pages,
            budget_pages: p.budget_pages,
        };
        if !plan.supervise(program) {
            return Err(());
        }
    }
    let mut page = [0u8; PLAN_BYTES];
    plan.encode(&mut page);

    let offsets = plan.image_offsets();
    let mut blobs: [(u64, &[u8]); 3 + SUPERVISED_MAXIMUM] = [(0, &[]); 3 + SUPERVISED_MAXIMUM];
    blobs[0] = (PLAN_VIRTUAL_ADDRESS, &page);
    blobs[1] = (IMAGES_VIRTUAL_ADDRESS + offsets[0], tree.spawn_server);
    blobs[2] = (
        IMAGES_VIRTUAL_ADDRESS + offsets[1],
        tree.sub_server_supervisor,
    );
    for (i, p) in tree.supervised.iter().enumerate() {
        blobs[3 + i] = (IMAGES_VIRTUAL_ADDRESS + offsets[2 + i], p.image);
    }
    crate::build_child(
        own_memory,
        build_memory,
        tree.root,
        &ChildEndowment {
            capabilities: &[
                (budget, moho_abi::rights::ALL),
                (report, moho_abi::rights::WRITE | moho_abi::rights::GRANT),
            ],
            blobs: &blobs[..3 + tree.supervised.len()],
            fault,
            ..ChildEndowment::new(Retention::Nothing)
        },
    )
}
