**The address-space sweep's step, as pure logic**: when a kernel reclaims a memory region, it
takes out of its address-space registry every space the region ends. This crate is the rule
for which entry goes ([`sweep_takes`]) and the step that finds the next one and removes it
([`take_next`]), so the host tests count its work and loom checks it against a concurrent bind.

The registry is a [`generational_table::Table`] behind one lock, each entry a space and its
holder if any. A sweep drops each victim with the lock released, since the drop takes other
locks, so it gives the lock back between victims. Two rules follow.

- **Choose and remove in one borrow.** A bind that gives an unbound space to a new thread takes
  the same lock. A sweep that chose its victim under one hold and removed it under a second
  would remove a space that a bind had given to a new thread between the two, and drop its
  root page table while that thread is about to run on it. [`take_next`] takes `&mut` the
  table, so the choice and the removal are one critical section by construction.
- **Resume after the victim's slot.** Rescanning from slot 0 after every victim costs O(S²)
  for S spaces. [`take_next`] returns the victim's slot, and the caller resumes at the slot
  after it, so one sweep visits each slot at most once.

```
use address_space_sweep::{Holding, sweep_takes, take_next};
use generational_table::Table;

// (root page, holding): three spaces in the span, one held by a thread that can run.
let mut registry: Table<(u64, Holding), 4> = Table::new();
registry.insert((0x1000, Holding::Unbound)).unwrap();
registry.insert((0x2000, Holding::CanRun)).unwrap();
registry.insert((0x3000, Holding::Corpse)).unwrap();
let span = 0x1000..0x4000;
let mut cursor = 0;
let mut dropped = Vec::new(); // each pass is one hold of the lock; the drop follows it
while let Some((slot, (root, _))) = take_next(&mut registry, cursor, |&(root, holding)| {
    sweep_takes(holding, span.contains(&root))
}) {
    cursor = slot + 1;
    dropped.push(root);
}
assert_eq!(dropped, [0x1000, 0x3000]);
assert_eq!(registry.len(), 1, "the space a thread can run in stays");
```
