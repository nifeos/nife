//! Host tests: the rule, and how much work one sweep does.
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/region-sweep-bind-race.

use crate::*;

/// The kernel's registry capacity, `MAXIMUM_SPACES`, so the count below is at the real size.
const SPACES: usize = 1_056;

/// One whole sweep the way the kernel runs it, counting every entry `takes` examines.
fn sweep<const N: usize>(
    table: &mut Table<(u64, Holding), N>,
    span: core::ops::Range<u64>,
) -> (usize, usize) {
    let mut cursor = 0;
    let mut examined = 0;
    let mut taken = 0;
    while let Some((slot, _)) = take_next(table, cursor, |&(root, holding)| {
        examined += 1;
        sweep_takes(holding, span.contains(&root))
    }) {
        cursor = slot + 1;
        taken += 1;
    }
    (examined, taken)
}

#[test]
fn the_rule_takes_only_what_no_runnable_holder_holds() {
    for in_span in [false, true] {
        assert_eq!(sweep_takes(Holding::Unbound, in_span), in_span);
        assert_eq!(sweep_takes(Holding::Corpse, in_span), in_span);
        assert!(sweep_takes(Holding::Gone, in_span));
        assert!(!sweep_takes(Holding::CanRun, in_span));
    }
}

/// **One sweep of a full registry examines each entry once** (nifeos/nife#4689): S spaces cost S
/// examinations, where rescanning from slot 0 after every victim cost S(S+1)/2, about 558,000 at
/// this size.
#[test]
fn a_sweep_of_a_full_registry_examines_each_space_once() {
    let mut table: Box<Table<(u64, Holding), SPACES>> = Box::new(Table::new());
    for i in 0..SPACES as u64 {
        table.insert((i, Holding::Unbound)).unwrap();
    }
    let (examined, taken) = sweep(&mut table, 0..SPACES as u64);
    assert_eq!(taken, SPACES);
    assert_eq!(
        examined, SPACES,
        "a victim's successors were examined more than once"
    );
    assert!(table.is_empty());
}

/// Kept entries between victims are examined once too, and stay.
#[test]
fn a_sweep_that_keeps_every_other_space_still_examines_each_once() {
    let mut table: Box<Table<(u64, Holding), SPACES>> = Box::new(Table::new());
    for i in 0..SPACES as u64 {
        let holding = if i % 2 == 0 {
            Holding::Unbound
        } else {
            Holding::CanRun
        };
        table.insert((i, holding)).unwrap();
    }
    let (examined, taken) = sweep(&mut table, 0..SPACES as u64);
    assert_eq!(taken, SPACES / 2);
    assert_eq!(examined, SPACES);
    assert!(
        table
            .values()
            .all(|&(_, holding)| holding == Holding::CanRun)
    );
}

/// Adjacent victims are both taken: the resume point is the slot after the victim, not two after.
#[test]
fn adjacent_victims_are_both_taken() {
    let mut table: Table<(u64, Holding), 4> = Table::new();
    table.insert((0x1000, Holding::Unbound)).unwrap();
    table.insert((0x2000, Holding::Corpse)).unwrap();
    table.insert((0x9000, Holding::Gone)).unwrap();
    table.insert((0x9000, Holding::Unbound)).unwrap();
    let (examined, taken) = sweep(&mut table, 0x1000..0x3000);
    assert_eq!((examined, taken), (4, 3));
    assert_eq!(
        table.values().copied().collect::<Vec<_>>(),
        [(0x9000, Holding::Unbound)]
    );
}
