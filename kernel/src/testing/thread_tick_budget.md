**A budget in timer ticks charged to one thread, for a wait on that thread's work.**

It runs out once the thread has been charged `ticks` since it began, so a thread that runs and
never finishes is reported, and a thread the host or the guest does not run holds it open. A
host that stops the guest's virtual processors for seconds stops this count with them, where
the counts of [`EveryCoreTickBudget`] can go on. A thread blocked for good takes no ticks and
holds it open until `backstop_seconds` of the counter pass. Its `Display` ends in an
[`EveryCoreTickBudget`]'s, which the fuzz host already folds.

# EXAMPLES

```ignore
// Two seconds of the fuzzer running, and at most twenty seconds of the counter.
let mut budget = ThreadTickBudget::new(fuzzer, 200, 20);
while !done() {
    assert!(!budget.is_expired(), "the fuzzer never parked: {budget}");
    crate::sched::yield_now();
}
```
