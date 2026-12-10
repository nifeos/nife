//! Where the JH7110's clock-and-reset windows are, and what its PMIC's bus needs, for
//! `jh7110_clock_and_reset`.
//!
//! The crate this serves began as milestone 220 (this kernel drives no clock or reset controller,
//! and the first real device will need one); the SYS window and the PMIC bus are milestone 592
//! (radon's cold reboot dies in OpenSBI's PMIC write, and the kernel sets that write up), and the
//! AON window is milestone 53 (the board's own peripherals: network and storage on real silicon).
//!
//! Name: provisional, minted 2026-10-25 (UTC) by lane crates-stand-alone, after the crate it
//! serves. calef has not named it.

use device_tree_blob::{DeviceTreeBlob, Error, Region};
use jh7110_clock_and_reset::{
    ALWAYS_ON_WINDOW, AlwaysOn, ClockId, DeviceProperties, DeviceSpecifier, DeviceSpecifiers,
    MAXIMUM_REGISTER_ENTRIES, POWER_MANAGEMENT_CHIP_BUS_BRING_UP, PhysicalRegion, Plan,
    RegisterWindow, SYSTEM_TOP_GROUP_WINDOW, SYSTEM_WINDOW, Step, System, SystemTopGroup,
    TransmitParent, WindowLocation,
};

use crate::root_register_regions;

/// The steps [`PowerManagementChipBus`] holds: the published trees name one gate and one reset.
const MAXIMUM_BUS_STEPS: usize = 4;

/// **Find the STG clock and reset window in `tree`**, where the TRNG's clocks and reset live.
///
/// Never fails to produce an address: a tree that names no controller gets the constant both
/// published trees agree on, with `is_from_tree()` false. The caller must not store through that
/// answer on a machine the tree does not name as a JH7110.
///
/// # Errors
///
/// Propagates [`Error`] if the blob is malformed.
///
/// Name: recorded (milestone 220), which wrote it as `jh7110_clock_and_reset::discover`. The
/// module path carries the chip and the controller, so the verb alone is left. calef has not
/// ruled on it.
pub fn discover(tree: &DeviceTreeBlob<'_>) -> Result<WindowLocation<SystemTopGroup>, Error> {
    discover_window(tree, &SYSTEM_TOP_GROUP_WINDOW)
}

/// **Find the AON clock and reset window in `tree`**, the domain holding `gmac0`'s bus clocks,
/// transmit clock and resets. [`discover`]'s twin, under its rules.
///
/// # Errors
///
/// Propagates [`Error`] if the blob is malformed.
///
/// Name: provisional (milestone 53's lane, 2026-10-06 UTC), after [`discover_sys`]; moved here
/// from `jh7110_clock_and_reset` by lane crates-stand-alone, 2026-10-25 (UTC).
pub fn discover_aon(tree: &DeviceTreeBlob<'_>) -> Result<WindowLocation<AlwaysOn>, Error> {
    discover_window(tree, &ALWAYS_ON_WINDOW)
}

/// **Find the SYS clock and reset window in `tree`**, the domain holding I2C5's clock and reset.
/// [`discover`]'s twin, under its rules.
///
/// # Errors
///
/// Propagates [`Error`] if the blob is malformed.
///
/// Name: provisional (milestone 592), 2026-09-25; moved here from `jh7110_clock_and_reset` by
/// lane crates-stand-alone, 2026-10-25 (UTC). calef names public functions.
pub fn discover_sys(tree: &DeviceTreeBlob<'_>) -> Result<WindowLocation<System>, Error> {
    discover_window(tree, &SYSTEM_WINDOW)
}

/// The walk the three `discover` functions share: each spelling in order, then the constant.
fn discover_window<D>(
    tree: &DeviceTreeBlob<'_>,
    window: &RegisterWindow<D>,
) -> Result<WindowLocation<D>, Error> {
    for spelling in window.spellings() {
        let mut regions = [Region::new(0, 0); MAXIMUM_REGISTER_ENTRIES];
        let Some((node, n @ 1..)) =
            root_register_regions::of_compatible(tree, spelling.compatible, &mut regions)?
        else {
            continue;
        };
        let names = match spelling.window {
            None => None,
            Some(_) => node.property(b"reg-names"),
        };
        let mut entries = [PhysicalRegion {
            base_physical_address: 0,
            size_bytes: 0,
        }; MAXIMUM_REGISTER_ENTRIES];
        for (entry, region) in entries.iter_mut().zip(&regions[..n]) {
            *entry = PhysicalRegion {
                base_physical_address: region.start(),
                size_bytes: region.size_bytes(),
            };
        }
        // A refusal says the node does not name the window plainly; the next spelling, then the
        // constant, is the answer rather than a guess at its position.
        if let Ok(found) = window.locate(spelling, &entries[..n], names) {
            return Ok(found);
        }
    }
    Ok(window.fallback())
}

/// **The power management integrated circuit (PMIC) of a VisionFive 2 as its vendor tree spells
/// it**: the `axp15060_reg` node under the vendor `&i2c5` (`starfive-tech/u-boot` `VF2_v2.10.4`,
/// commit `1ae835c25e3d`). Its `compatible` is this string and its `reg` is `0x36`. A VisionFive
/// 2's OpenSBI matches the same string to find its reset device.
///
/// Name: provisional. Moved here from `jh7110_clock_and_reset`, which dropped it as board-specific
/// (release review 1212); considered: keeping the crate's spelling, which this is.
#[doc(alias = "pmic")]
pub const COMPATIBLE_POWER_MANAGEMENT_CHIP_VENDOR: &[u8] = b"stf,axp15060-regulator";

/// The same PMIC in mainline: the `pmic@36` node under `&i2c5` in `jh7110-common.dtsi`
/// (`torvalds/linux` at commit `cbbddb6b08cc`), whose `compatible` is this string.
///
/// Name: provisional. Moved here from `jh7110_clock_and_reset` with
/// [`COMPATIBLE_POWER_MANAGEMENT_CHIP_VENDOR`]; considered: keeping the crate's spelling, which
/// this is.
#[doc(alias = "pmic")]
pub const COMPATIBLE_POWER_MANAGEMENT_CHIP_MAINLINE: &[u8] = b"x-powers,axp15060";

/// Both PMIC spellings, in the order [`pmic_bus`] tries them: mainline's first.
///
/// Name: provisional. Moved here from `jh7110_clock_and_reset` with
/// [`COMPATIBLE_POWER_MANAGEMENT_CHIP_VENDOR`]; considered: keeping the crate's spelling, which
/// this is.
#[doc(alias = "pmic")]
pub const POWER_MANAGEMENT_CHIP_COMPATIBLES: [&[u8]; 2] = [
    COMPATIBLE_POWER_MANAGEMENT_CHIP_MAINLINE,
    COMPATIBLE_POWER_MANAGEMENT_CHIP_VENDOR,
];

/// **The plan for the PMIC's bus, and where it came from.** The PMIC is the `AXP15060` of the
/// VisionFive 2, on I2C5.
///
/// Name: provisional. Moved here from `jh7110_clock_and_reset`, which dropped it as board-specific
/// (release review 1212); considered: keeping the crate's spelling, which this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
#[doc(alias = "pmic")]
pub struct PowerManagementChipBus {
    steps: [Step<System>; MAXIMUM_BUS_STEPS],
    step_entries: usize,
    /// **True when the plan is the tree's own `clocks` and `resets` of the PMIC's parent bus**,
    /// false when it is the constant I2C5 plan
    /// ([`jh7110_clock_and_reset::POWER_MANAGEMENT_CHIP_BUS_BRING_UP`]). The field a caller's log
    /// must carry, for [`WindowLocation::is_from_tree`]'s reason.
    pub from_tree: bool,
    /// Which PMIC `compatible` was found, or `None` when the tree names no known PMIC.
    pub power_management_chip: Option<&'static [u8]>,
    /// Clock or reset specifiers the bus named that are **not** a SYS-domain gate or line, and
    /// were skipped rather than written: the vendor tree's virtual clock 298 is the expected one.
    /// When the crate refuses the lists (a partial specifier, a JH7110 provider of other than
    /// one cell, or a provider whose cell count it cannot read), their eight-byte strides are
    /// counted here, the last partial one included, and the constant plan is used.
    pub skipped: usize,
    /// True when the bus named more usable steps than the plan holds.
    pub truncated: bool,
    /// **The I2C controller's register window**, the `reg` of the PMIC's parent bus node, when the
    /// tree states it. The direct reset write needs it. Every fallback path for a tree with a PMIC
    /// keeps it, since it describes the bus and not the plan; a tree that names no `reg` leaves it
    /// `None` and the caller does not attempt the write.
    pub controller_physical_window: Option<(u64, u64)>,
    /// **The PMIC's 7-bit I2C address**, the PMIC node's own `reg`: `0x36` in both trees. `None`
    /// when the tree names no known PMIC at all.
    pub power_management_chip_bus_address: Option<u32>,
}

impl PowerManagementChipBus {
    /// The steps to walk, clocks before resets.
    ///
    /// Name: provisional. Moved here from `jh7110_clock_and_reset` with the type; considered:
    /// keeping the crate's spelling.
    #[must_use]
    pub fn plan(&self) -> Plan<'_, System> {
        Plan::new(&self.steps[..self.step_entries])
    }

    /// **The plan when the tree names no known PMIC**: the constant I2C5 plan, with `from_tree`
    /// false and `power_management_chip` `None`.
    ///
    /// Name: provisional. Moved here from `jh7110_clock_and_reset` with the type; considered:
    /// keeping the crate's spelling.
    #[must_use]
    pub fn without_power_management_chip() -> Self {
        PowerManagementChipBus::fallback(None, 0)
    }

    fn fallback(power_management_chip: Option<&'static [u8]>, skipped: usize) -> Self {
        let mut bus = PowerManagementChipBus {
            steps: [Step::EnableClock(ClockId::new(0)); MAXIMUM_BUS_STEPS],
            step_entries: 0,
            from_tree: false,
            power_management_chip,
            skipped,
            truncated: false,
            controller_physical_window: None,
            power_management_chip_bus_address: None,
        };
        let constant = POWER_MANAGEMENT_CHIP_BUS_BRING_UP.steps();
        bus.steps[..constant.len()].copy_from_slice(constant);
        bus.step_entries = constant.len();
        bus
    }
}

/// One `reg` property's first address and size, from the cells either tree spelling uses: four
/// cells (`<hi lo size-hi size-lo>`) or two (`<addr size>`). Big-endian, as every device tree
/// cell is. `None` for a property of any other length, which the caller treats as "not stated".
fn parse_register_property(cells: &[u8]) -> Option<(u64, u64)> {
    let big_endian_word = |at: usize| -> u64 {
        u64::from(u32::from_be_bytes([
            cells[at],
            cells[at + 1],
            cells[at + 2],
            cells[at + 3],
        ]))
    };
    if cells.len() == 16 {
        Some((
            (big_endian_word(0) << 32) | big_endian_word(4),
            (big_endian_word(8) << 32) | big_endian_word(12),
        ))
    } else if cells.len() == 8 {
        Some((big_endian_word(0), big_endian_word(4)))
    } else {
        None
    }
}

/// **Read the PMIC's I2C bus's clocks and resets out of `tree`**: the `clocks`, `resets` and `reg`
/// of the AXP15060's parent bus and the PMIC's own `reg`, mainline's `compatible` tried first. The
/// bus's specifiers become steps through [`DeviceSpecifiers`]; with no usable step, or
/// lists the crate refuses, the answer is the constant I2C5 plan with `from_tree` false. A tree
/// naming no known PMIC gets [`PowerManagementChipBus::without_power_management_chip`]. Like
/// [`discover`], an answer is not evidence of a JH7110.
///
/// # Errors
///
/// Propagates [`Error`] if the blob is malformed.
///
/// Name: recorded (milestone 592), which wrote it as `jh7110_clock_and_reset::pmic_bus`. calef
/// has not ruled on it.
pub fn pmic_bus(tree: &DeviceTreeBlob<'_>) -> Result<PowerManagementChipBus, Error> {
    for pmic in POWER_MANAGEMENT_CHIP_COMPATIBLES {
        if tree
            .node_property_compatible(pmic, b"compatible")?
            .is_none()
        {
            continue;
        }
        let clocks = tree.parent_property_compatible(pmic, b"clocks")?;
        let resets = tree.parent_property_compatible(pmic, b"resets")?;
        // Both addresses are optional in the tree and neither affects the plan, so a read that
        // fails leaves each unstated rather than failing the plan.
        let pmic_reg = tree.node_property_compatible(pmic, b"reg").ok().flatten();
        let bus_reg = tree.parent_property_compatible(pmic, b"reg").ok().flatten();
        let mut bus = PowerManagementChipBus::fallback(Some(pmic), 0);
        // The PMIC's own `reg` is an I2C child address: one cell, size zero by `#size-cells 0`.
        if let Some(cells) = pmic_reg
            && let Some(first) = cells.first_chunk::<4>()
        {
            bus.power_management_chip_bus_address = Some(u32::from_be_bytes(*first));
        }
        bus.controller_physical_window = bus_reg.and_then(parse_register_property);
        if clocks.is_none() && resets.is_none() {
            // A bus that names nothing keeps the constant plan, and the addresses it does state.
            return Ok(bus);
        }
        let mut steps = bus.steps;
        let (mut step_entries, mut skipped, mut truncated) = (0, 0, false);
        let mut properties = DeviceProperties::new();
        if let Some(clocks) = clocks {
            properties = properties.with_clocks(clocks);
        }
        if let Some(resets) = resets {
            properties = properties.with_resets(resets);
        }
        for specifier in DeviceSpecifiers::new(properties, |phandle, name: &[u8]| {
            tree.pointer_handle_property(phandle, name)
        }) {
            match specifier {
                Ok(DeviceSpecifier::System(step)) => {
                    if let Some(slot) = steps.get_mut(step_entries) {
                        *slot = step;
                        step_entries += 1;
                    } else {
                        truncated = true;
                    }
                }
                Ok(_) => skipped += 1,
                Err(jh7110_clock_and_reset::Error::Lookup { source, .. }) => return Err(source),
                Err(_) => {
                    // The lists are not whole specifiers, so none of them is trusted.
                    let strides = |list: Option<&[u8]>| list.map_or(0, |l| l.len().div_ceil(8));
                    bus.skipped = strides(clocks) + strides(resets);
                    return Ok(bus);
                }
            }
        }
        bus.skipped = skipped;
        bus.truncated = truncated;
        if step_entries == 0 {
            // Only foreign specifiers: the constant plan, and the locations the tree did state.
            return Ok(bus);
        }
        bus.steps = steps;
        bus.step_entries = step_entries;
        bus.from_tree = true;
        return Ok(bus);
    }
    Ok(PowerManagementChipBus::without_power_management_chip())
}

/// **Read the first Ethernet port's transmit clock parent out of `tree`**: the `assigned-clocks`
/// and `assigned-clock-parents` of the port [`super::designware_ethernet::discover`] finds,
/// mainline's `compatible` tried first, handed to [`jh7110_clock_and_reset::gmac0_transmit_parent`].
/// A tree naming no port, or a port that assigns no parent (the vendor tree), gets `Ok(Ok(None))`.
///
/// Two layers, because the crate's error cannot be built outside it: the outer one is the blob,
/// the inner one the crate's answer for the port's lists.
///
/// # Errors
///
/// Propagates [`Error`] if the blob is malformed. The inner `Err` is the crate's refusal of the
/// port's lists, with [`jh7110_clock_and_reset::Error::Lookup`] carrying a failed phandle lookup.
///
/// Name: provisional.
pub fn first_ethernet_port_transmit_parent(
    tree: &DeviceTreeBlob<'_>,
) -> Result<Result<Option<TransmitParent>, jh7110_clock_and_reset::Error<Error>>, Error> {
    for compatible in super::designware_ethernet::COMPATIBLES {
        if tree
            .node_property_compatible(compatible, b"compatible")?
            .is_none()
        {
            continue;
        }
        return Ok(jh7110_clock_and_reset::gmac0_transmit_parent(
            tree.node_property_compatible(compatible, b"assigned-clocks")?,
            tree.node_property_compatible(compatible, b"assigned-clock-parents")?,
            |phandle, name: &[u8]| tree.pointer_handle_property(phandle, name),
        ));
    }
    Ok(Ok(None))
}

#[cfg(test)]
mod tests {
    use super::parse_register_property;

    /// Four cells are a 64-bit address and a 64-bit size, so each high cell lands above bit 31.
    #[test]
    fn four_register_cells_join_into_two_64_bit_values() {
        let property = [0, 0, 0, 1, 0x12, 0x05, 0, 0, 0, 0, 0, 2, 0, 1, 0, 0];
        assert_eq!(
            parse_register_property(&property),
            Some((0x1_1205_0000, 0x2_0001_0000))
        );
    }

    #[test]
    fn two_register_cells_are_the_address_and_the_size() {
        assert_eq!(
            parse_register_property(&[0x12, 0x05, 0, 0, 0, 1, 0, 0]),
            Some((0x1205_0000, 0x1_0000))
        );
    }

    /// Every other length is "not stated", including the ones a partial property would have.
    #[test]
    fn a_register_property_of_any_other_length_is_not_stated() {
        let cells = [0u8; 24];
        for length in (0..=cells.len()).filter(|&length| length != 8 && length != 16) {
            assert_eq!(parse_register_property(&cells[..length]), None, "{length}");
        }
    }
}
