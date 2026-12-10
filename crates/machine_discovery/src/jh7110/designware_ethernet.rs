//! Where the JH7110's first Ethernet port and its AON syscon are, what the board wired to the port,
//! and the one syscon field that tells the media access controller (MAC) it is talking the reduced
//! gigabit media-independent interface (RGMII), for `designware_ethernet_quality_of_service`.
//!
//! The port and its physical (PHY) layer device came with milestone 53 (the board's own
//! peripherals: network and storage on real silicon). The driver crate knows no system-on-chip, so
//! every JH7110 fact it needs is here: the compatible strings and node names, both port addresses,
//! the bus configuration, the PHY's fallback settings, and the always-on syscon's window and
//! interface-select field.
//!
//! The shape follows OpenBSD's `if_dwqe_fdt.c` (`dwqe_fdt_attach`, `dwqe_setup_jh7110`), read for
//! facts: the controller's address picks the port, the `phy-mode` picks the interface select, the
//! physical layer device's node supplies its delays. The board's U-Boot hands over **the vendor's
//! own tree**, not the mainline device tree, and the two spell the controller differently (vendor
//! compatible, physical layer device as register values, interface select in board code). Both
//! are read here, and their shared facts agree. A constant copied from a source spells out what
//! the source abbreviates, and the source's spelling, `JH7110_` prefix included, is in its
//! documentation and in a `#[doc(alias)]`.
//!
//! Name: provisional, minted 2026-10-25 (UTC) by lane crates-stand-alone-cuts, after the crate it
//! serves. calef has not named it.

use designware_ethernet_quality_of_service::motorcomm_physical_layer_device::{
    PadDriveStrength, Settings, SettingsSource,
};
use designware_ethernet_quality_of_service::network_interface_controller::BusConfiguration;
use device_tree_blob::{DeviceTreeBlob, Error, Region};

use crate::root_register_regions;

/// Mainline's compatible for both ports.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
pub const COMPATIBLE_MAINLINE: &[u8] = b"starfive,jh7110-dwmac";
/// The vendor U-Boot's compatible for both ports, the one the board's firmware serves.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
pub const COMPATIBLE_VENDOR: &[u8] = b"starfive,jh7110-eqos-5.20";
/// Both spellings, in the order to try them: mainline's first.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
pub const COMPATIBLES: [&[u8]; 2] = [COMPATIBLE_MAINLINE, COMPATIBLE_VENDOR];

/// The physical address of the registers of the first gigabit media access controller (GMAC),
/// `gmac0`, in both trees and in OpenBSD's port table.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
pub const GMAC0_REGISTERS_PHYSICAL_ADDRESS: u64 = 0x1603_0000;
/// The physical address of the registers of the Gigabit MAC `gmac1`.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
pub const GMAC1_REGISTERS_PHYSICAL_ADDRESS: u64 = 0x1604_0000;

/// The DMA system bus mode's burst-length bits for 256, 128, 64 and 32 beats, bits 7 to 4
/// (`GMAC_SYS_BUS_MODE_BLEN_256` to `BLEN_32` in OpenBSD's `sys/dev/ic/dwqereg.h`, commit
/// `59ec3ab4d107`; `sys/dev/fdt/if_dwqe_fdt.c`, revision 1.21, reads `snps,blen` into `sc_blen`,
/// and `dwqe.c` maps each burst length there to its bit): what
/// `snps,blen = <256 128 64 32 0 0 0>` permits.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates. calef
/// has not named it.
pub const BUS_BURST_BEATS_256_128_64_32_PERMITTED: u32 = 0xf0;

/// **The board's bus configuration**, identical in both trees: `snps,fixed-burst`,
/// `snps,no-pbl-x8`, `snps,force_thresh_dma_mode`, `snps,txpbl = <16>`, `snps,rxpbl = <16>`, and
/// the `stmmac-axi-config` node's `snps,blen = <256 128 64 32 0 0 0>` with both outstanding-request
/// limits `0xf`. Carried as a constant rather than read, because the tree's spelling of it is the
/// one thing both trees share verbatim and parsing it would add a failure path for no new fact.
/// The kernel's bring-up and the control process both pass it in `bring_up::Inputs`.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
pub const BUS_CONFIGURATION: BusConfiguration = {
    let mut c = BusConfiguration::new(16, 16);
    c.fixed_burst = true;
    c.threshold_mode = true;
    c.bus_burst_beats_permitted = BUS_BURST_BEATS_256_128_64_32_PERMITTED;
    c.read_outstanding = 0xf;
    c.write_outstanding = 0xf;
    c
};

/// **The board's `gmac0` physical layer device settings when a tree states neither spelling**:
/// delay selects of 10 each way, receive clock and data drive codes 6 and 3, and the transmit
/// clock inverted at every speed. Both trees give these delays for `gmac0`, so a tree that names
/// neither spelling still gets the board it is on, and [`SettingsSource::Fallback`] says so. The
/// inversion follows the vendor tree, which inverts at all three speeds; mainline's v1.3b tree sets
/// only `tx-clk-100-inverted` and `tx-clk-1000-inverted`, so the two disagree at 10 Mbit/s, and
/// which is right there has not been measured on the board.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates. calef
/// has not named it.
pub const PORT_0_FALLBACK_SETTINGS: Settings = Settings::new(
    0xa,
    false,
    0xa,
    PadDriveStrength::Code(6),
    PadDriveStrength::Code(3),
    [true, true, true],
    SettingsSource::Fallback,
);

/// The always-on system controller's window: mainline's `aon_syscon: syscon@17010000` and the
/// vendor's `aon_syscon@17010000`, both `0x1000` long.
pub(crate) const ALWAYS_ON_SYSTEM_CONTROLLER_BASE_PHYSICAL_ADDRESS: u64 = 0x1701_0000;
/// Its size.
pub(crate) const ALWAYS_ON_SYSTEM_CONTROLLER_SIZE_BYTES: u64 = 0x1000;
/// Mainline's compatible for it. The vendor's node says only `syscon`, which names nothing.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
#[doc(alias = "aon")]
pub const COMPATIBLE_ALWAYS_ON_SYSTEM_CONTROLLER: &[u8] = b"starfive,jh7110-aon-syscon";
/// The vendor's node name for it, which names `aon_syscon@17010000`.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
#[doc(alias = "aon")]
pub const ALWAYS_ON_SYSTEM_CONTROLLER_NODE: &[u8] = b"aon_syscon";
/// The always-on system controller register holding `gmac0`'s interface select, at byte
/// offset `0xc` of the controller: mainline's `<&aon_syscon 0xc 0x12>` second cell, the vendor's
/// `AON_SYSCFG_12`.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
#[doc(alias = "AON_SYSCFG_12")]
pub const GMAC0_INTERFACE_SELECT_REGISTER: u64 = 0xc;
/// The field's shift: mainline's third cell `0x12`, the vendor's `GMAC5_0_SEL_I_SHIFT`.
pub(crate) const PORT_0_SYSTEM_CONTROLLER_SHIFT: u32 = 18;
/// The field is three bits wide (OpenBSD's `((1U << 3) - 1) << shift`; the vendor's mask
/// `0x1c0000`).
pub(crate) const SYSTEM_CONTROLLER_FIELD: u32 = 0x7;
/// **JH7110 physical layer device interface select, RGMII** (`JH7110_PHY_INTF_RGMII`, `if_dwqe_fdt.c`); the
/// vendor's `BIT(SHIFT)` for 1000M.
#[doc(alias = "rgmii interface select")]
#[doc(alias = "JH7110_PHY_INTF_RGMII")]
pub(crate) const REDUCED_GIGABIT_MEDIA_INDEPENDENT_INTERFACE_SELECT: u32 = 1;

/// **The syscon word with `gmac0`'s interface select set to RGMII**, the reduced gigabit
/// media-independent interface (the MAC-to-physical layer device wiring both JH7110 boards use), every other field
/// kept.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
#[doc(alias = "rgmii")]
pub const fn select_reduced_gigabit_media_independent_interface(word: u32) -> u32 {
    (word & !(SYSTEM_CONTROLLER_FIELD << PORT_0_SYSTEM_CONTROLLER_SHIFT))
        | REDUCED_GIGABIT_MEDIA_INDEPENDENT_INTERFACE_SELECT << PORT_0_SYSTEM_CONTROLLER_SHIFT
}

/// The interface value fits the field the function clears, which the compiler checks here: a
/// value inside the field shares no bit with the word outside it, so the `|` in
/// `select_reduced_gigabit_media_independent_interface` is its `^` for every word.
const _: () = assert!(
    REDUCED_GIGABIT_MEDIA_INDEPENDENT_INTERFACE_SELECT & SYSTEM_CONTROLLER_FIELD
        == REDUCED_GIGABIT_MEDIA_INDEPENDENT_INTERFACE_SELECT
);

/// The interface select a syscon word holds for `gmac0`.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
pub const fn gmac0_interface_select(word: u32) -> u32 {
    (word >> PORT_0_SYSTEM_CONTROLLER_SHIFT) & SYSTEM_CONTROLLER_FIELD
}

/// **The board's `gmac1` physical layer device settings when a tree states neither spelling**: the
/// values both of radon's trees give `gmac1` (the vendor's `rx_delay_sel = <2>`, `tx_delay_sel =
/// <0>`, the mainline's 300 ps and 0 ps), with the drive codes `gmac0` uses. The transmit clock
/// is inverted at 10 and 100 Mbit/s as the vendor's tree has it, and not at 1000 Mbit/s, where the
/// two trees agree. At 10 Mbit/s mainline's tree inverts nothing, so the two disagree there, and
/// which is right has not been measured on the board.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane 940-radon-second-ethernet-port. calef has
/// not named it.
pub const PORT_1_FALLBACK_SETTINGS: Settings = Settings::new(
    0x2,
    false,
    0x0,
    PadDriveStrength::Code(6),
    PadDriveStrength::Code(3),
    [true, true, false],
    SettingsSource::Fallback,
);

/// The shift of `gmac1`'s interface select in its syscon word: mainline's `starfive,syscon =
/// <&sys_syscon 0x90 0x2>` third cell (the vendor's `GMAC5_1_SEL_I_SHIFT`).
pub(crate) const PORT_1_SYSTEM_CONTROLLER_SHIFT: u32 = 2;
/// The byte offset of `gmac1`'s interface select in the system (not always-on) syscon:
/// mainline's `<&sys_syscon 0x90 0x2>` second cell. Read from mainline's tree source; the vendor
/// U-Boot's value has not been read.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane 940-radon-second-ethernet-port. calef has
/// not named it.
#[doc(alias = "SYS_SYSCON_36")]
pub const PORT_1_INTERFACE_SELECT_REGISTER: u64 = 0x90;
/// The base of the system syscon that holds `gmac1`'s interface select: `sys_syscon@13030000`, the
/// same controller the clock and reset crate calls its system controller.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane 940-radon-second-ethernet-port. calef has
/// not named it.
pub const SYSTEM_CONTROLLER_BASE_PHYSICAL_ADDRESS: u64 = 0x1303_0000;

/// Which syscon holds a port's interface select.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane 940-radon-second-ethernet-port. calef has
/// not named it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterfaceSelectController {
    /// The always-on syscon (`0x1701_0000`), which holds `gmac0`'s select.
    AlwaysOn,
    /// The system syscon (`0x1303_0000`), which holds `gmac1`'s select.
    System,
}

/// **One Ethernet port's JH7110 facts**: where its registers are, where its interface select
/// lives, and the settings its physical layer device keeps when a tree states none.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane 940-radon-second-ethernet-port. calef has
/// not named it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Port {
    /// The port's number: 0 for `gmac0`, 1 for `gmac1`.
    pub index: u8,
    /// The physical address of the port's registers.
    pub registers_physical_address: u64,
    /// The syscon holding the port's interface select.
    pub interface_select_controller: InterfaceSelectController,
    /// The byte offset of the interface select's word in that syscon.
    pub interface_select_register: u64,
    /// The field's shift in that word.
    pub interface_select_shift: u32,
    /// The physical layer device settings used when a tree states none.
    pub fallback_settings: Settings,
}

impl Port {
    /// **The syscon word with this port's interface select set to RGMII**, every other field kept.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane 940-radon-second-ethernet-port. calef has
    /// not named it.
    #[must_use]
    pub const fn select_reduced_gigabit_media_independent_interface(&self, word: u32) -> u32 {
        (word & !(SYSTEM_CONTROLLER_FIELD << self.interface_select_shift))
            | REDUCED_GIGABIT_MEDIA_INDEPENDENT_INTERFACE_SELECT << self.interface_select_shift
    }

    /// The interface select a syscon word holds for this port.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane 940-radon-second-ethernet-port. calef has
    /// not named it.
    #[must_use]
    pub const fn interface_select(&self, word: u32) -> u32 {
        (word >> self.interface_select_shift) & SYSTEM_CONTROLLER_FIELD
    }
}

/// **The JH7110's two Ethernet ports**, `gmac0` then `gmac1`, in the order the boot policy tries
/// them.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane 940-radon-second-ethernet-port. calef has
/// not named it.
pub const PORTS: [Port; 2] = [
    Port {
        index: 0,
        registers_physical_address: GMAC0_REGISTERS_PHYSICAL_ADDRESS,
        interface_select_controller: InterfaceSelectController::AlwaysOn,
        interface_select_register: GMAC0_INTERFACE_SELECT_REGISTER,
        interface_select_shift: PORT_0_SYSTEM_CONTROLLER_SHIFT,
        fallback_settings: PORT_0_FALLBACK_SETTINGS,
    },
    Port {
        index: 1,
        registers_physical_address: GMAC1_REGISTERS_PHYSICAL_ADDRESS,
        interface_select_controller: InterfaceSelectController::System,
        interface_select_register: PORT_1_INTERFACE_SELECT_REGISTER,
        interface_select_shift: PORT_1_SYSTEM_CONTROLLER_SHIFT,
        fallback_settings: PORT_1_FALLBACK_SETTINGS,
    },
];

/// What the tree says about a port.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Discovered {
    /// The physical address of the window holding the controller's registers.
    pub registers_physical_address: u64,
    /// The size of that window, in bytes.
    pub registers_size_bytes: u64,
    /// The first `interrupts` cell, `macirq`.
    pub interrupt: Option<u32>,
    /// Which spelling matched.
    pub compatible: &'static [u8],
    /// Whether `status` is absent, `"okay"` or `"ok"`.
    pub status_okay: bool,
    /// The station's media access control (MAC) address, from `local-mac-address`, which the
    /// board's U-Boot writes into the tree it hands over from the electrically erasable programmable read-only memory (EEPROM)'s address (its
    /// `fdt_fixup_ethernet`, through the `ethernet0` alias). `None` when the tree has none, and
    /// then the driver falls back to what the address registers hold.
    #[doc(alias = "mac_address")]
    pub station_mac_address: Option<[u8; 6]>,
    /// Whether `phy-mode` names an RGMII (reduced gigabit media-independent interface) variant.
    /// Both trees say `rgmii-id`; anything else is a board this driver has no interface select
    /// for.
    #[doc(alias = "rgmii")]
    pub reduced_gigabit_media_independent_interface: bool,
    /// The physical layer device's management data input/output (MDIO) address: its node's `reg`, else its unit address, else 0.
    #[doc(alias = "phy")]
    pub physical_layer_device_bus_address: u8,
    /// The physical layer device's board settings, and which spelling they were read from.
    #[doc(alias = "phy")]
    pub physical_layer_device: Settings,
}

/// The default RGMII internal delay when a mainline-style node gives one delay and not the
/// other: OpenBSD's `1950`.
const DEFAULT_DELAY_PICOSECONDS: u32 = 1950;

/// The prefix of a physical layer device's node name in the vendor tree: the node is the port
/// node's child, found by this prefix because the vendor tree gives it no `phy-handle`.
/// `gmac0`'s is `ethernet-phy@0` and `gmac1`'s is `ethernet-phy@1`.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
#[doc(alias = "phy")]
pub const VENDOR_PHYSICAL_LAYER_DEVICE_NODE: &[u8] = b"ethernet-phy@";

/// The first cell of a property, big-endian, as every device-tree cell is: `interrupts`'s first
/// interrupt, `phy-handle`'s phandle, a `reg`'s first word.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
#[must_use]
pub fn first_cell(value: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(value.get(..4)?.try_into().ok()?))
}

impl Discovered {
    /// **The port, from its node.** `registers_physical_address` and `registers_size_bytes` are its `reg`, `compatible` the
    /// [`COMPATIBLES`] entry it matched, `property(name)` the port node's property `name`, and
    /// `physical_layer_device` what [`mainline_physical_layer_device`] or
    /// [`vendor_physical_layer_device`] read: mainline's when the node has a `phy-handle`, the
    /// vendor's otherwise.
    ///
    /// # Errors
    ///
    /// Propagates the first error `property` returns.
    ///
    /// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
    /// as the driver crate spelled it. calef has not named it.
    pub fn from_node<'t, E>(
        registers_physical_address: u64,
        registers_size_bytes: u64,
        compatible: &'static [u8],
        mut property: impl FnMut(&[u8]) -> Result<Option<&'t [u8]>, E>,
        physical_layer_device: (u8, Settings),
    ) -> Result<Self, E> {
        let status_okay =
            property(b"status")?.is_none_or(|v| matches!(v, b"okay\0" | b"okay" | b"ok\0" | b"ok"));
        let station_mac_address = property(b"local-mac-address")?
            .and_then(|b| b.get(..6))
            .and_then(|b| <[u8; 6]>::try_from(b).ok());
        let reduced_gigabit_media_independent_interface =
            property(b"phy-mode")?.is_some_and(|v| v.starts_with(b"rgmii"));
        let (physical_layer_device_bus_address, physical_layer_device) = physical_layer_device;
        Ok(Discovered {
            registers_physical_address,
            registers_size_bytes,
            interrupt: property(b"interrupts")?.and_then(first_cell),
            compatible,
            status_okay,
            station_mac_address,
            reduced_gigabit_media_independent_interface,
            physical_layer_device_bus_address,
            physical_layer_device,
        })
    }
}

/// **The physical layer device as mainline describes it**, in physical units: `property(name)` is the property `name`
/// of the node the port's `phy-handle` names. Gives the MDIO address (its `reg`, else 0) and the
/// settings; a node with neither internal delay keeps `fallback`.
///
/// # Errors
///
/// Propagates the first error `property` returns.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
#[doc(alias = "phy")]
pub fn mainline_physical_layer_device<'t, E>(
    fallback: Settings,
    mut property: impl FnMut(&[u8]) -> Result<Option<&'t [u8]>, E>,
) -> Result<(u8, Settings), E> {
    let mut number = |name: &[u8]| property(name).map(|v| v.and_then(first_cell));
    let bus_address = number(b"reg")?.map_or(0, |r| (r & 0x1f) as u8);
    let (receive, transmit) = (
        number(b"rx-internal-delay-ps")?,
        number(b"tx-internal-delay-ps")?,
    );
    if receive.is_none() && transmit.is_none() {
        return Ok((bus_address, fallback));
    }
    let receive_clock = number(b"motorcomm,rx-clk-drv-microamp")?.unwrap_or(0);
    let receive_data = number(b"motorcomm,rx-data-drv-microamp")?.unwrap_or(0);
    let mut has = |name: &[u8]| property(name).map(|v| v.is_some());
    let inverted = if has(b"motorcomm,tx-clk-adj-enabled")? {
        Some([
            has(b"motorcomm,tx-clk-10-inverted")?,
            has(b"motorcomm,tx-clk-100-inverted")?,
            has(b"motorcomm,tx-clk-1000-inverted")?,
        ])
    } else {
        None
    };
    Ok((
        bus_address,
        Settings::from_mainline(
            receive.unwrap_or(DEFAULT_DELAY_PICOSECONDS),
            transmit.unwrap_or(DEFAULT_DELAY_PICOSECONDS),
            receive_clock,
            receive_data,
            inverted,
        ),
    ))
}

/// **The physical layer device as the vendor tree describes it**, in register values: `property(name)` is the
/// property `name` of the port's `ethernet-phy@` child. Any property it lacks keeps `fallback`'s
/// value, and a node without `rx_delay_sel` is the fallback whole.
///
/// # Errors
///
/// Propagates the first error `property` returns.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
#[doc(alias = "phy")]
pub fn vendor_physical_layer_device<'t, E>(
    fallback: Settings,
    mut property: impl FnMut(&[u8]) -> Result<Option<&'t [u8]>, E>,
) -> Result<(u8, Settings), E> {
    let mut number = |name: &[u8]| property(name).map(|v| v.and_then(first_cell));
    let Some(receive) = number(b"rx_delay_sel")? else {
        return Ok((0, fallback));
    };
    let f = fallback;
    let flag = |v: Option<u32>, d: bool| v.map_or(d, |x| x != 0);
    Ok((
        number(b"reg")?.map_or(0, |r| (r & 0x1f) as u8),
        Settings::new(
            (receive & 0xf) as u8,
            flag(number(b"rxc_dly_en")?, f.receive_fixed_delay),
            number(b"tx_delay_sel")?.map_or(f.transmit_delay, |v| (v & 0xf) as u8),
            number(b"rgmii_sw_dr_rxc")?.map_or(f.receive_clock_drive, |v| {
                PadDriveStrength::Code((v & 7) as u8)
            }),
            number(b"rgmii_sw_dr")?.map_or(f.receive_data_drive, |v| {
                PadDriveStrength::Code((v & 7) as u8)
            }),
            [
                flag(number(b"tx_inverted_10")?, f.transmit_clock_inverted[0]),
                flag(number(b"tx_inverted_100")?, f.transmit_clock_inverted[1]),
                flag(number(b"tx_inverted_1000")?, f.transmit_clock_inverted[2]),
            ],
            SettingsSource::VendorTree,
        ),
    ))
}

/// **Where the always-on system controller is** (the device tree's `syscon` node), and whether the tree
/// said so.
///
/// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
/// as the driver crate spelled it. calef has not named it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc(alias = "syscon")]
pub struct SystemController {
    /// Physical base address.
    pub base_physical_address: u64,
    /// Size in bytes.
    pub size_bytes: u64,
    /// True when a tree node named it; false when this is [`SystemController::fallback`].
    pub from_tree: bool,
}

impl SystemController {
    /// **The constant both trees agree on**, `0x1701_0000`, `0x1000` long, with `from_tree`
    /// false. An answer here is not evidence the machine is a JH7110.
    ///
    /// Name: provisional, minted 2026-11-19 (UTC) by lane jh7110-glue-leaves-designware-crates,
    /// as the driver crate spelled it. calef has not named it.
    #[must_use]
    pub const fn fallback() -> Self {
        SystemController {
            base_physical_address: ALWAYS_ON_SYSTEM_CONTROLLER_BASE_PHYSICAL_ADDRESS,
            size_bytes: ALWAYS_ON_SYSTEM_CONTROLLER_SIZE_BYTES,
            from_tree: false,
        }
    }
}

/// The node of the port at `address` whose `compatible` lists `compatible`: found by unit address,
/// because both ports share a compatible and the lookups by compatible alone answer the first.
fn port_node<'t>(
    tree: &DeviceTreeBlob<'t>,
    physical_address: u64,
    compatible: &[u8],
) -> Option<device_tree_blob::Node<'t>> {
    tree.nodes().find(|node| {
        let unit = node.name().split(|&b| b == b'@').nth(1).unwrap_or(b"");
        let unit_physical_address = core::str::from_utf8(unit)
            .ok()
            .and_then(|u| u64::from_str_radix(u, 16).ok());
        unit_physical_address == Some(physical_address)
            && node
                .property(b"compatible")
                .is_some_and(|v| v.split(|&b| b == 0).any(|entry| entry == compatible))
    })
}

/// **Find the first port in `tree`**: [`discover_port`] for `gmac0`.
///
/// # Errors
///
/// Propagates [`Error`] if the blob is malformed.
///
/// Name: recorded (milestone 53), which wrote it as `designware_ethernet::jh7110::discover`.
/// calef has not ruled on it.
pub fn discover(tree: &DeviceTreeBlob<'_>) -> Result<Option<Discovered>, Error> {
    discover_port(tree, &PORTS[0])
}

/// **Find `port` in `tree`**: mainline's spelling first, then the vendor's, the order the
/// TRNG's discovery uses and for its reason. `Ok(None)` when neither names a node at the port's
/// address. The PHY is read through `phy-handle` when the port has one (mainline), else from the
/// port's own `ethernet-phy@` child (the vendor's), so `gmac1` reads `gmac1`'s and never
/// `gmac0`'s.
///
/// # Errors
///
/// Propagates [`Error`] if the blob is malformed.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane 940-radon-second-ethernet-port. calef has
/// not named it.
pub fn discover_port(tree: &DeviceTreeBlob<'_>, port: &Port) -> Result<Option<Discovered>, Error> {
    for compatible in COMPATIBLES {
        let Some(node) = port_node(tree, port.registers_physical_address, compatible) else {
            continue;
        };
        // By the node's own name, which carries its unit address: a lookup by compatible answers
        // only the first node, and both ports share one.
        let mut regions = [Region::new(0, 0); 1];
        if root_register_regions::of_node(&node, &mut regions)? == 0 {
            continue;
        }
        let region = regions[0];
        let prop = |name: &[u8]| Ok::<_, Error>(node.property(name));
        let physical_layer_device = match prop(b"phy-handle")?.and_then(first_cell) {
            Some(handle) => mainline_physical_layer_device(port.fallback_settings, |name| {
                tree.pointer_handle_property(handle, name)
            })?,
            None => {
                let child = node
                    .children()
                    .find(|c| c.name().starts_with(VENDOR_PHYSICAL_LAYER_DEVICE_NODE));
                vendor_physical_layer_device(port.fallback_settings, |name| {
                    Ok(child.and_then(|c| c.property(name)))
                })?
            }
        };
        return Discovered::from_node(
            region.start(),
            region.size_bytes(),
            compatible,
            prop,
            physical_layer_device,
        )
        .map(Some);
    }
    Ok(None)
}

/// **Find the AON syscon**: mainline's compatible, then the vendor's node name, then the constant
/// both trees agree on. Like [`super::clock_and_reset::discover`], never fails to produce an
/// address, so an answer here is not evidence the machine is a JH7110.
///
/// # Errors
///
/// Propagates [`Error`] if the blob is malformed.
///
/// Name: recorded (milestone 53), which wrote it as
/// `designware_ethernet::jh7110::discover_aon_syscon`. calef has not ruled on it.
pub fn discover_aon_syscon(tree: &DeviceTreeBlob<'_>) -> Result<SystemController, Error> {
    let mut regions = [Region::new(0, 0); 1];
    if matches!(
        root_register_regions::of_compatible(
            tree,
            COMPATIBLE_ALWAYS_ON_SYSTEM_CONTROLLER,
            &mut regions
        )?,
        Some((_, 1))
    ) || matches!(
        root_register_regions::of_named(tree, ALWAYS_ON_SYSTEM_CONTROLLER_NODE, &mut regions)?,
        Some((_, 1))
    ) {
        return Ok(SystemController {
            base_physical_address: regions[0].start(),
            size_bytes: regions[0].size_bytes(),
            from_tree: true,
        });
    }
    Ok(SystemController::fallback())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A property table standing in for one node: each name and its value.
    fn node<'t>(
        table: &'t [(&'static [u8], &'t [u8])],
    ) -> impl FnMut(&[u8]) -> Result<Option<&'t [u8]>, ()> + 't {
        move |name| Ok(table.iter().find(|(n, _)| *n == name).map(|(_, v)| *v))
    }

    const ZERO: &[u8] = &[0, 0, 0, 0];
    const ONE: &[u8] = &[0, 0, 0, 1];

    #[test]
    fn a_port_node_reads_its_status_bus_address_mode_and_interrupt() {
        let table: &[(&[u8], &[u8])] = &[
            (b"status", b"okay\0"),
            (b"local-mac-address", &[0x6c, 0xcf, 0x39, 0x00, 0x47, 0x2c]),
            (b"phy-mode", b"rgmii-id\0"),
            (b"interrupts", &[0, 0, 0, 7, 0, 0, 0, 6]),
        ];
        let physical_layer_device = (0, PORT_0_FALLBACK_SETTINGS);
        let d = Discovered::from_node(
            GMAC0_REGISTERS_PHYSICAL_ADDRESS,
            0x1_0000,
            COMPATIBLE_VENDOR,
            node(table),
            physical_layer_device,
        )
        .unwrap();
        assert_eq!(
            (
                d.registers_physical_address,
                d.registers_size_bytes,
                d.compatible
            ),
            (
                GMAC0_REGISTERS_PHYSICAL_ADDRESS,
                0x1_0000,
                COMPATIBLE_VENDOR
            )
        );
        assert!(d.status_okay && d.reduced_gigabit_media_independent_interface);
        assert_eq!(
            d.station_mac_address,
            Some([0x6c, 0xcf, 0x39, 0x00, 0x47, 0x2c])
        );
        assert_eq!(d.interrupt, Some(7));
        assert_eq!(
            (d.physical_layer_device_bus_address, d.physical_layer_device),
            physical_layer_device
        );
    }

    #[test]
    fn a_bare_port_node_is_okay_with_no_bus_address_and_no_reduced_gigabit_media_independent_interface()
     {
        let d = Discovered::from_node(
            1,
            2,
            COMPATIBLE_MAINLINE,
            node(&[]),
            (3, PORT_0_FALLBACK_SETTINGS),
        )
        .unwrap();
        assert!(d.status_okay);
        assert!(!d.reduced_gigabit_media_independent_interface);
        assert_eq!(
            (
                d.station_mac_address,
                d.interrupt,
                d.physical_layer_device_bus_address
            ),
            (None, None, 3)
        );
        let table: &[(&[u8], &[u8])] = &[
            (b"status", b"disabled\0"),
            (b"local-mac-address", &[1, 2, 3]),
            (b"phy-mode", b"rmii\0"),
        ];
        let d = Discovered::from_node(
            1,
            2,
            COMPATIBLE_MAINLINE,
            node(table),
            (0, PORT_0_FALLBACK_SETTINGS),
        )
        .unwrap();
        assert!(!d.status_okay && !d.reduced_gigabit_media_independent_interface);
        assert_eq!(d.station_mac_address, None);
        for okay in [&b"ok\0"[..], b"ok", b"okay"] {
            let table: &[(&[u8], &[u8])] = &[(b"status", okay)];
            let d = Discovered::from_node(
                1,
                2,
                COMPATIBLE_MAINLINE,
                node(table),
                (0, PORT_0_FALLBACK_SETTINGS),
            )
            .unwrap();
            assert!(d.status_okay);
        }
    }

    #[test]
    fn a_mainline_physical_layer_device_reads_its_delays_drive_and_inversions() {
        let table: &[(&[u8], &[u8])] = &[
            (b"reg", &[0, 0, 0, 0x23]),
            (b"rx-internal-delay-ps", &1500u32.to_be_bytes()),
            (b"tx-internal-delay-ps", &1500u32.to_be_bytes()),
            (b"motorcomm,rx-clk-drv-microamp", &3970u32.to_be_bytes()),
            (b"motorcomm,rx-data-drv-microamp", &2910u32.to_be_bytes()),
            (b"motorcomm,tx-clk-adj-enabled", b""),
            (b"motorcomm,tx-clk-100-inverted", b""),
            (b"motorcomm,tx-clk-1000-inverted", b""),
        ];
        let (bus_address, s) =
            mainline_physical_layer_device(PORT_0_FALLBACK_SETTINGS, node(table)).unwrap();
        assert_eq!(bus_address, 3, "the address is five bits");
        assert_eq!(
            s,
            Settings::from_mainline(1500, 1500, 3970, 2910, Some([false, true, true]))
        );
        assert_eq!(s.source, SettingsSource::MainlineTree);
    }

    #[test]
    fn a_mainline_physical_layer_device_with_one_delay_takes_the_default_for_the_other() {
        let table: &[(&[u8], &[u8])] = &[(b"rx-internal-delay-ps", &1500u32.to_be_bytes())];
        let (bus_address, s) =
            mainline_physical_layer_device(PORT_0_FALLBACK_SETTINGS, node(table)).unwrap();
        assert_eq!(bus_address, 0);
        assert_eq!(
            s,
            Settings::from_mainline(1500, DEFAULT_DELAY_PICOSECONDS, 0, 0, None)
        );
        let table: &[(&[u8], &[u8])] = &[(b"tx-internal-delay-ps", &1500u32.to_be_bytes())];
        assert_eq!(
            mainline_physical_layer_device(PORT_0_FALLBACK_SETTINGS, node(table))
                .unwrap()
                .1,
            Settings::from_mainline(DEFAULT_DELAY_PICOSECONDS, 1500, 0, 0, None)
        );
        let table: &[(&[u8], &[u8])] = &[(b"reg", ONE)];
        assert_eq!(
            mainline_physical_layer_device(PORT_0_FALLBACK_SETTINGS, node(table)).unwrap(),
            (1, PORT_0_FALLBACK_SETTINGS)
        );
    }

    #[test]
    fn a_vendor_physical_layer_device_reads_register_values_and_keeps_the_fallback_for_the_rest() {
        let table: &[(&[u8], &[u8])] = &[
            (b"reg", &[0, 0, 0, 0x23]),
            (b"rx_delay_sel", &[0, 0, 0, 0x1b]),
            (b"tx_delay_sel", &[0, 0, 0, 0x15]),
            (b"rxc_dly_en", ONE),
            (b"rgmii_sw_dr_rxc", &[0, 0, 0, 0xe]),
            (b"rgmii_sw_dr", &[0, 0, 0, 0xb]),
            (b"tx_inverted_10", ONE),
            (b"tx_inverted_100", ZERO),
        ];
        let f = PORT_0_FALLBACK_SETTINGS;
        let (bus_address, s) =
            vendor_physical_layer_device(PORT_0_FALLBACK_SETTINGS, node(table)).unwrap();
        assert_eq!(bus_address, 3);
        assert_eq!(
            (s.receive_delay, s.transmit_delay),
            (0xb, 0x5),
            "four-bit selects"
        );
        assert!(s.receive_fixed_delay);
        assert_eq!(
            (s.receive_clock_drive, s.receive_data_drive),
            (PadDriveStrength::Code(6), PadDriveStrength::Code(3))
        );
        assert_eq!(
            s.transmit_clock_inverted,
            [true, false, f.transmit_clock_inverted[2]]
        );
        assert_eq!(s.source, SettingsSource::VendorTree);
        let table: &[(&[u8], &[u8])] = &[(b"rx_delay_sel", ZERO), (b"rxc_dly_en", ZERO)];
        let (bus_address, s) =
            vendor_physical_layer_device(PORT_0_FALLBACK_SETTINGS, node(table)).unwrap();
        assert_eq!(bus_address, 0);
        assert!(!s.receive_fixed_delay);
        assert_eq!(
            (s.transmit_delay, s.receive_clock_drive),
            (f.transmit_delay, f.receive_clock_drive)
        );
        let table: &[(&[u8], &[u8])] = &[(b"reg", ONE)];
        assert_eq!(
            vendor_physical_layer_device(PORT_0_FALLBACK_SETTINGS, node(table)).unwrap(),
            (0, f)
        );
    }

    #[test]
    fn a_reader_error_reaches_the_caller() {
        let failing = |_: &[u8]| -> Result<Option<&'static [u8]>, u8> { Err(9) };
        assert_eq!(
            mainline_physical_layer_device(PORT_0_FALLBACK_SETTINGS, failing),
            Err(9)
        );
        assert_eq!(
            vendor_physical_layer_device(PORT_0_FALLBACK_SETTINGS, failing),
            Err(9)
        );
        let physical_layer_device = (0, PORT_0_FALLBACK_SETTINGS);
        assert_eq!(
            Discovered::from_node(0, 0, COMPATIBLE_MAINLINE, failing, physical_layer_device),
            Err(9)
        );
    }

    #[test]
    fn the_first_cell_is_big_endian_and_needs_four_bytes() {
        assert_eq!(first_cell(&[0, 0, 1, 2, 9]), Some(0x102));
        assert_eq!(first_cell(&[0, 0, 1]), None);
    }

    #[test]
    fn the_system_controller_falls_back_to_the_window_both_trees_name() {
        assert_eq!(
            SystemController::fallback(),
            SystemController {
                base_physical_address: 0x1701_0000,
                size_bytes: 0x1000,
                from_tree: false
            }
        );
        assert_eq!(COMPATIBLES, [COMPATIBLE_MAINLINE, COMPATIBLE_VENDOR]);
    }

    #[test]
    fn the_interface_select_touches_only_port_0s_three_bits() {
        assert_eq!(
            select_reduced_gigabit_media_independent_interface(0),
            0x0004_0000
        );
        assert_eq!(
            select_reduced_gigabit_media_independent_interface(0xffff_ffff),
            !0x0018_0000
        );
        assert_eq!(
            gmac0_interface_select(select_reduced_gigabit_media_independent_interface(
                0x0010_0000
            )),
            REDUCED_GIGABIT_MEDIA_INDEPENDENT_INTERFACE_SELECT
        );
        // The vendor U-Boot's mask, 0x1c0000, is exactly this field.
        assert_eq!(
            SYSTEM_CONTROLLER_FIELD << PORT_0_SYSTEM_CONTROLLER_SHIFT,
            0x1c_0000
        );
        assert_eq!(gmac0_interface_select(0), 0);
        assert_eq!(gmac0_interface_select(0x0018_0000), 6);
    }

    /// The two trees' spellings of `gmac0`'s physical layer device come to the same delays, which
    /// are the fallback's, and to the same inversion at 100 and 1000 Mbit/s. At 10 Mbit/s mainline
    /// leaves the clock alone and the fallback follows the vendor tree, which inverts it.
    #[test]
    fn the_two_trees_spell_the_same_registers_for_the_boards_port_0() {
        let mainline = Settings::from_mainline(1500, 1500, 3970, 2910, Some([false, true, true]));
        let fallback = PORT_0_FALLBACK_SETTINGS;
        assert_eq!(mainline.receive_delay, fallback.receive_delay);
        assert_eq!(mainline.transmit_delay, fallback.transmit_delay);
        assert_eq!(mainline.receive_fixed_delay, fallback.receive_fixed_delay);
        assert_eq!(
            mainline.transmit_clock_inverted[1..],
            fallback.transmit_clock_inverted[1..]
        );
        assert!(!mainline.transmit_clock_inverted[0]);
        assert!(fallback.transmit_clock_inverted[0]);
    }

    /// **Each port's select changes only its own three bits**, in the word of its own syscon, and
    /// the two fields share no bit when they are ever read from one word.
    #[test]
    fn each_ports_interface_select_touches_only_its_own_three_bits() {
        for port in PORTS {
            let field = SYSTEM_CONTROLLER_FIELD << port.interface_select_shift;
            for word in [0, u32::MAX, 0xa5a5_5a5a] {
                let set = port.select_reduced_gigabit_media_independent_interface(word);
                assert_eq!(set & !field, word & !field);
                assert_eq!(
                    port.interface_select(set),
                    REDUCED_GIGABIT_MEDIA_INDEPENDENT_INTERFACE_SELECT
                );
            }
        }
        // gmac1 is bits 2 to 4 of its word and gmac0 bits 18 to 20 of another.
        assert_eq!(
            PORTS[1].select_reduced_gigabit_media_independent_interface(0),
            0b00100
        );
        assert_eq!(
            PORTS[0].select_reduced_gigabit_media_independent_interface(0),
            1 << 18
        );
        assert_eq!(
            PORTS[0].select_reduced_gigabit_media_independent_interface(0),
            select_reduced_gigabit_media_independent_interface(0)
        );
    }

    /// **The read-back returns the whole field, not a constant**: a value other than RGMII's in
    /// each port's own bits reads as itself, and an empty field reads as zero.
    #[test]
    fn each_ports_interface_select_reads_back_its_own_field() {
        for port in PORTS {
            assert_eq!(port.interface_select(0), 0);
            for value in [0, 2, 6, SYSTEM_CONTROLLER_FIELD] {
                assert_eq!(
                    port.interface_select(value << port.interface_select_shift),
                    value
                );
            }
            // Bits outside the field do not leak into the value.
            assert_eq!(
                port.interface_select(!(SYSTEM_CONTROLLER_FIELD << port.interface_select_shift)),
                0
            );
        }
    }
}
