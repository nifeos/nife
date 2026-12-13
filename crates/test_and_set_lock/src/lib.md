**The kernel's spinlock**: one flag, taken with an Acquire compare-exchange and released with a
Release store, and a guard that hands out the data while it holds the flag. `InterruptSafeMutualExclusionLock`
(`kernel/src/sync.rs`) wraps it and adds interrupt masking and the lock ranks; this crate is
only the exclusion and the happens-before edge, written so loom can check both.

The release store is what makes everything a holder wrote visible to the next holder, whose
Acquire compare-exchange reads it. Most of the kernel's ordering rests on that pair
(`nifeos/record:notes/memory-ordering.md`, "Where this kernel's ordering actually lives"). The loom models below
explore two and three contending threads, and one of them runs this crate's own lock with the
release store turned Relaxed and passes only when loom reports the race. No fairness: a waiter
can lose every round, as with any test-and-set lock. See `nifeos/record:notes/interleaving/what-was-modeled.md`,
"`crates/test_and_set_lock`, the kernel's lock".

# What it is, and what it is not

It is a test-and-set spinlock: `lock` spins until it holds the flag, and the guard's drop
releases it. It is not fair, so a waiter can lose every round. It is not reentrant: a second
`lock` on the thread that holds the lock spins forever, where `std::sync::Mutex` may panic or
deadlock. It does not poison: a panic while holding drops the guard, which releases the lock and
leaves the data as the panic left it. Its guard is `Send` when `T` is, which `std`'s is not.
It does not mask interrupts, which is the caller's business and the reason the kernel wraps it.

# What loom checks

Under `--cfg loom` the flag and the cell are loom's. The models check that every access to the
data is ordered by a happens-before edge against every other, which is mutual exclusion plus
publication. They do not check that two accesses never overlap in time: the pointer leaves
loom's closure (`with`, `with_mut`), the pattern loom's documentation says it cannot track for
duration. Loom runs one thread at a time, so the ordering check is the whole of the claim here.

# BUGS

- Loom models C11, not aarch64 or riscv64; a clean run is not a proof about the silicon
  (`nifeos/record:notes/interleaving.md`).
- [`SpinLock::force_unlock`] is outside the models: it exists to break a lock whose holder will
  never release it, which is a broken invariant by construction.
