//! **Build `root_supervisor` with its tree's plan and the checked bytes of every program in it**
//! (milestone 811 (the boot services leave the kernel), fork 4, ruled 2026-11-28 UTC). The one
//! path a parent starts a supervision tree by: the progenitor on a real boot, and
//! `supervision_tree_parent` in the kernel's `authority_tests`. The parent has already checked
//! each image; `root_supervisor` gets the bytes and never the archive they came from. The layout
//! is `supervision_contract::tree_plan`'s.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.

use supervision_contract::tree_plan::{
    GRANTS_MAXIMUM, Grant, IMAGES_VIRTUAL_ADDRESS, MAPS_MAXIMUM, Map, PASSED_MAXIMUM, PLAN_BYTES,
    PLAN_VIRTUAL_ADDRESS, ROOT_SUPERVISOR_STACK_PAGES, Reset, SUPERVISED_MAXIMUM, Supervised,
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
    /// [`Supervised::instance_pages`].
    pub instance_pages: u64,
    /// [`Supervised::budget_pages`].
    pub budget_pages: u64,
    /// [`Supervised::stack_pages`].
    pub stack_pages: u64,
    /// [`Supervised::first_arguments`].
    pub first_arguments: [u64; 3],
    /// [`Supervised::restart_arguments`].
    pub restart_arguments: [u64; 3],
    /// The capabilities the caller passes for it, `(our_slot, rights)`, at most
    /// [`PASSED_MAXIMUM`]. The tree holds them from here on, and the caller may delete its copies
    /// once [`build_supervision_tree`] returns (fork 5).
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
    pub passed: &'a [(u64, u64)],
    /// [`Supervised::grants`], at most [`GRANTS_MAXIMUM`].
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
    pub grants: &'a [Grant],
    /// [`Supervised::maps`], at most [`MAPS_MAXIMUM`].
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
    pub maps: &'a [Map],
    /// [`Supervised::reset`].
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
    pub reset: Option<Reset>,
    /// Its checked image.
    pub image: &'a [u8],
}

impl Program<'_> {
    fn supervised(&self) -> Option<Supervised> {
        if self.passed.len() > PASSED_MAXIMUM
            || self.grants.len() > GRANTS_MAXIMUM
            || self.maps.len() > MAPS_MAXIMUM
        {
            return None;
        }
        let mut s = Supervised {
            label: self.label,
            image_size_bytes: self.image.len() as u64,
            instance_pages: self.instance_pages,
            budget_pages: self.budget_pages,
            stack_pages: self.stack_pages,
            first_arguments: self.first_arguments,
            restart_arguments: self.restart_arguments,
            passed: self.passed.len() as u64,
            grant_count: self.grants.len() as u64,
            map_count: self.maps.len() as u64,
            reset: self.reset,
            ..Supervised::default()
        };
        for (rights, &(_, passed)) in s.passed_rights.iter_mut().zip(self.passed) {
            *rights = passed;
        }
        s.grants[..self.grants.len()].copy_from_slice(self.grants);
        s.maps[..self.maps.len()].copy_from_slice(self.maps);
        Some(s)
    }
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
/// it hands on), `report` (`WRITE` and `GRANT`) and every program's passed capabilities after them
/// in plan order, with the plan page and every image copied in as blobs. Not started: the caller starts it with [`crate::start_child`], all three arguments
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
    let mut capabilities = [(0, 0); 2 + PASSED_MAXIMUM * SUPERVISED_MAXIMUM];
    capabilities[0] = (budget, moho_abi::rights::ALL);
    capabilities[1] = (report, moho_abi::rights::WRITE | moho_abi::rights::GRANT);
    let mut n = 2;
    for p in tree.supervised {
        if !p.supervised().is_some_and(|s| plan.supervise(s)) {
            return Err(());
        }
        capabilities[n..n + p.passed.len()].copy_from_slice(p.passed);
        n += p.passed.len();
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
            capabilities: &capabilities[..n],
            blobs: &blobs[..3 + tree.supervised.len()],
            fault,
            stack_pages: ROOT_SUPERVISOR_STACK_PAGES,
            ..ChildEndowment::new(Retention::Nothing)
        },
    )
}
