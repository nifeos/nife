# queue_lock

A queue spinlock for `no_std` code whose waiters park. It is the CLH (Craig, Landin and
Hagersten) lock of 1993, in the form seL4's kernel lock uses. A taker joins a line with one atomic swap and
waits on the node of the taker ahead of it, so every waiter spins on a different cache line and
waiters enter in the order they joined. A release is one Release store to the releaser's own node.

A waiter spins for a bounded number of steps and then parks until the release ahead of it wakes it.
The caller supplies the park and the wake through the `Parking` trait: a kernel halts the processor
and sends it an interrupt, and a host test parks the thread. `SpinOnly` never parks. The waiter and
the releaser meet in a store, a sequentially consistent fence and a load on each side (Dekker's), so
a waiter never parks after the release that should wake it has already looked for it. A stale or
spurious wake is harmless, since a woken waiter checks its predecessor again before it parks again.

Every taker names its slot, an index below `SLOTS` that no other taker uses while it waits or holds,
which is why `lock` is `unsafe`; a kernel passes the processor's id with interrupts masked. It is
not reentrant. It has no `try_lock`, because a taker that has joined cannot leave the line. It does
not poison, and it does not mask interrupts.

`QueueLock::new` is `const`, so a static can hold one. `lock` waits its turn, `lock_queued` does the
same and calls a closure once the taker holds its place in line, `lock_noting_wait` calls a closure
only when the lock was held at the join, and `get_mut`, `into_inner`, `Default` and `Debug` behave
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
so loom explores the parking handshake rather than the spin:

- Two takers each append their place in line inside the lock: no update is lost, every access to
  the data is ordered against every other, the list comes out in join order, and no parked waiter is
  left parked (loom reports a deadlock when every thread is parked).
- The same with three takers, at most one preemption per execution (see BUGS).
- One slot takes twice while another waits, so a release reads the `parked` word of a node the line
  has already reused: nobody is left parked and nobody enters twice.
- A write made outside the lock before the release is visible to the next holder.
- The two-taker model with the releaser's fence removed loses a wake-up, as it must. That model
  passes only when loom reports the deadlock, so it shows the check can fire.

Two Kani harnesses check the node bookkeeping on the crate's own `join` and `release`. For up to
three slots taking and releasing in any order Kani chooses, at most one slot holds, the holder is
the earliest to join, and every node is owned exactly once, so no two takers ever share a node. The
second checks that the word a waiter writes names its own slot, for every slot.

Host tests run the standard methods, check that parked waiters enter in join order and are each
woken, and run four threads through twenty thousand takes each.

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
- The three-taker model is bounded at one preemption, for the reason `test_and_set_lock` gives: at
  two, loom stops at its branch limit on spin-wait loops.
- The host tests catch a release that skips its fence only when the lost wake-up happens in that
  run, so the mutation gate can see that mutant survive. The loom model
  `a_release_without_its_fence_loses_a_wake_up` shows the loss every time, and it, not the host
  tests, is the fence's checker.
- The crate's Kani harness builds its lock with the non-`const` twin the loom build uses, because
  Kani 0.68 stops with an internal error on the constant arrays the `const` one builds at run time.

## Minimum Rust version

Rust 1.88.

## License

Licensed under either of MIT (LICENSE-MIT) or Apache-2.0 (LICENSE-APACHE), at your option.
