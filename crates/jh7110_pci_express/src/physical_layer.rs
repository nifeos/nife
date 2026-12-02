//! The PHY's words and port 0's PHY mode bits in the two system controllers.
//!
//! The two tuning words and their values are OpenBSD's `sys/arch/riscv64/dev/stfpciephy.c`
//! (revision 1.2), and NetBSD's `sys/arch/riscv/starfive/jh7110_pciephy.c` (revision 1.3) writes
//! the same. Neither BSD touches port 0's mode bits: they leave the port as reset left it. The
//! fields are the technical reference manual's (`STG SYSCON` and `SYS SYSCON` register tables),
//! and every value the bring-up writes to them is the manual's reset value for that field, so
//! the writes undo whatever earlier firmware set for USB.
//!
//! Name: provisional, minted 2026-11-19 (UTC) by lane milestone/163-jh7110-pcie-root-complex.

/// The PHY's phase-locked loop (PLL) `KVCO` level word.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane milestone/163-jh7110-pcie-root-complex.
#[doc(alias = "PCIE_KVO_LEVEL", alias = "PCIE_KVCO_LEVEL")]
pub const OSCILLATOR_GAIN_LEVEL: u32 = 0x28;
/// The value OpenBSD's `stfpciephy.c` writes to [`OSCILLATOR_GAIN_LEVEL`].
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane milestone/163-jh7110-pcie-root-complex.
#[doc(alias = "PCIE_KVO_FINE_TUNE_LEVEL")]
pub const OSCILLATOR_GAIN_FINE_TUNE_LEVEL: u32 = 0x91;
/// The PHY's PLL `KVCO` tuning signal word.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane milestone/163-jh7110-pcie-root-complex.
#[doc(alias = "PCIE_KVO_TUNE_SIGNAL", alias = "PCIE_KVCO_TUNE_SIGNAL")]
pub const OSCILLATOR_GAIN_TUNE_SIGNAL: u32 = 0x80;
/// The value OpenBSD's `stfpciephy.c` writes to [`OSCILLATOR_GAIN_TUNE_SIGNAL`].
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane milestone/163-jh7110-pcie-root-complex.
#[doc(alias = "PCIE_KVO_FINE_TUNE_SIGNAL")]
pub const OSCILLATOR_GAIN_FINE_TUNE_SIGNALS: u32 = 0xc;
/// The PHY's PLL control word. NetBSD's `jh7110_pciephy.c` names it and never writes it.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane milestone/163-jh7110-pcie-root-complex.
#[doc(alias = "PCIE_USB3_PHY_PLL_CTL")]
pub const PHASE_LOCKED_LOOP_CONTROL: u32 = 0x7c;
/// [`PHASE_LOCKED_LOOP_CONTROL`] and [`USB_SELECT`]: the USB 3 PHY is on. Cleared for PCI
/// Express. In [`USB_SELECT`] the manual names it `u0_plda_pcie_usb3_phy_enable`, reset value 0;
/// in [`PHASE_LOCKED_LOOP_CONTROL`] no BSD driver and no public document names the bit.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane milestone/163-jh7110-pcie-root-complex.
#[doc(alias = "u0_plda_pcie_usb3_phy_enable")]
pub const USB3_PHYSICAL_LAYER_ENABLE: u32 = 1 << 4;
/// Port 0's PHY mode word in the STG system controller (the tree's first `stg-syscon` cell).
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane milestone/163-jh7110-pcie-root-complex.
pub const MODE: u32 = 0x148;
/// [`MODE`]: the mode field, bits 21:20, zero for PCI Express, which is its reset value.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane milestone/163-jh7110-pcie-root-complex.
#[doc(alias = "u0_plda_pcie_phy_mode")]
pub const MODE_MASK: u32 = 0x3 << 20;
/// Port 0's USB selection word in the STG system controller (the second cell).
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane milestone/163-jh7110-pcie-root-complex.
pub const USB_SELECT: u32 = 0x1f4;
/// [`USB_SELECT`]: the USB 3 bus width field, bits 3:2.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane milestone/163-jh7110-pcie-root-complex.
#[doc(alias = "u0_plda_pcie_usb3_bus_width")]
pub const USB3_BUS_WIDTH_MASK: u32 = 0x3 << 2;
/// [`USB_SELECT`]: the bus width the PCI Express mode selects, 2 in the field, which is its reset
/// value.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane milestone/163-jh7110-pcie-root-complex.
pub const USB3_BUS_WIDTH: u32 = 1 << 3;
/// Port 0's PHY connection word in the SYS system controller (the tree's `sys-syscon` cell).
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane milestone/163-jh7110-pcie-root-complex.
pub const CONNECT: u32 = 0x18;
/// [`CONNECT`]: split the USB power-down reset; cleared for both modes, its reset value.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane milestone/163-jh7110-pcie-root-complex.
#[doc(alias = "u0_pdrstn_split_sw_usbpipe_plugen")]
pub const USB_POWER_DOWN_RESET_SPLIT: u32 = 1 << 17;
