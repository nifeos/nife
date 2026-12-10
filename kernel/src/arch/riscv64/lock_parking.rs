//! **Parking a queue-lock waiter, riscv64**: `wfi`, ended by the reschedule interrupt.
//!
//! A waiter for `IPC_TABLES` has `sstatus.SIE` clear. `wfi` still returns when an interrupt that
//! `sie` enables becomes pending, whatever `sstatus.SIE` says (RISC-V Privileged Architecture,
//! 20250508, section 3.3.3, "Wait for Interrupt"), and it may return for no reason at all, which the
//! lock tolerates. The wake is the reschedule interrupt the scheduler already sends: an SBI
//! `send_ipi` (SBI v3.0, section 7.1), which sets the target's `sip.SSIP`. So a waiter parks only
//! once its hart has set `sie.SSIE` (`exceptions::enable_software_interrupts`); before that it
//! spins. A woken waiter leaves `sip.SSIP` set, and the hart takes it as a reschedule once it
//! unmasks interrupts, which costs one extra trip through the inbox and nothing else.
//!
//! Name: provisional. `lock_parking` says what the module does for which caller.

use super::instructions;

/// `sie.SSIE`, bit 1: the supervisor software interrupt, which carries the reschedule.
const SOFTWARE_INTERRUPT_ENABLE: u64 = 1 << 1;

/// Whether this waiter may park: this hart enables the software interrupt the wake raises.
pub(crate) fn can_park() -> bool {
    instructions::read_sie() & SOFTWARE_INTERRUPT_ENABLE != 0
}

/// Wait for an interrupt. A wake sent before the `wfi` leaves `sip.SSIP` pending, so the `wfi`
/// returns at once.
pub(crate) fn park() {
    instructions::wfi();
}

/// Wake the waiter on `cpu` with a reschedule interrupt. Harmless when it is not parked: the
/// interrupt is taken as a reschedule, which finds nothing new to run.
pub(crate) fn wake(cpu: usize) {
    super::interrupt_controller::send_reschedule(cpu);
}
