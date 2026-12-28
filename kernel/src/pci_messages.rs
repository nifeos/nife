//! A PCI function's interrupt messages: pointing its MSI or MSI-X capability at a vector, and
//! turning both off. `pci` chooses the route and finds the function; this writes the capability.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.

use memory_address_kinds::PhysicalMemoryAddress;
use pci_configuration_space::BusDeviceFunction;

use crate::arch::mmu;
#[cfg(target_arch = "riscv64")]
use crate::pci::is_host_bridge_present;
#[cfg_attr(not(target_arch = "riscv64"), allow(unused_imports))]
use crate::pci::{
    Ecam, MsiTarget, PlacedBar, cfg_read32, cfg_read32_on, cfg_write32, cfg_write32_on,
};

/// Point this function's one MSI vector at `target` and enable it. `false`, having touched
/// nothing, when the function has no MSI capability.
///
/// Address and data first, enable last, so no half-written message is ever live; one vector
/// (Multiple Message Enable left 0), because one is what every driver here asks for.
pub(crate) fn program_msi(
    host: usize,
    bus_device_function: BusDeviceFunction,
    target: MsiTarget,
) -> bool {
    let Some(capability) =
        pci_configuration_space::msi_capability(bus_device_function, &mut Ecam::on(host))
    else {
        return false;
    };
    cfg_write32_on(
        host,
        bus_device_function,
        capability.message_address_low().offset(),
        target.message_address as u32,
    );
    if capability.is_64_bit() {
        cfg_write32_on(
            host,
            bus_device_function,
            capability.message_address_low().offset() + 4,
            (target.message_address >> 32) as u32,
        );
    }
    // The data register is 16 bits, and the dword holding it has the (64-bit) layout's reserved
    // half or the next register above it; a read-modify-write keeps whichever it is.
    let old = cfg_read32_on(
        host,
        bus_device_function,
        capability.message_data_register().offset(),
    );
    cfg_write32_on(
        host,
        bus_device_function,
        capability.message_data_register().offset(),
        (old & 0xffff_0000) | (target.data & 0xffff),
    );
    let head = cfg_read32_on(host, bus_device_function, capability.capability_offset());
    let control = ((head >> 16) as u16 & !(0x7 << 4)) | pci_configuration_space::MSI_ENABLE;
    cfg_write32_on(
        host,
        bus_device_function,
        capability.capability_offset(),
        (head & 0xffff) | (control as u32) << 16,
    );
    true
}

/// **Stop the function `requester_id` from sending messages**: MSI and MSI-X off, where it has them,
/// so its vector can be handed to another. The read back flushes each write, and with it every
/// message the function posted before it (PCI Express Base Specification, "Transaction Ordering":
/// a read completion does not pass posted writes ahead of it). Does nothing for a number that is
/// no requester id, or one on a bus past the mapped ECAM window ([`crate::pci::ecam_buses`]),
/// where no function this kernel programmed can be: the tests grant vectors to both.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
#[cfg(target_arch = "riscv64")]
pub(crate) fn silence_messages(requester_id: u32) {
    if requester_id > u32::from(u16::MAX)
        || requester_id >> 8 >= u32::from(crate::pci::ecam_buses())
        || !is_host_bridge_present()
    {
        return;
    }
    let Ok(bus_device_function) = BusDeviceFunction::new(
        (requester_id >> 8) as u8,
        ((requester_id >> 3) & 0x1f) as u8,
        (requester_id & 7) as u8,
    ) else {
        return;
    };
    let message = pci_configuration_space::msi_capability(bus_device_function, &mut Ecam::first())
        .map(|c| (c.capability_offset(), pci_configuration_space::MSI_ENABLE));
    // A capability that is refused was never enabled by `program_msix`.
    let extended =
        pci_configuration_space::msix_capability(bus_device_function, &mut Ecam::first())
            .ok()
            .flatten()
            .map(|c| (c.capability_offset(), pci_configuration_space::MSIX_ENABLE));
    for (offset, enable) in [message, extended].into_iter().flatten() {
        let head = cfg_read32(bus_device_function, offset);
        cfg_write32(
            bus_device_function,
            offset,
            head & !(u32::from(enable) << 16),
        );
        let _ = cfg_read32(bus_device_function, offset);
    }
}

/// Point entry 0 of this function's MSI-X table at `target` and arm it. Returns the table index
/// the device must be told to raise, or `None` (loudly) when the function has no usable table.
///
/// `bars` are the placed BARs: the table lives in the one its BIR names, and one that is unplaced
/// or too small is refused. The entry is written before MSI-X Enable, its mask cleared last, and
/// Function Mask cleared explicitly because some parts set it at reset. See nifeos/record:notes/pcie.md,
/// "Placing BARs, and routing interrupts".
pub(crate) fn program_msix(
    host: usize,
    bus_device_function: BusDeviceFunction,
    bars: &[Option<PlacedBar>; 6],
    target: MsiTarget,
) -> Option<u16> {
    let capability = match pci_configuration_space::msix_capability(
        bus_device_function,
        &mut Ecam::on(host),
    ) {
        Ok(Some(capability)) => capability,
        Ok(None) => {
            crate::println!(
                "  pci: the function at {:02x}:{:02x}.{} declares no MSI-X, and this kernel takes \
                 no other route for its interrupt",
                bus_device_function.bus(),
                bus_device_function.device(),
                bus_device_function.function(),
            );
            return None;
        }
        Err(refused) => {
            crate::println!(
                "  pci: the MSI-X capability of the function at {:02x}:{:02x}.{} was refused \
                 ({refused}), and this kernel takes no other route for its interrupt",
                bus_device_function.bus(),
                bus_device_function.device(),
                bus_device_function.function(),
            );
            return None;
        }
    };

    // Entry 0: every device this tree attaches uses a single queue's completion.
    let Some(bar) = bars
        .get(usize::from(capability.table_bar()))
        .and_then(Option::as_ref)
    else {
        crate::println!(
            "  pci: the MSI-X table of the function at {:02x} is in BAR{}, which is not placed",
            bus_device_function.device(),
            capability.table_bar(),
        );
        return None;
    };
    let entry = u64::from(capability.table_offset());
    if entry + pci_configuration_space::MSIX_ENTRY_BYTES > bar.size_bytes {
        crate::println!(
            "  pci: the MSI-X table of the function at {:02x} does not fit its own BAR{}",
            bus_device_function.device(),
            capability.table_bar(),
        );
        return None;
    }
    let at = mmu::phys_to_virt(PhysicalMemoryAddress::new(
        bar.base_physical_address + entry,
    ))
    .get();

    // A function being started again can be in its last driver's reset on another hart.
    crate::virtual_io::outside_any_reset(|| {
        // SAFETY: `at` is inside BAR `capability.table_bar()`, which `place_bars` put inside the window
        // `mmu::map_everything` maps as device memory, and the bounds check above keeps all sixteen
        // bytes inside it. The four words are the specified layout of one MSI-X table entry.
        unsafe {
            core::ptr::write_volatile(at as *mut u32, target.message_address as u32);
            core::ptr::write_volatile((at + 4) as *mut u32, (target.message_address >> 32) as u32);
            core::ptr::write_volatile((at + 8) as *mut u32, target.data);
            core::ptr::write_volatile((at + 12) as *mut u32, 0); // unmasked, last
        }
    });

    // Message Control is the upper half of the capability's first dword, so it is written back
    // with the (read-only) id and next-pointer bytes underneath it, which is what a 32-bit config
    // write to a capability header means.
    let head = cfg_read32_on(host, bus_device_function, capability.capability_offset());
    let control = ((head >> 16) as u16 | pci_configuration_space::MSIX_ENABLE)
        & !pci_configuration_space::MSIX_FUNCTION_MASK;
    cfg_write32_on(
        host,
        bus_device_function,
        capability.capability_offset(),
        (head & 0xffff) | ((control as u32) << 16),
    );

    Some(0)
}

#[cfg(all(test, target_arch = "riscv64"))]
mod tests {
    use super::*;
    use crate::pci::ecam_buses;

    /// **A silenced function has MSI-X off**, whatever it had, and the read back says so. Puts the
    /// function back as it was; a number no function has is left alone.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1065-aia-bugs.
    ///
    /// Falsification: replayable `kernel/falsifications/pci_messages.tests.a_silenced_function_sends_no_messages.patch`
    #[test_case]
    fn a_silenced_function_sends_no_messages() {
        let found = is_host_bridge_present()
            .then(|| {
                pci_configuration_space::walk(&mut Ecam::first(), 0, ecam_buses()).find_map(
                    |function| {
                        let function = function.bus_device_function();
                        let capability =
                            pci_configuration_space::msix_capability(function, &mut Ecam::first());
                        Some((function, capability.ok().flatten()?.capability_offset()))
                    },
                )
            })
            .flatten();
        let Some((bus_device_function, offset)) = found else {
            crate::testing::skip!("no function declares MSI-X");
        };
        const ENABLE: u32 = (pci_configuration_space::MSIX_ENABLE as u32) << 16;
        // Masked while this test runs, so the function sends nothing to whatever its table holds.
        const FUNCTION_MASK: u32 = 1 << 30;
        let was = cfg_read32(bus_device_function, offset);
        cfg_write32(bus_device_function, offset, was | ENABLE | FUNCTION_MASK);
        silence_messages(1 << 16 | u32::from(bus_device_function.requester_id()));
        let left_alone = cfg_read32(bus_device_function, offset);
        silence_messages(u32::from(bus_device_function.requester_id()));
        let silenced = cfg_read32(bus_device_function, offset);
        cfg_write32(bus_device_function, offset, was);
        assert_ne!(
            left_alone & ENABLE,
            0,
            "another requester's number silenced it"
        );
        assert_eq!(silenced & ENABLE, 0, "MSI-X was left on");
    }
}
