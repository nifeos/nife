//! **The clock service, started in the supervision tree** (milestone 811 (the boot services leave
//! the kernel), step 4): the progenitor makes the propose endpoint and hands it, the clock page
//! (`WRITE`) and the real-time clock (RTC) the kernel granted to the tree, whose spawner builds the service and
//! rebuilds it after a fault. Fork 5's shape, as the file service's: the spawner holds every one of
//! them, and the progenitor keeps only the clock page, which it hands on `READ` alone.
//!
//! **A rebuilt service starts over from the RTC.** `ClockPage::initialize` leaves a stamped page
//! as it is, so readers never see the page go back to `UNKNOWN`; but the new instance reads the
//! RTC and publishes that reading, so a time a proposal set since boot is replaced by the RTC's.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-clock.

use clock_contract::real_time_clock;
use driver_process_contract::clock::{PAGE_VIRTUAL_ADDRESS, REGISTERS_VIRTUAL_ADDRESS};
use process_builder::supervision_tree::Program as Supervised;
use supervision_contract::tree_plan::{Grant, Map, SUPERVISED_MAXIMUM};

use super::*;

/// The label the clock's spawner stamps on its supervision capability, past the disk programs'.
const CLOCK_LABEL: u64 = 6;

/// What the service is lent, in `components/src/clock.rs`'s slot order: proposals, readiness, and
/// on the complementary metal-oxide-semiconductor (CMOS) RTC the ports. Passed 0 is the propose
/// endpoint, 1 the clock page, 2 the RTC.
const GRANTS: [Grant; 2] = [passed(0, moho_abi::rights::READ), report()];
const PORT_GRANTS: [Grant; 3] = [
    passed(0, moho_abi::rights::READ),
    report(),
    passed(2, moho_abi::rights::WRITE),
];

/// The clock page, read/write, and on an Arm PrimeCell RTC (`real_time_clock::PL031`) or a
/// Goldfish RTC its register page beside it, device read-only: both drivers only read.
const PAGE_MAP: Map = Map {
    virtual_address: PAGE_VIRTUAL_ADDRESS,
    passed: 1,
    mode: READ_WRITE,
    ..UNLISTED
};
const MAPS: [Map; 1] = [PAGE_MAP];
const REGISTER_MAPS: [Map; 2] = [
    PAGE_MAP,
    Map {
        virtual_address: REGISTERS_VIRTUAL_ADDRESS,
        passed: 2,
        mode: moho_abi::address_space::MAP_READ_ONLY as u8,
        ..UNLISTED
    },
];

/// **Which RTC the kernel granted**, probed before this process allocates anything, since a slot
/// the kernel left empty is one a later retype may land in: one of `real_time_clock`, and the
/// slot it is in, `None` for [`real_time_clock::NONE`].
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-clock.
#[derive(Clone, Copy)]
pub(super) struct GrantedClock {
    kind: u64,
    slot: Option<u64>,
}

impl GrantedClock {
    /// The kind by which of [`BootEndowment::real_time_clock`]'s slots is filled.
    pub(super) fn probe(g: &BootEndowment) -> Self {
        g.real_time_clock
            .into_iter()
            .zip([
                real_time_clock::PL031,
                real_time_clock::GOLDFISH,
                real_time_clock::CMOS,
            ])
            .find(|&(slot, _)| is_granted(slot))
            .map_or(
                Self {
                    kind: real_time_clock::NONE,
                    slot: None,
                },
                |(slot, kind)| Self {
                    kind,
                    slot: Some(slot),
                },
            )
    }
}

/// **The clock service's plan entry and what it is passed**, made from `memory`; `None`, having
/// said so and deleted the RTC, when the table does not vouch for `clock`, which leaves the page
/// `UNKNOWN` for the whole boot.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-clock.
pub(super) struct ClockService {
    image: &'static [u8],
    kind: u64,
    passed: [(u64, u64); 3],
    count: usize,
}

impl ClockService {
    pub(super) fn plan(
        g: &BootEndowment,
        memory: u64,
        (fs, table): (&nifefs::Fs<'static>, &str),
        (clock, terminal_endpoint): (GrantedClock, u64),
    ) -> Option<Self> {
        use moho_abi::rights::{GRANT, READ, WRITE};
        let Some(image) = vouched_image((fs, table), "clock") else {
            announce(
                terminal_endpoint,
                b"progenitor: no clock service (clock not vouched)\n",
            );
            drop_capabilities(&g.real_time_clock);
            return None;
        };
        let propose = must(retype_into_kernel_object_from(
            memory,
            moho_abi::object_type::RENDEZVOUS,
        ));
        let mut passed = [
            (propose, READ | GRANT),
            (g.clock_page, READ | WRITE | GRANT),
            (0, 0),
        ];
        let mut count = 2;
        if let Some(slot) = clock.slot {
            let rights = if clock.kind == real_time_clock::CMOS {
                WRITE | GRANT
            } else {
                READ | GRANT
            };
            passed[2] = (slot, rights);
            count = 3;
        }
        Some(Self {
            image,
            kind: clock.kind,
            passed,
            count,
        })
    }

    /// Its entry in the tree's plan.
    fn program(&self) -> Supervised<'_> {
        let (grants, maps): (&[Grant], &[Map]) = match self.kind {
            real_time_clock::CMOS => (&PORT_GRANTS, &MAPS),
            real_time_clock::PL031 | real_time_clock::GOLDFISH => (&GRANTS, &REGISTER_MAPS),
            _ => (&GRANTS, &MAPS),
        };
        let pages = must(segment_pages(self.image).ok_or(())) + 1 + INSTANCE_OVERHEAD_PAGES;
        Supervised {
            label: CLOCK_LABEL,
            instance_pages: pages,
            budget_pages: pages + SUB_SERVER_SCRATCH_PAGES,
            stack_pages: 1,
            first_arguments: [self.kind, 0, 0],
            restart_arguments: [self.kind, 0, 0],
            passed: &self.passed[..self.count],
            grants,
            maps,
            image: self.image,
        }
    }

    /// The tree holds its own copies once it is built: the propose endpoint and the RTC go. The
    /// clock page stays, since the progenitor hands it on to every reader.
    fn drop(&self) {
        capability_delete(self.passed[0].0);
        if self.count == 3 {
            capability_delete(self.passed[2].0);
        }
    }
}

/// A plan entry no tree builds, the filler past the last real one in [`start_tree_with_clock`].
const NO_PROGRAM: Supervised<'static> = Supervised {
    label: 0,
    instance_pages: 0,
    budget_pages: 0,
    stack_pages: 0,
    first_arguments: [0; 3],
    restart_arguments: [0; 3],
    passed: &[],
    grants: &[],
    maps: &[],
    image: &[],
};

/// **[`start_supervision_tree`] with the clock service after `programs`**, when there is one; how
/// many programs the tree supervises, each of which says it is ready, or `None` if no tree was
/// built. The clock's spawner holds its capabilities from here on either way.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-clock.
pub(super) fn start_tree_with_clock(
    memory: u64,
    (fs, table): (&nifefs::Fs<'static>, &str),
    (spawn_endpoint, terminal_endpoint): (u64, u64),
    programs: &[Supervised],
    clock: Option<&ClockService>,
) -> Option<usize> {
    let mut all = [NO_PROGRAM; SUPERVISED_MAXIMUM];
    all[..programs.len()].copy_from_slice(programs);
    let mut n = programs.len();
    if let Some(clock) = clock {
        all[n] = clock.program();
        n += 1;
    }
    let built = start_supervision_tree(
        memory,
        (fs, table),
        spawn_endpoint,
        terminal_endpoint,
        &all[..n],
    );
    if let Some(clock) = clock {
        clock.drop();
    }
    built.then_some(n)
}
