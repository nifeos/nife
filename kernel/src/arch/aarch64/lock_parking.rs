//! **Parking a queue-lock waiter, aarch64**: `wfi`, ended by the reschedule SGI.
//!
//! A waiter for `IPC_TABLES` has `PSTATE.I` set. A pending physical IRQ still ends a `wfi` whatever
//! `PSTATE.I` says (Arm DDI 0487 M.d, D1.7.2.1, "Wait For Interrupt"; `WFI` itself is J1.4.643's
//! subject), and a `wfi` may also end for no reason, which the lock tolerates. The wake is the
//! reschedule SGI the scheduler already sends. The GIC signals it only above the core's running
//! priority, so a waiter inside an interrupt handler, before its end-of-interrupt, would never see
//! it; such a waiter spins instead (`interrupt_controller::reschedule_reaches_this_core`). A woken
//! waiter leaves the SGI pending, and the core takes it as a reschedule once it unmasks interrupts,
//! which costs one extra trip through the inbox and nothing else.
//!
//! Name: provisional. `lock_parking` says what the module does for which caller.

use super::instructions;

/// Whether this waiter may park: a reschedule SGI sent now would end its `wfi`.
pub(crate) fn can_park() -> bool {
    super::interrupt_controller::reschedule_reaches_this_core()
}

/// Wait for an interrupt. A wake sent before the `wfi` leaves the SGI pending, so the `wfi` returns
/// at once.
pub(crate) fn park() {
    instructions::wfi();
}

/// Wake the waiter on `cpu` with a reschedule SGI. Harmless when it is not parked: the SGI is taken
/// as a reschedule, which finds nothing new to run.
pub(crate) fn wake(cpu: usize) {
    super::interrupt_controller::send_reschedule(cpu);
}
