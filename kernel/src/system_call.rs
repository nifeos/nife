//! The system call boundary. **Five calls <!--count:system_calls-->.**
//!
//! `exit`, `exit_thread`, `yield` and `capability_delete` are authority over the caller itself, and
//! `invoke(capability, method, a0, a1, a2)` is everything else, on a capability the caller was handed.
//! Every argument is a scalar in a register, so the kernel follows no user pointer. The ABI is
//! `nifeos/moho_abi`, which the kernel and every user program share.
//!
//! See nifeos/record:notes/system-call-boundary.md, and DECISIONS §10 (process model: capability-based,
//! microkernel) for the choice this surface carries out.

use memory_address_kinds::VirtualCpuAddress;
use moho_abi::Error;

use crate::arch::exceptions::TrapFrame;
use crate::capability_object::{Capability, Object, Rights};
use crate::sched;

// The methods, one child module per object family, for §282 (when a file is split, the parent
// becomes an index).
mod address_space;
#[cfg(feature = "system_tests")]
pub use address_space::LIST_ENTRY_BUDGET;
mod arguments;
mod memory_region;
mod object_methods;
mod page_frame;
mod rendezvous;
mod retype;
mod thread_control_block;
use address_space::address_space_invoke;
use memory_region::memory_region_invoke;
#[cfg(target_arch = "x86_64")]
use object_methods::port_range_invoke;
use object_methods::{
    aborted_send_error, frame_or_device_invoke, notification_invoke, process_invoke, reboot_invoke,
    rendezvous_badge, rendezvous_reap, reply_other, timer_invoke,
};
use page_frame::{page_frame_map, page_frame_revoke, page_frame_slice};
use rendezvous::{
    rendezvous_call, rendezvous_receive, rendezvous_receive_capability, rendezvous_send,
    rendezvous_send_capability, rendezvous_survey,
};
use thread_control_block::thread_control_block_invoke;

// Index exception (2026-10-12): `script/fastpath-footprint` finds the system call entry by this
// path, `kernel11system_call8dispatch` in the mangled name, and counts it flat as `system_call_entry`.
/// Decode and run one system call, and write its result to the first argument register.
///
/// Called from the `svc` arm of `exception_body` (`ecall` on riscv64, in `riscv64_trap_body`). A
/// system call stays on the thread's own stack, not the interrupt stack, because it can block.
///
/// `#[inline(never)]` keeps this a symbol `script/fastpath-footprint` can name and sum flat as
/// `system_call_entry`; nifeos/record:notes/system-call-boundary.md has what an inlining flip does to that sum.
#[inline(never)]
// In the pinned hot section: milestone 796 (pin the hot trap path's placement).
#[cfg_attr(
    target_os = "none",
    unsafe(link_section = ".text.hot.system_call.dispatch")
)]
pub(crate) fn dispatch(frame: &mut TrapFrame) {
    // Through the frame's accessors: each architecture puts the number and arguments in
    // different registers.
    let nr = frame.system_call_nr();
    // Read now: a result may overwrite the method register before the stack-depth sample.
    #[cfg(any(test, feature = "ipc_stack_depth"))]
    let method = frame.arg(1);

    // `INVOKE` first, since it carries the IPC round trip: an undefined method or a stray bit in
    // words 2 to 5 faults the caller before any object is looked up (decision 1128 step 10).
    let result: Result<i64, Error> = if nr == moho_abi::SYSTEM_CALL_INVOKE {
        let method = frame.arg(1);
        let words = [frame.arg(2), frame.arg(3), frame.arg(4), frame.arg(5)];
        if !arguments::plainly_admitted(method, words) {
            arguments::check_further(frame, method, words);
        }
        invoke(frame, frame.arg(0), method, words[0], words[1], words[2])
    } else {
        other_system_call(frame, nr)
    };

    // The trap-restore path pops the frame into the user's registers. A refusal carries nothing
    // but its code, so words 1 to 5 are zero and no kernel value leaks through a refused call.
    // Through `black_box`: tested plainly, the refusal is threaded back into every arm that can
    // answer one, a compare and two branches each, 168 bytes of `system_call_entry` on aarch64;
    // opaque, it is one test after the arms meet.
    match core::hint::black_box(result) {
        Ok(v) => frame.set_arg(0, v as u64),
        Err(e) => {
            frame.set_arg(0, (e as i64) as u64);
            clear_refusal_words(frame);
        }
    }

    // Last, so the sample covers the whole system call; one relaxed load for every thread the
    // instrument is not measuring.
    #[cfg(any(test, feature = "ipc_stack_depth"))]
    crate::ipc_stack_depth::after_system_call(nr, method);
}

// Index exception (2026-11-29): beside `dispatch`, whose result-writing path it finishes.
/// Zero words 1 to 5 of a refused call (decision 1128 step 10): a refusal answers its code in word
/// 0 and nothing else.
///
/// `#[cold]`: a refusal is the exception, and the five stores are not worth their bytes in
/// `system_call_entry`.
#[cold]
#[inline(never)]
fn clear_refusal_words(frame: &mut TrapFrame) {
    for k in 1..6 {
        frame.set_arg(k, 0);
    }
}

// Index exception (2026-11-29): beside `dispatch` because it is `dispatch`'s other arm, kept out of
// line so `system_call_entry` carries only the `INVOKE` path the IPC round trip runs.
/// **Every system call but `INVOKE`**: `EXIT`, `EXIT_THREAD`, `YIELD` and `CAPABILITY_DELETE`, after
/// the check that number `nr` and its six words are defined (decision 1128 step 10).
///
/// `#[inline(never)]`: none of the four is on the IPC round trip, so their check and their bodies
/// stay out of the bytes `script/fastpath-footprint` counts flat as `system_call_entry`.
#[inline(never)]
fn other_system_call(frame: &mut TrapFrame, nr: u64) -> Result<i64, Error> {
    let Some(bits) = arguments::system_call_bits(nr) else {
        arguments::argument_fault(frame, nr, 0, 0);
    };
    let words = [
        frame.arg(0),
        frame.arg(1),
        frame.arg(2),
        frame.arg(3),
        frame.arg(4),
        frame.arg(5),
    ];
    if (0..6).any(|k| words[k] & !bits[k] != 0) {
        let wrong = arguments::wrong_system_call_words(words, bits);
        arguments::argument_fault(frame, nr, 0, wrong);
    }
    match nr {
        // Neither comes back, so neither reaches the result-writing path in `dispatch`.
        moho_abi::SYSTEM_CALL_EXIT => sched::exit(),
        moho_abi::SYSTEM_CALL_EXIT_THREAD => sched::exit_thread(VirtualCpuAddress::new(words[0])),
        moho_abi::SYSTEM_CALL_YIELD => {
            sched::yield_now();
            Ok(0)
        }
        // `CAPABILITY_DELETE`, the one number `system_call_bits` defines that is left. An
        // empty slot is not an error: a loader recycling slots need not track emptiness.
        _ => {
            let _ = sched::delete_current_capability(words[0]);
            Ok(0)
        }
    }
}

// Index exception (2026-10-12): the decoder inlines into `dispatch` above, and moving it to a
// child would let a codegen-unit split change what `system_call_entry` measures.
/// Invoke `method` on the capability in the caller's `slot`, with arguments `a0`, `a1` and `a2`.
///
/// The lookup is the security mechanism: `slot` indexes this thread's own table in kernel memory,
/// and an empty slot is `NoSuchSlot` (there is nothing there), not a refusal. Then the object's
/// rights checks, then the method. Returns the method's result word or its `moho_abi::Error`.
///
/// Public so kernel tests drive this path, not a copy of it (`user/reap_tests.rs` does). See
/// nifeos/record:notes/system-call-boundary.md.
pub fn invoke(
    frame: &mut TrapFrame,
    slot: u64,
    method: u64,
    a0: u64,
    a1: u64,
    a2: u64,
) -> Result<i64, Error> {
    let capability = sched::current_capability(slot).map_err(|_| Error::NoSuchSlot)?;

    match *capability.object() {
        Object::Rendezvous(ep, badge) => match method {
            // `#[inline(always)]` in `rendezvous`, so the round trip stays inside `invoke`.
            moho_abi::rendezvous::SEND => {
                rendezvous_send(capability.rights(), ep, badge, [a0, a1, a2])
            }
            moho_abi::rendezvous::RECEIVE => rendezvous_receive(frame, capability.rights(), ep),
            moho_abi::rendezvous::SEND_CAPABILITY => {
                rendezvous_send_capability(capability.rights(), ep, badge, [a0, a1, a2])
            }
            moho_abi::rendezvous::RECEIVE_CAPABILITY => {
                rendezvous_receive_capability(frame, capability.rights(), ep)
            }
            moho_abi::rendezvous::CALL => {
                rendezvous_call(frame, capability.rights(), ep, badge, [a0, a1])
            }

            // READ, the right to receive deaths here, which a send-only peer lacks (DECISIONS §32
            // (a supervisor may collect a corpse without being able to build one)).
            moho_abi::rendezvous::REAP => {
                if !capability.rights().allows(Rights::READ) {
                    return Err(Error::NotPermitted);
                }
                rendezvous_reap(ep, a0)
            }
            moho_abi::rendezvous::SURVEY => {
                rendezvous_survey(frame, capability.rights(), ep, a0, a1)
            }
            moho_abi::rendezvous::BADGE => rendezvous_badge(ep, capability.rights(), badge, a0),
            _ => Err(Error::WrongObject),
        },

        // §12 (Call/Reply IPC: a one-shot reply capability).
        Object::Reply(..) => match method {
            moho_abi::reply::REPLY => {
                // Minted WRITE-only, so a narrowed copy cannot answer, and without GRANT, so it
                // cannot have been delegated here.
                if !capability.rights().allows(Rights::WRITE) {
                    return Err(Error::NotPermitted);
                }
                // Consumed with the delivery, so a sibling thread's answer finds the slot empty.
                sched::ipc_reply(slot, [a0, a1]).map(|()| 0)
            }
            // Every other method, `REPLY_CAPABILITY` and one on another kind of object alike, is
            // decided out of line.
            _ => reply_other(slot, method, a0, a1, a2),
        },

        Object::AddressSpace(name) => {
            address_space_invoke(frame, capability, name, method, [a0, a1, a2])
        }

        Object::ThreadControlBlock(tid) => {
            thread_control_block_invoke(frame, capability.rights(), tid, method, [a0, a1, a2])
        }

        Object::Notification(id) => notification_invoke(capability.rights(), id, method, a0),

        Object::Timer(id) => timer_invoke(capability.rights(), id, method, a0, a1, a2),

        Object::Process(pid) => process_invoke(capability.rights(), pid, method, [a0, a1, a2]),

        // No rights bit: holding the capability is the whole authority (DECISIONS §251 (restarting
        // the machine is a kernel object the progenitor hands out)).
        Object::Reboot => reboot_invoke(frame, method),

        Object::MemoryRegion(region) => {
            memory_region_invoke(capability, region, method, [a0, a1, a2])
        }

        // Frames and devices, decided out of line: none is on the IPC round trip, and their arms
        // inline here put bytes on every system call (decision 1128 step 10's check needed the room).
        Object::PageFrame(..)
        | Object::DeviceFrame(..)
        | Object::VirtualIo(_)
        | Object::Interrupt(_) => {
            frame_or_device_invoke(frame, capability, slot, method, [a0, a1, a2])
        }

        // `x86_64` only; the other two architectures' match is exhaustive without it.
        #[cfg(target_arch = "x86_64")]
        Object::PortRange(base, count) => port_range_invoke(capability, slot, base, count, method),
    }
}

/// Kani proofs over the kernel's own source: the run arithmetic both mapping paths guard with.
///
/// A proof over this crate runs with global assembly skipped, `asm!` unverifiable and no panic
/// handler; nifeos/record:notes/kernel-proofs.md lists what that leaves these proofs unable to say.
#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests;
