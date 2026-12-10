use crate::sched;

#[test_case]
fn the_suite_left_no_runnable_thread_spinning() {
    // Quiesce on every core's ticks, not on a yield count or this core's clock. A Finished thread
    // is reaped when its OWN core switches away from it, and DECISIONS §28 (SMP placement) scatters
    // threads across cores, so yields on this core do not make a remote core reap, and on a loaded
    // host a core can take few ticks in two seconds of counter. Give every core two seconds of its
    // own ticks, then judge. What stays runnable after that is still a genuine leak (a thread that
    // never blocks and never exits), so this tolerates cross-core lag without masking what it
    // guards.
    let _ = crate::testing::wait_on_every_core(|| {
        // Scoped so nothing from `current()` is held across the yield.
        let me = sched::current();
        sched::runnable_non_idle_count(&me) == 0
    });
    let me = sched::current();
    let leaked = sched::runnable_non_idle_count(&me);
    if leaked != 0 {
        sched::dump_threads();
    }
    assert_eq!(
        leaked, 0,
        "{leaked} thread(s) are still runnable after the suite quiesced: a test spawned a \
         thread that never exits. A leaked spinner starves later heavy tests past the watchdog; \
         make the one-shot role exit() after it reports instead of looping forever.",
    );
}
