The interrupt controller, RISC-V: the PLIC, or the AIA where the device tree names one.

The arch side of the portable `arch::interrupt_controller` surface, the twin of aarch64's GIC
adapter, resolving to `drivers::plic`, or to `drivers::aplic` and this hart's IMSIC interrupt
file (`imsic`), so the driver names stay inside `arch/` (DECISIONS §4 (kernel shape)). The
choice is made at [`initialize`]: the AIA when the tree names its supervisor interrupt files,
else the PLIC. See nifeos/record:notes/riscv-port/traps.md.

Under the AIA an interrupt number is an IMSIC identity. A wired source keeps its APLIC source
number; the numbers above the sources are the message vectors [`alloc_msi_vector`] hands out,
so a PCI function gets a vector of its own rather than a share of an INTx line.

# BUGS

- Under the AIA a wired source above [`highest_wired_source`], or one the tree wires as edge or
  active low, is refused at boot, at the bind and at [`enable`]. OpenBSD's `aplic_intr_establish`
  gives each an identity and its mode.
- A message the last owner's function sent and nobody took can wake a vector's next owner once.
- A vector or wired source stays on its first hart, even when that hart goes offline.
