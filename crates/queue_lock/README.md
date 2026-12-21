# queue_lock

A queue spinlock for `no_std` code whose waiters park. It is the MCS (Mellor-Crummey and Scott)
lock of 1991 with the lock word of Linux's queued spinlock: one word holds a held bit and the slot
of the last taker in line. A take that finds the word zero (free, nobody in line) takes the lock
with one compare-and-swap, and an uncontended release is one compare-and-swap back; neither touches
a node. Any other taker joins the line by writing its slot into the word, and waits its turn. The
taker at the front waits for the held bit to clear, and every taker behind it waits on its own
node, on its own cache line, for the one ahead to hand it the front. Takers in line enter in the
order they joined.

Linux's word also has a pending bit, which lets one taker wait without a node and enter ahead of
the line. This lock has none. A taker that finds anyone in line joins behind them, even when the
lock itself is free, so no taker ever passes a waiter: a waiter waits only for the holder and the
takers that joined before it.

A waiter spins for a bounded number of steps and then parks until the taker ahead of it wakes it.
The caller supplies the park and the wake through the `Parking` trait: a kernel halts the processor
and sends it an interrupt, and a host test parks the thread. `SpinOnly` never parks. A waiter behind
the front parks on its own node and the hand-over wakes it; the front waiter parks by writing its
slot into the lock and the release wakes it. Each pair meets in a store, a sequentially consistent
fence and a load on each side (Dekker's), so a waiter never parks after the store that should wake
it has been read past. A stale or spurious wake is harmless, since a woken waiter checks again
before it parks again.

Every taker names its slot, an index below `SLOTS` that no other taker uses while it waits or holds,
which is why `lock` is `unsafe`; a kernel passes the processor's id with interrupts masked. It is
not reentrant. It has no `try_lock`, because a taker that has joined cannot leave the line. It does
not poison, and it does not mask interrupts.

`QueueLock::new` is `const`, so a static can hold one. `lock` waits its turn, `lock_queued` does the
same and calls a closure once the taker holds its place (it took the free lock, or joined the line).
`lock_noting_wait` calls a closure only when the lock was held or had takers in line at the first
look. `get_mut`, `into_inner`, `Default` and `Debug` behave
as they do on `std::sync::Mutex` (the debug print never takes the lock). `T` may be unsized.

## EXAMPLES

```rust
use queue_lock::{QueueLock, SpinOnly};

static HITS: QueueLock<u32, SpinOnly, 2> = QueueLock::new(0, SpinOnly);

let other = std::thread::spawn(|| {
    // SAFETY: slot 1 is this thread's alone.
    *unsafe { HITS.lock(1) } += 1
});
// SAFETY: slot 0 is this thread's alone.
*unsafe { HITS.lock(0) } += 1;
other.join().unwrap();
// SAFETY: as above.
assert_eq!(*unsafe { HITS.lock(0) }, 2);
```

## What is proven

Five loom models run the crate's own lock, with every waiter parking at once (a spin limit of zero),
so loom explores the parking handshakes rather than the spin:

- Two takers each append their slot and how they entered inside the lock. No update is lost, every
  access to the data is ordered against every other, a taker that joined behind another enters
  straight after it, and no parked waiter is left parked (loom reports a deadlock when every thread
  is parked).
- The same with three takers, at most four preemptions per execution (see BUGS), which reaches a
  taker that waits behind another and is handed the front of the line.
- One slot takes twice while another takes once, so the retake's fast path races the other's join.
  A retake that starts after the other has joined never enters before it, nobody is left parked,
  and nobody enters twice. At four preemptions it finds the lost wake-up that a line-emptying
  exchange with Acquire alone allows, which is why that exchange is AcqRel.
- A write made outside the lock before the release is visible to the next holder.
- The two-taker model with the releaser's fence removed loses a wake-up, as it must. That model
  passes only when loom reports the deadlock, so it shows the check can fire.

Two Kani harnesses check the bookkeeping on the crate's own steps. The first moves up to three
slots through every step of a take and a release, in any order Kani chooses. The steps are the
fast path, the join, the link, the hand-over, the take at the front and the release. It checks
that at most one slot holds and the held bit says whether one does. It checks that the tail names
the last slot still in line and that at most one slot is at the front. It checks that a fast-path
take never finds anyone in line and that a take through the line is always the earliest joiner
still in it. The second checks that the words naming a slot round-trip for every slot and never
collide with the held bit or with nobody.

Host tests run the standard methods and check that an uncontended take leaves the word clear. They
check that a taker finding the lock free joins behind a waiter already in line, and that parked
waiters enter in join order and are each woken. They run four threads through twenty thousand takes
each.

Loom checks the ordering of every access to the data, which is exclusion and publication in one
property. Loom runs one thread at a time, so for this lock the ordering check is the whole exclusion
claim. Loom models the C11 memory model, not aarch64, riscv64 or x86_64.

## Building and testing

```sh
cargo test                                            # the host tests and the doc-test
cargo build --lib --target x86_64-unknown-none        # also aarch64-unknown-none-softfloat, riscv64imac-unknown-none-elf
RUSTFLAGS="--cfg loom" cargo test --release --lib     # the five loom models
cargo kani                                            # the two Kani harnesses
```

Loom is a dependency only under `--cfg loom`, so no ordinary build resolves or compiles it.

## BUGS

- A waiter whose turn comes while it is not running holds up every waiter behind it, as in a ticket
  lock. Under a hypervisor that deschedules a virtual CPU, a waiter parked in a halt leaves the
  processor idle for another virtual CPU, but a waiter descheduled while it spins is still in line.
- A parked waiter wakes only when the caller's `wake` reaches it. A caller whose park cannot be
  woken at some moment (a processor already serving an interrupt at the priority of the wake, for
  one) must answer false from `can_park` then, and the waiter spins.
- The three-taker and retake models are bounded at four preemptions per execution. Both finish in
  seconds there; unbounded, the retake model ran for over ten minutes without finishing.
- The host tests catch a release that skips its fence only when the lost wake-up happens in that
  run, so the mutation gate can see that mutant survive. The loom model
  `a_release_without_its_fence_loses_a_wake_up` shows the loss every time, and it, not the host
  tests, is the fence's checker.
- The crate's Kani harness builds its lock with the non-`const` twin the loom build uses, because
  Kani 0.68 stops with an internal error on the constant arrays the `const` one builds at run time.
- Kani reports one of the 713 checks of
  `the_line_admits_one_holder_in_join_order_and_the_fast_path_passes_nobody` as unreachable. Which
  check it is, and whether it is an assertion the harness never reaches (a vacuous proof of that
  property) or a branch of the standard library the model cannot take, is not yet established.

## Minimum Rust version

Rust 1.88.

## License

Licensed under either of MIT (LICENSE-MIT) or Apache-2.0 (LICENSE-APACHE), at your option.
