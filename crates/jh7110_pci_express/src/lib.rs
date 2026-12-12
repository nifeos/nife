#![cfg_attr(not(test), no_std)]
//! The `StarFive` JH7110's Peripheral Component Interconnect (PCI) Express root complex, as pure
//! logic: the `PLDA` `XpressRICH` bridge's registers ([`bridge`]), the `StarFive` glue in the
//! system top group (STG) controller and the physical (PHY) layer, the bring-up sequence
//! ([`bring_up`]) and the root port's bus and window assignment ([`root_port`]).
//!
//! The JH7110 has two ports. On a `VisionFive` 2, port 1 is the M.2 M-key slot and port 0 carries
//! the board's Universal Serial Bus (USB) 3 controller. Once [`bring_up`] has run, a port's `cfg`
//! window answers configuration requests in the Enhanced Configuration Access Mechanism (ECAM)
//! layout, so `pci_configuration_space` walks it as it walks QEMU's generic host. Nothing here
//! reads a device tree or touches memory: the caller supplies a [`Registers`] implementation over
//! the five windows a bring-up writes.
//!
//! Three BSDs drive this controller, and every offset and bit here that they cover agrees with
//! them. Where they differ in a value or a step, the code follows one of them: a window's size
//! field is its base-2 logarithm less one (FreeBSD, and `PolarFire`), where OpenBSD and NetBSD's
//! memory windows write one more; the identification word keeps its revision, which OpenBSD
//! overwrites; and the outbound windows come after `PERST#` is released, where OpenBSD programs
//! them before. The three are OpenBSD's `sys/arch/riscv64/dev/stfpcie.c` (revision 1.4), `stfpciephy.c` (revision 1.2) and
//! `stfpinctrl.c` (revision 1.4); NetBSD's `sys/arch/riscv/starfive/jh7110_pcie.c` (revision 1.3)
//! and `jh7110_pciephy.c` (revision 1.3); and FreeBSD's `sys/riscv/starfive/jh7110_pcie.c` (commit
//! `c0771d8c78b4`). Microchip's `PolarFire` system-on-chip bare-metal library (`pf_pcie_regs.h` and
//! `pf_pcie_types.h`, commit `3b8e2574ff56`) drives the same `PLDA` bridge and settles what the
//! drivers leave unnamed. The JH7110 technical reference manual (`StarFive` document
//! `JH7110-TRMEN-001`) gives the memory map and the system controller fields, and `StarFive`'s
//! U-Boot tree for the `VisionFive` 2 (`starfive_visionfive2.dts`, commit `c4c67bb66ae6`) gives the
//! `PERST#` pins. Each spelled-out name carries one of those sources' spellings as its alias, so
//! searching the documentation for `GEN_SETTINGS` finds [`bridge::GENERAL_SETTINGS`].
//!
//! # BUGS
//!
//! - The fundamental reset pin's (`PERST#`) pad configuration (input enable, Schmitt trigger,
//!   bias) is left as reset leaves it. OpenBSD's `stfpinctrl_jh7110_config_pin` clears those
//!   three when it turns the pin into an output; the output itself does not depend on them.
//! - The root port forwards one bus. A PCI Express switch behind it would need a subordinate bus
//!   number above 1.
//! - No `vpcie3v3` regulator is driven: the `VisionFive` 2's tree names none.
//! - Inbound entry 0's enable bit is never set, so a device's direct memory access relies on reset
//!   or earlier firmware leaving the entry enabled, as NetBSD's `jh7110_pcie_atr_init` and
//!   FreeBSD's `jh7110_pcie_set_atr` do.
//! - The bridge's interrupt registers are named in [`bridge`], and nothing here programs them.
//!
//! Name: provisional, minted 2026-11-19 (UTC) by lane milestone/163-jh7110-pcie-root-complex,
//! after the chip and the bus as `pci_configuration_space` spells it. calef has not named it.

// Compile the README's example as a documentation test, so it cannot drift from the code.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub mod bridge;
mod bring_up;
pub mod general_purpose_input_output;
pub mod glue;
pub mod physical_layer;
mod port;
pub mod root_port;

pub use bring_up::{
    Block, BroughtUp, Failure, LINK_POLL_INTERVAL_MILLISECONDS, LINK_POLLS,
    RESET_HOLD_MILLISECONDS, Registers, bring_up,
};
pub use port::{
    PHYSICAL_LAYER_SIZE_BYTES, Port, PortNumber, SYSTEM_CONTROLLER,
    SYSTEM_GENERAL_PURPOSE_INPUT_OUTPUT, SYSTEM_TOP_GROUP_CONTROLLER, Window,
};

#[cfg(kani)]
mod verification;

#[cfg(test)]
mod simulation;
#[cfg(test)]
mod tests;
