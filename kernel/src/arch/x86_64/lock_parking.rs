//! **Parking a queue-lock waiter, `x86_64`**: halt only where the hypervisor can unhalt it.
//!
//! A waiter for `IPC_TABLES` has interrupts masked. `HLT` with interrupts masked stops the
//! processor until an NMI, an SMI, INIT or a reset (Intel SDM, 325383-093US, Vol. 2A, "HLT"), so on
//! bare metal no reschedule interrupt could end it, and a waiter here never parks there. KVM offers
//! the exception: a guest that finds `KVM_FEATURE_PV_UNHALT` (bit 7 of `EAX` in leaf `0x40000001`,
//! after the `KVMKVMKVM` signature at leaf `0x40000000`; Linux `Documentation/virt/kvm/x86/cpuid.rst`)
//! may halt a virtual CPU with interrupts masked and wake it with the `KVM_HC_KICK_CPU` hypercall
//! (number 5, the target's APIC id in `RCX`, flags 0 in `RBX`; `Documentation/virt/kvm/x86/
//! hypercalls.rst`, section 5). That is Linux's paravirtual spinlock wait (`kvm_wait` and
//! `kvm_kick_cpu`). Everywhere else the waiter spins, as it did under the ticket lock.
//!
//! The hypercall instruction is `VMCALL` on Intel and `VMMCALL` on AMD and Hygon (the same
//! document's opening). KVM also accepts the other one, by trapping its undefined-opcode fault, but
//! that costs a second exit.
//!
//! # BUGS
//!
//! - The park path runs only under KVM with the feature offered. TCG, which the system tests use,
//!   never offers it, so no gate in the tree halts a waiter here; the x86_64 measurement under KVM
//!   is its one exercise.
//! - Detection reads the boot CPU only, like every gate in `isa` (its BUGS).
//!
//! Name: provisional. `lock_parking` says what the module does for which caller; considered
//! `paravirtual_unhalt`, the KVM mechanism, which names only this architecture's half.

use core::sync::atomic::{AtomicU8, Ordering};

use super::instructions;
use super::isa::cpuid;

/// No kick is available, so no waiter halts.
const NOT_OFFERED: u8 = 0;
/// KVM offers the kick; the hypercall instruction is `VMCALL`.
const KICK_BY_VMCALL: u8 = 1;
/// KVM offers the kick; the hypercall instruction is `VMMCALL`.
const KICK_BY_VMMCALL: u8 = 2;

/// Which of the three above this machine is, written once by [`initialize`] before a second CPU
/// runs, and [`NOT_OFFERED`] until then.
static KICK: AtomicU8 = AtomicU8::new(NOT_OFFERED);

/// `KVM_HC_KICK_CPU` (`hypercalls.rst`, section 5).
const KICK_CPU_HYPERCALL: u64 = 5;

/// `KVM_FEATURE_PV_UNHALT`, a bit of `EAX` in leaf `0x40000001` (`cpuid.rst`).
const PARAVIRTUAL_UNHALT: u32 = 1 << 7;

/// The hypervisor-present bit, `ECX` bit 31 of leaf 1 (Intel SDM Vol. 2A, "CPUID", table "Feature
/// Information Returned in the ECX Register", reserved there and set by every hypervisor).
const HYPERVISOR_PRESENT: u32 = 1 << 31;

/// **Find whether KVM offers the kick, on the boot CPU**, before any other CPU starts. Leaves the
/// waiter spinning on anything but KVM with `KVM_FEATURE_PV_UNHALT`.
pub(crate) fn initialize() {
    if cpuid(1).ecx & HYPERVISOR_PRESENT == 0 {
        return;
    }
    let signature = cpuid(0x4000_0000);
    // "KVMKVMKVM\0\0\0" in EBX, ECX and EDX, as `cpuid.rst` gives it.
    let kvm = signature.ebx == u32::from_le_bytes(*b"KVMK")
        && signature.ecx == u32::from_le_bytes(*b"VMKV")
        && signature.edx == u32::from_le_bytes(*b"M\0\0\0");
    if !kvm || signature.eax < 0x4000_0001 || cpuid(0x4000_0001).eax & PARAVIRTUAL_UNHALT == 0 {
        return;
    }
    let vendor = cpuid(0);
    let amd_like = [
        (*b"Auth", *b"enti", *b"cAMD"),
        (*b"Hygo", *b"nGen", *b"uine"),
    ]
    .iter()
    .any(|(b, d, c)| {
        vendor.ebx == u32::from_le_bytes(*b)
            && vendor.edx == u32::from_le_bytes(*d)
            && vendor.ecx == u32::from_le_bytes(*c)
    });
    let kick = if amd_like {
        KICK_BY_VMMCALL
    } else {
        KICK_BY_VMCALL
    };
    KICK.store(kick, Ordering::Relaxed);
}

/// Whether this waiter may halt: KVM offers the kick, and this CPU has an APIC id in the roster,
/// which the kick names it by.
pub(crate) fn can_park() -> bool {
    KICK.load(Ordering::Relaxed) != NOT_OFFERED && crate::smp::hwid(crate::cpu::id()).is_some()
}

/// Halt with interrupts masked, until a kick, an NMI or a spurious exit. A kick sent before the
/// halt makes it return at once: KVM keeps the kick until the virtual CPU next halts
/// (`hypercalls.rst`, section 5).
pub(crate) fn park() {
    instructions::hlt();
}

/// Kick the virtual CPU of `cpu` out of its halt. Harmless when it is not halted: KVM then keeps
/// the kick for its next halt, which returns at once and checks the lock again.
pub(crate) fn wake(cpu: usize) {
    let Some(apic_id) = crate::smp::hwid(cpu) else {
        // The waiter checked its own id before it parked (`can_park`), so a slot with none never
        // parked.
        return;
    };
    // RBX carries the flags, 0. LLVM keeps RBX for itself, so the call saves and restores it
    // around the instruction rather than naming it as an operand.
    match KICK.load(Ordering::Relaxed) {
        KICK_BY_VMCALL => {
            // SAFETY: KVM offered `KVM_HC_KICK_CPU` (`initialize`); the call reads RAX, RBX and
            // RCX, returns a status in RAX, and touches no guest memory. RBX is restored.
            unsafe {
                core::arch::asm!(
                    "mov {saved}, rbx",
                    "xor ebx, ebx",
                    "vmcall",
                    "mov rbx, {saved}",
                    saved = out(reg) _,
                    inout("rax") KICK_CPU_HYPERCALL => _,
                    in("rcx") apic_id,
                    options(nomem, nostack),
                );
            }
        }
        KICK_BY_VMMCALL => {
            // SAFETY: as above, with AMD's spelling of the instruction.
            unsafe {
                core::arch::asm!(
                    "mov {saved}, rbx",
                    "xor ebx, ebx",
                    "vmmcall",
                    "mov rbx, {saved}",
                    saved = out(reg) _,
                    inout("rax") KICK_CPU_HYPERCALL => _,
                    in("rcx") apic_id,
                    options(nomem, nostack),
                );
            }
        }
        _ => {}
    }
}
