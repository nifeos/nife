**A direct driver that aims its device's DMA at the interrupt message window raises no vector
it does not own** (milestone 1068 (the kernel turns interrupt remapping on where an IOMMU offers
it) step 5, on x86_64, the variant where the message is borne by the device's own DMA rather
than written through the MSI-X table). A direct grant hands the driver the rings, so the driver
can name the message window as a buffer, and the device's write there is an interrupt request
rather than DMA: the IOMMU's translation never sees it, and only interrupt remapping stands
between it and every vector on the machine. The attacker asks the device for no completion
interrupts, then sweeps every remapping handle the kernel can hand out and four past the table,
one remappable-format message each (`run_aim_message_window_direct` in
`components/src/block_driver_roles.rs`). Every vector that takes a message meanwhile must be
one the kernel handed to this disk's own requester id; a vector no one was handed counts
against it too. Only vectors at or above 32 are counted: a message delivered as an NMI, SMI or
INIT, or on an exception vector, would not show.

Controls: the role runs first with its message descriptor aimed back into its DMA region, and
no vector may rise then, or the device ignores the request for no completion interrupts or
something else is raising interrupts, and the sweep could not tell a forgery apart; the test
skips. On VT-d, where the handle alone picks the entry, the sweep then names each of the disk's
own entries once, so its own vectors must take exactly one message each, or the window delivers
nothing and the sweep proves nothing. On AMD-Vi the data word, which the attacker does not
choose, picks the entry, so no own message is skipped as unproven rather than failed.

Prior art: OpenBSD's `domain_create` in `sys/dev/acpi/acpidmar.c` 1.21 reserves the window in
every domain and leaves remapping as firmware set it, so where firmware left it off a device
there can raise any vector; FreeBSD's `dmar_ir_program_irte` (`sys/x86/iommu/intel_intrmap.c`)
binds each entry to one requester id, as `remapped_entry` in `kernel/src/arch/x86_64/iommu.rs`
does.

QEMU 11.1.2 checks neither unit's requester id on a device's DMA write to the window (the BUGS
sections of `kernel/src/arch/x86_64/iommu.rs` and `amd_vi.rs`), so under a hypervisor a message
on another requester's vector is printed and the test skipped. A virtio disk exists only under
a hypervisor, so the assertion that no other vector rises runs nowhere today: the bare-metal
half of step 5 waits on a role that drives a real DMA device the same way.

Falsification: attested 2026-12-02. For the positive control only: with the role's message
descriptor aimed back into its DMA region, so no message is written, it fails on VT-d under
QEMU. The no-other-vector assertion is unfalsified: every defect it guards against changes
nothing QEMU delivers, since QEMU already delivers other requesters' vectors, and no gate runs
it on bare metal.
