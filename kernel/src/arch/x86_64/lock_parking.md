Parking a queue-lock waiter, `x86_64`: halt only where the hypervisor can unhalt it.

A waiter for `IPC_TABLES` has interrupts masked. `HLT` with interrupts masked stops the processor
until an NMI, an SMI, INIT or a reset (Intel SDM, 325383-093US, Vol. 2A, "HLT"), so on bare metal no
reschedule interrupt could end it, and a waiter here never parks there. KVM offers the exception: a
guest that finds `KVM_FEATURE_PV_UNHALT` (bit 7 of `EAX` in leaf `0x40000001`, after the `KVMKVMKVM`
signature at leaf `0x40000000`; Linux `Documentation/virt/kvm/x86/cpuid.rst`) may halt a virtual CPU
with interrupts masked. It may wake the virtual CPU with the `KVM_HC_KICK_CPU` hypercall (number 5,
the target's APIC id in `RCX`, flags 0 in `RBX`; `Documentation/virt/kvm/x86/
hypercalls.rst`, section 5), as Linux's `kvm_wait` and `kvm_kick_cpu` do. Elsewhere it spins. The
hypercall is `VMCALL` on Intel and `VMMCALL` on AMD and Hygon (`hypercalls.rst`'s opening); KVM
traps the other one too, at the cost of a second exit.

# BUGS

- TCG, which the system tests use, never offers the feature, so no gate halts a waiter here;
  the KVM measurement of milestone 1249 (`IPC_TABLES` becomes a queue lock whose waiters park)
  is its one exercise.
- Detection reads the boot CPU only, like every gate in `isa` (its BUGS).
