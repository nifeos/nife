//! Routing a device's interrupt line to the driver about to be spawned, where the line may already
//! have a driver (step 1 of milestone 1065 (MSI replaces the interrupt lines on aarch64 and
//! riscv64)).
//!
//! Name: provisional (milestone 1065 step 1's lane, 2026-12-01 UTC; §281 (the kernel's user-mode
//! file splits into child modules of `user`)).

/// **Route `intid` to `ep` for the driver `what` is about to spawn, or say why not.** `true` when
/// the route is published. `false`, after one printed line naming the line, the driver and the
/// rendezvous that keeps it, when the line already has a driver (`sched::bind_interrupt`'s
/// refusal, milestone 1065 step 1). A caller that gets `false` grants no `Interrupt` capability for
/// `intid`, because `Interrupt::WAIT` follows the route and would receive the first driver's
/// interrupts, and it does not enable the line either: it fails visibly or runs without the line.
///
/// Name: provisional (milestone 1065 step 1's lane, 2026-12-01 UTC).
pub(crate) fn route_interrupt_or_report(
    intid: u32,
    ep: crate::sched::RendezvousId,
    what: &str,
) -> bool {
    match crate::sched::bind_interrupt(intid, ep) {
        Ok(()) => true,
        Err(held) => {
            crate::println!(
                "  {what}: interrupt {} REFUSED, the line already has a driver (rendezvous {:#x} keeps it)",
                held.intid,
                held.holder,
            );
            false
        }
    }
}

/// **Record `driver`, just spawned by `what`, as the owner of `intid`'s route to `ep`**, so the
/// line is given back when that thread leaves the thread table. Called by the spawner with the id
/// `spawn` returned. `false`, after one printed line, when the driver had already left (its line is
/// free again) or the route is not `ep`'s; neither is a reason to stop a boot, so the caller goes on.
///
/// Name: provisional (milestone 1065 step 1's lane, 2026-12-01 UTC).
pub(crate) fn own_interrupt_line_or_report(
    intid: u32,
    ep: crate::sched::RendezvousId,
    driver: crate::thread::ThreadId,
    what: &str,
) -> bool {
    let owned = crate::sched::own_interrupt_line(intid, ep, driver);
    if !owned {
        crate::println!(
            "  {what}: interrupt {intid} has no route to rendezvous {ep:#x} for thread {driver}, so \
             no driver owns it (the driver left at once, or the line moved)",
        );
    }
    owned
}
