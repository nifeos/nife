# The VL805 behind the JH7110's port 0

*Name: provisional, minted 2026-12-09 (UTC) by milestone/163-port0-vl805-two-host-pcie.*

Milestone 163 (the JH7110's PCIe root complex), item "Port 0 and the VL805". The kernel carries
two PCIe hosts (`kernel/src/pci.rs`): the M.2 slot's port 1 is host 0, and port 0, behind which a
VisionFive 2 has VIA's VL805 xHCI controller (1106:3483), is host 1. Both ports number their buses
from 0, so a function's name is its host plus its bus, device and function.

## What Linux does for the VL805

Read in Linux v6.12, `drivers/usb/host/xhci-pci.c` and `xhci-mem.c`:

- `xhci_pci_quirks` keys on vendor 0x1106 and device 0x3483 (`PCI_DEVICE_ID_VIA_VL805`). It sets
  `XHCI_LPM_SUPPORT` and `XHCI_TRB_OVERFETCH`, and `dma_mask_bits = 36`. Any VIA part also gets
  `XHCI_RESET_ON_RESUME`.
- nife holds the 36-bit bound (`direct_memory_access_address_bits`). `XHCI_TRB_OVERFETCH`, which
  doubles each ring segment's allocation because the part reads past a segment's end, is not
  handled. A probe that only reads port status does not reach it.
- Linux loads no VL805 firmware. `xhci-pci.c` has no firmware path for 1106:3483. The one
  firmware-related driver, `drivers/reset/reset-raspberrypi.c`, asks a Raspberry Pi 4's VideoCore
  to reset the controller, and does not apply to a JH7110. Where this board's controller gets its
  firmware is not established here.

## What a bench boot needs

- The firmware's device tree has the `pcie` nodes `disabled` or with the wrong `compatible`
  (the port 1 bench results show it). The bench boot edits the tree in U-Boot to add a
  mainline-shaped node for each port. Port 0's node names PERST# on SYS GPIO pin 26.
- INTx for a JH7110 root port is one line of the platform interrupt controller per port with no
  swizzle: mainline's `jh7110.dtsi` gives sources 56 (port 0) and 57 (port 1). No board has
  confirmed either number (`jh7110_intx_source`).
- With no IOMMU, nife refuses the controller unless two things hold. The U-Boot `bootargs` line
  carries `nife.unconfined_dma=xhci` (a kernel command-line word that lists the driver classes the
  owner frees; the spelling is provisional), and the board has a bench proof. The proof is the
  constant `UNCONFINED_BENCH_PROVEN`, false until a bench run of this controller earns it. Until
  then only a `usb_host_probe` build, the instrument that makes that run, passes the proof check.
  Append the word to the line that already names `nife.progenitor=` and `nife.base=`, for example
  `setenv bootargs "${bootargs} nife.unconfined_dma=xhci"`. The kernel logs the controller as
  unconfined when it runs.
