APLIC driver: one supervisor-level interrupt domain of the RISC-V Advanced Platform-Level
Interrupt Controller, in MSI delivery mode.

The APLIC writes each wire's chosen identity into one hart's IMSIC interrupt file. The IMSIC
takes the claim, through `stopei`; this driver owns each source's mode, target and enable bit,
and the one write a level source needs after service. See
nifeos/record:notes/interrupts/controller-drivers.md.

Prior art: OpenBSD's `sys/arch/riscv64/dev/aplic.c` (`aplic_attach`, `aplic_intr_establish`,
`aplic_intr`), which this follows, and FreeBSD's `sys/riscv/riscv/aplic.c` as a cross-check.
Where this differs: `aplic_attach` writes zero to every `setie` to disable the sources, which
the specification defines as changing nothing ("Set interrupt-enable bits"), so
[`initialize`] writes ones to every `clrie` instead.

# BUGS

- Every source armed is level high, as QEMU `virt` and the K3 wire all of theirs. One the device
  tree wires otherwise is refused (`arch::riscv64::interrupt_controller::confirm_route`);
  OpenBSD's `aplic_intr_establish` programs its mode.
