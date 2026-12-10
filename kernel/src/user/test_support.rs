//! A wait the system tests share, kept outside any one test module.
//!
//! Name: provisional (milestone 872's lane, 2026-10-11 UTC; §281 (the kernel's user-mode file
//! splits into child modules of `user`)).

#[cfg(any(test, feature = "system_tests"))]
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))] // the system tests call it; a unit-test boot on some ISAs does not
/// Yield until `done()`, or until nothing else can still bring it about. Returns whether it
/// happened.
///
/// [`crate::testing::wait_on_progress`] with a two-second floor: two seconds of ticks on every
/// core pass before the wait can give up, and past them it gives up only once no other thread is
/// `Ready`, `Running` or `Finished`, or at the 20 s backstop. A counter deadline alone failed on
/// runnable work under an oversubscribed host, where the counter follows the host's clock
/// (nifeos/record:notes/load-sensitive-assertions.md). Here rather than in `user::tests`, which
/// not every target compiles.
///
/// # BUGS
/// - Some waits still give up at a counter deadline of their own, and fail on runnable work once
///   a host is loaded enough: the 3 s picture holds in `display_tests` and `compositor_tests`,
///   `display_tests`' 10 s key wait, `address_space_tests`' 5 s `spin_until`, the scaled windows
///   in `cpu_time_tests`, the scheduler tests' 1 s spin, and the long waits in `std_threads`,
///   `c_seam`, `child_thread`, `ipc_stack_depth` and `smp`. Quiet windows and negative holds are
///   not in this list: load makes them pass, never fail.
pub fn wait_for(done: impl FnMut() -> bool) -> bool {
    crate::testing::wait_on_progress(2, done).is_ok()
}
