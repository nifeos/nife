# ticket_lock

A ticket spinlock for `no_std` code. A taker draws the next ticket with one atomic add and spins
until the lock serves that number; the guard's drop serves the next ticket with a Release store. So
waiters enter in the order they arrived, and a waiter waits for at most the takers that drew before
it. A test-and-set lock lets a core that releases and retakes in a loop win every round; this lock
does not.

It is not reentrant: a second `lock` on the thread that holds the lock spins forever. It does not
poison: a panic while holding drops the guard, which releases the lock and leaves the data as the
panic left it. It does not mask interrupts; code that takes the lock from an interrupt handler wraps
it in a type that does. Its guard is `Send` when `T` is, which the standard library's is not.

`TicketLock::new` is `const`, so a static can hold one. `lock` waits its turn, `lock_queued` does
the same and calls a closure once the taker holds its place in line, `try_lock` takes the lock only
when nobody holds or waits for it, and the standard library's `get_mut`, `into_inner`,
`Default`, `From<T>` and `Debug` behave as they do on `std::sync::Mutex`. A debug print goes through
`try_lock` and prints `<locked>` rather than spin. `T` may be unsized.

## EXAMPLES

```rust
use ticket_lock::TicketLock;

static HITS: TicketLock<u32> = TicketLock::new(0);

let other = std::thread::spawn(|| *HITS.lock() += 1);
*HITS.lock() += 1;
other.join().unwrap();
assert_eq!(*HITS.lock(), 2);
```

## What is proven

There are no Kani harnesses. Five loom models run the crate's own lock:

- Two threads each draw a ticket, wait for it and append it to a list inside the lock: no update is
  lost, every access to the data is ordered against every other, and the list comes out in ticket
  order, so the takers entered in the order they drew.
- The same with three threads, at most one preemption per execution (see BUGS).
- A held lock refuses `try_lock`, and a refused `try_lock` leaves the holder holding.
- A write made outside the lock before the release is visible to the next holder.
- The same model with the release store made Relaxed fails, as it must. That model passes only when
  loom reports the race, so it shows the check can fire.

A host test also runs three real threads that draw in a known order behind a held lock and checks
that they enter in that order.

Loom checks the ordering of every access to the data, which is exclusion and publication in one
property. It does not check that two accesses never overlap in time, because the guard's pointer
leaves loom's closure. Loom runs one thread at a time, so for this lock the ordering check is the
whole exclusion claim. Loom models the C11 memory model, not aarch64, riscv64 or x86_64.

## Building and testing

```sh
cargo test                                            # the host tests and the doc-test
cargo build --lib --target x86_64-unknown-none        # also aarch64-unknown-none-softfloat, riscv64imac-unknown-none-elf
RUSTFLAGS="--cfg loom" cargo test --release --lib     # the five loom models
```

Loom is a dependency only under `--cfg loom`, so no ordinary build resolves or compiles it.

## BUGS

- Nothing in the tree links it: `IPC_TABLES`, its one user, is a queue lock in
  `crates/queue_lock`, built by milestone 1249 (IPC_TABLES becomes a queue lock whose waiters
  park). It stays until that milestone's measurement, whose ticket-lock build is the commit before
  the switch, is recorded, and then leaves the tree.
- A waiter whose turn comes while it is not running holds up every waiter behind it, where a
  test-and-set lock would let another waiter in. Under a hypervisor that deschedules a virtual CPU,
  that waiter may not be running at all. Nothing here addresses that case.
- Tickets are 32 bits and wrap. Two takers share a number only when 2^32 tickets are drawn while one
  of them waits.
- `force_unlock` is outside the models: it breaks a lock whose holder will never release it, which
  is a broken invariant by construction.
- The three-taker model is bounded at one preemption, for the reason `test_and_set_lock` gives: at
  two, loom stops at its branch limit on spin-wait loops.

## Minimum Rust version

Rust 1.88.

## License

Licensed under either of MIT (LICENSE-MIT) or Apache-2.0 (LICENSE-APACHE), at your option.
