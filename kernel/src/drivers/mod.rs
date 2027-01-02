//! Device drivers.
//!
//! A driver never reaches into a kernel global. It is handed what it needs
//! (a base address, later a DMA allocator, later an interrupt registration) and
//! knows nothing about the rest of the kernel. That rule is cheap now and is what
//! keeps the microkernel door open later. See DECISIONS §4.

// The GIC interrupt-controller driver, aarch64's. Gated now (milestone 20): portable code names
// `arch::interrupt_controller`, not `drivers::gic`, so the only things that reach the GIC are aarch64 arch code
// (exceptions, timer) and the aarch64 `arch::interrupt_controller` adapter. RISC-V's analog is `plic`. This gating is
// the last of the HAL leaks closed: a new ISA is a new `arch/` directory, not a diff across the
// kernel (DECISIONS §4 (kernel shape), §17 (the second
// architecture: RISC-V, and the page-table format trait)). aarch64 interrupt tests in portable
// files stay `cfg(test)`, aarch64-only.
#[cfg(target_arch = "aarch64")]
pub mod gic;
// Its GICv3 sibling (milestone 227): the distributor and redistributors, memory-mapped. The GICv3
// CPU interface is system registers and so lives in `arch/aarch64/gic_cpu_interface.rs`; the
// aarch64 `arch::interrupt_controller` adapter picks the version at boot and is the only caller of
// either.
#[cfg(target_arch = "aarch64")]
pub mod gicv3;
#[cfg(target_arch = "aarch64")]
#[doc(alias = "ITS")]
pub mod interrupt_translation_service;

// The kernel's constructor for a mapped register window: a physical range through the direct map,
// wrapped so a driver reaches registers through the window and not a bare mapped address.
pub(crate) mod register_window;

// The PL011 UART, aarch64's `virt` console. Used only by the console (via a compile-time alias), so
// it gates cleanly. RISC-V's `virt` has an NS16550 instead, and so does x86 (at an I/O port rather
// than a memory address, which is a `RegisterSpace` in that driver rather than a second driver).
#[cfg(any(target_arch = "riscv64", target_arch = "x86_64"))]
pub mod ns16550;
#[cfg(target_arch = "aarch64")]
pub mod pl011;

// The PLIC, RISC-V's interrupt controller (milestone 20). Gated to riscv: it is the PLIC analog of
// the aarch64-only device-interrupt path. Pure MMIO Rust; takes its base and context from the caller.
#[cfg(target_arch = "riscv64")]
pub mod plic;

// The APLIC, the RISC-V AIA's wired-interrupt half (milestone 1065 (MSI replaces the interrupt
// lines on aarch64 and riscv64)), in MSI delivery mode. Gated to riscv64 for the PLIC's reason.
// Pure MMIO Rust; the IMSIC half is CSRs and so lives in `arch/riscv64/imsic.rs`, and
// `arch::interrupt_controller` picks between the two controllers.
#[cfg(target_arch = "riscv64")]
pub mod aplic;

// The JH7110's clock and reset generator (milestone 220). Gated to riscv64: the JH7110 is a
// RISC-V SoC, so on the other two architectures the module would be dead code naming a device
// that cannot be present. Pure MMIO Rust over the `jh7110_clock_and_reset` crate's offsets; takes its base and
// its plan from the caller and holds no state of its own. It serves the things the kernel
// brings up itself before any server is spawned: the PCI Express root port (milestone 163) and, in
// a soak or the storage bench's self-reset that arms it, the watchdog. Every other device, the PMIC
// bus among them, goes through the clock and reset server.
#[cfg(target_arch = "riscv64")]
pub mod jh7110_clock_and_reset;

// The JH7110's PCI Express root complex (milestone 163 (the JH7110's PCIe root complex)): the
// volatile half of the `jh7110_pci_express` crate, one register page per window, each base passed
// in.
#[cfg(target_arch = "riscv64")]
pub mod jh7110_pci_express;

// The JH7110's watchdog (milestone 593 (a wedged kernel resets itself), provisional), only in a
// build that arms it: the soak's supervisor and the storage bench's self-reset are its callers.
// Pure MMIO over the `jh7110_watchdog` crate's sequences; takes its base from the caller.
#[cfg(jh7110_watchdog_built)]
pub mod jh7110_watchdog;

// **QEMU's `ramfb`**, milestone 243 (a machine with no serial port): the guest supplies the pixels
// and `fw_cfg` tells the emulator where they are. Not gated by architecture, because the question
// it answers is "does this machine have a display the kernel can write to", and the two `virt`
// boards answer yes while `x86_64` answers with a real UEFI aperture instead.
// `kernel/src/screen.rs` is its one caller and owns the memory; this file holds only the register
// poking, and takes its base address from the caller.
pub mod ramfb;
