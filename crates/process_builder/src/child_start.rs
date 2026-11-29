//! **Starting a built child**, and disposing of its `ThreadControlBlock` capability as its
//! endowment declared.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.

use supervision_contract::{Child, Retention};
use user_mode_runtime::{capability_delete, send_capability, thread_control_block_start};

/// Name: provisional, minted 2026-10-29 (UTC) by lane `milestone/607-item-3-contracts-drop-the-runtime`; it moved here from
/// `supervision_contract` with the split, and calef names it.
/// **Make `child` runnable and then keep or drop its capability as its endowment declared**, with
/// `a0`, `a1`, `a2` in its entry registers. `false` if the kernel refused (no bound address space
/// or no entry point). The only way to `START` a child here (DECISIONS §142); the disposal holds
/// whether or not `START` succeeded.
///
/// # Examples
///
/// ```no_run
/// # use supervision_contract::{ChildEndowment, Retention};
/// # use process_builder::{build_child, start_child};
/// # fn demo(own: u64, per_child: u64, elf: &static_elf::Elf) -> Result<(), ()> {
/// let endow = ChildEndowment { fault: Some(7), ..ChildEndowment::new(Retention::Nothing) };
/// let child = build_child(own, per_child, elf, &endow)?;
/// // The capability is gone after this line, because the endowment said so.
/// start_child(child, 0, 0, 0);
/// # Ok(())
/// # }
/// ```
///
/// # BUGS
///
/// - [`Retention::ThreadControlBlock`]'s arm has no caller and therefore no test: every spawn site
///   declares [`Retention::Nothing`] or, in `system_initializer`'s supervised-job spawn,
///   [`Retention::Requester`] (§309). The first site that declares it exercises it first.
pub fn start_child(child: Child, a0: u64, a1: u64, a2: u64) -> bool {
    let started = thread_control_block_start(child.tcb, a0, a1, a2, 0) == 0;
    match child.retention {
        Retention::Nothing => forget_thread_control_block(child.tcb),
        // The reason is the caller's, recorded at the call site; nothing here reads it.
        Retention::ThreadControlBlock { reason: _ } | Retention::Requester { reason: _ } => {}
    }
    started
}

/// **Hand a started child's `ThreadControlBlock` to whoever asked for it**, the second half of
/// [`Retention::Requester`] (DECISIONS §309 (a supervised job's `ThreadControlBlock` goes to the
/// shell that asked for it)). The capability goes on `endpoint` narrowed to `WRITE`, which is what
/// `SUSPEND` and `RESUME` need, and without `GRANT`, so the requester can pause the child and
/// cannot pass that on. The builder's own slot is deleted whether or not the send succeeded: a
/// send fails only when nobody is left on `endpoint` to want the capability.
///
/// Name: provisional, minted 2026-10-18 (UTC) by lane/48-ctrl-z.
pub fn hand_to_requester(tcb: u64, endpoint: u64) {
    let _ = send_capability(endpoint, tcb, moho_abi::rights::WRITE, 0);
    forget_thread_control_block(tcb);
}

/// **Delete the builder's slot for a child's TCB**: [`start_child`]'s [`Retention::Nothing`],
/// [`hand_to_requester`] after its send, and a builder whose child never started, which owes its
/// requester nothing.
///
/// Name: provisional, minted 2026-10-18 (UTC) by lane/48-ctrl-z.
pub fn forget_thread_control_block(tcb: u64) {
    capability_delete(tcb);
}

/// Name: provisional, minted 2026-10-29 (UTC) by lane `milestone/607-item-3-contracts-drop-the-runtime`; it moved here from
/// `supervision_contract` with the split, and calef names it.
/// Trap. A half-built system is not worth limping along, and a fault is legible: the kernel prints
/// the pc and the process dies where the mistake was.
///
/// Named rather than a bare [`user_mode_runtime::trap`] because a caller here means a
/// supervision-protocol step failed, and limping on would build half a system.
pub fn fail() -> ! {
    user_mode_runtime::trap()
}
