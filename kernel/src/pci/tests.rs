//! [`super`]'s tests.

use super::*;

/// **The third clip path**: `adopt` refuses a BAR whose direct-map address is not its own, so the
/// caller moves it into the kernel's window. Every case returns at the address check, before
/// anything maps or reads configuration space; the test log shows the refusal lines.
///
/// Falsification: attested 2026-12-26. With the call to `direct_map_address_is_own` removed from
/// `adopt`, every case was adopted; with only the thread-stack condition removed, the aarch64
/// stack cases were adopted and the others still refused; on riscv64 the direct-map limit refuses
/// the stack area's gigabyte.
#[test_case]
fn a_bar_past_the_direct_map_is_refused() {
    let nowhere = BusDeviceFunction::new(0xff, 0x1f, 7).expect("the last function");
    #[cfg(target_arch = "x86_64")]
    let cases: &[(u64, u64, &str)] = &[
        (mmu::DIRECT_MAP_BYTES, 0x1000, "wholly past the direct map"),
        (
            mmu::DIRECT_MAP_BYTES - 0x1000,
            0x2000,
            "across the direct map's end",
        ),
    ];
    #[cfg(target_arch = "riscv64")]
    let stack = mmu::THREAD_STACK_AREA - mmu::KERNEL_VA_BASE;
    #[cfg(target_arch = "riscv64")]
    let cases: &[(u64, u64, &str)] = &[
        (
            0x40_8000_0000,
            0x1000,
            "outside the direct map and the device window",
        ),
        (
            mmu::DIRECT_MAP_LIMIT - 0x1000,
            0x2000,
            "across the direct map's end",
        ),
        (stack, 0x1000, "at the first page of the thread-stack area"),
    ];
    #[cfg(target_arch = "aarch64")]
    let stack = mmu::THREAD_STACK_AREA - mmu::KERNEL_VA_BASE;
    #[cfg(target_arch = "aarch64")]
    let cases: &[(u64, u64, &str)] = &[
        (
            mmu::DIRECT_MAP_LIMIT,
            0x1000,
            "at the direct map's 2^48 bound",
        ),
        (
            mmu::DIRECT_MAP_LIMIT - 0x1000,
            0x2000,
            "across the direct map's 2^48 bound",
        ),
        (stack, 0x1000, "at the first page of the thread-stack area"),
        (
            stack - 0x1000,
            0x2000,
            "ending just inside the thread-stack area",
        ),
    ];
    let mut adopted = 0;
    for &(base, size, what) in cases {
        let bar = PlacedBar {
            base_physical_address: base,
            size_bytes: size,
        };
        if adopt(nowhere, 0, &bar) {
            crate::println!("    a BAR {what} was adopted");
            adopted += 1;
        }
    }
    assert_eq!(adopted, 0, "a BAR with no address of its own was adopted");
}

/// **A spent MSI band refuses the function** rather than binding it to the INTx swizzle, which
/// names the PIT's line on x86_64 and a shared line under the AIA and the ITS. Hands
/// [`bind_function_interrupt`] the `None` that `alloc_msi_vector` answers once the band is
/// spent, for a real function that declares an INTx pin (the swizzle would answer `Some` for
/// it), and expects no route.
///
/// Falsification: attested 2026-12-03. With riscv64's `NIFE_AIA=1` and
/// `bind_function_interrupt` falling through to the swizzle, it fails with INTx source 34.
/// On aarch64 (attested 2026-12-04, `NIFE_GIC=3`), the same defect fails it with SPI 36.
#[test_case]
fn a_function_left_without_an_msi_vector_is_not_brought_up() {
    if is_intx_routed() {
        crate::testing::skip!("INTx is this machine's route (a PLIC, or a GIC with no ITS)");
    }
    assert!(is_host_bridge_present(), "no ECAM window on this machine");
    let with_a_pin = walk(&mut Ecam::first(), 0, ecam_buses())
        .map(|function| function.bus_device_function())
        .find(|&function| {
            matches!(
                pci_configuration_space::interrupt_pin(function, &mut Ecam::first()),
                Ok(Some(_))
            )
        });
    // q35's and `virt`'s virtio functions declare INTA, so a machine with none cannot tell the
    // old swizzle from a refusal; that is a failure, not a skip.
    let bus_device_function = with_a_pin.expect("no function on this machine declares an INTx pin");
    assert_eq!(
        bind_function_interrupt(0, bus_device_function, &[const { None }; 6], false, None),
        None,
        "a function with no MSI vector was bound to an interrupt this kernel cannot route"
    );
    assert_eq!(
        bind_function_interrupt(0, bus_device_function, &[const { None }; 6], true, None),
        None,
        "a function with no MSI vector was bound to an interrupt this kernel cannot route"
    );
}

/// The discovered PCIe windows are the machine's own, and on QEMU `virt` they equal the old
/// `PCI_ECAM_BASE` and `PCI_BAR_BASE` constants. A fresh parse of the live DTB must agree with
/// what `memory::initialize` recorded. The JH7110's answer (no generic-ECAM node, no window) is
/// witnessed on the host (`crates/machine_discovery/tests/pci_host_bridge_windows.rs`). Not on `x86_64`, which has no
/// device tree; see [`acpi_mcfg_wires_a_real_ecam_window_that_finds_the_host_bridge`].
#[cfg(not(target_arch = "x86_64"))]
#[test_case]
fn the_discovered_pci_windows_are_the_machines_own_and_match_the_old_constants() {
    let Some((ecam, mem32)) = crate::memory::pci_regions() else {
        // The JH7110 has no generic-ECAM node at all (comment above).
        crate::testing::skip!(
            "no pci-host-ecam-generic bridge in the device tree (expected on the JH7110)"
        );
    };

    let dt = crate::device_tree().expect("device tree is unreadable");
    let mut regs = [device_tree_blob::Region::new(0, 0); 1];
    let (_, n) = machine_discovery::root_register_regions::of_compatible(
        &dt,
        b"pci-host-ecam-generic",
        &mut regs,
    )
    .expect("the bridge's reg parses and translates")
    .expect("the tree has the bridge");
    assert_eq!(n, 1, "one host bridge, one register window");
    assert_eq!(
        (regs[0].start(), regs[0].size_bytes()),
        ecam,
        "the recorded ECAM window is not the tree's"
    );
    let bridge = machine_discovery::pci_host_bridge::find_generic_host_bridge(&dt)
        .expect("the tree has the bridge");
    assert_eq!(
        machine_discovery::pci_host_bridge::memory_window_32_bit_of(&bridge),
        Ok(Some(mem32)),
        "the recorded BAR window is not the tree's"
    );

    #[cfg(target_arch = "riscv64")]
    {
        assert_eq!(ecam, (0x3000_0000, 0x1000_0000), "was PCI_ECAM_BASE");
        assert_eq!(mem32, (0x4000_0000, 0x4000_0000), "was PCI_BAR_BASE");
    }
    #[cfg(target_arch = "aarch64")]
    {
        assert_eq!(ecam, (0x40_1000_0000, 0x1000_0000), "was PCI_ECAM_BASE");
        assert_eq!(mem32, (0x1000_0000, 0x2eff_0000), "was PCI_BAR_BASE");
    }
}

/// A function with an I/O BAR of 32 ports at `0xc000`, and 4 KiB of memory at `0x4000_0000` behind
/// it. Its command register decodes both spaces. Each BAR write is taken only while I/O
/// decoding is off, so with it on the I/O BAR would be sized wrongly and the memory BAR refused.
struct PortsThenMemory {
    command: u32,
    bars: [u32; 2],
}

impl ConfigurationAccess for PortsThenMemory {
    fn read32(&mut self, _: BusDeviceFunction, register: Register<u32>) -> u32 {
        match register.offset() {
            // STATUS, the upper half, with error bits a write of one would clear.
            COMMAND_OFFSET => 0xf910_0000 | self.command,
            BAR0_OFFSET => self.bars[0] & 0xffff_ffe0 | 1,
            0x14 => self.bars[1] & 0xffff_f000,
            _ => 0,
        }
    }

    fn write32(&mut self, _: BusDeviceFunction, register: Register<u32>, value: u32) {
        let quiet = self.command & u32::from(COMMAND_IO_SPACE_ENABLE) == 0;
        match register.offset() {
            COMMAND_OFFSET => {
                assert_eq!(value >> 16, 0, "a STATUS error bit was cleared");
                self.command = value;
            }
            BAR0_OFFSET if quiet => self.bars[0] = value,
            0x14 if quiet => self.bars[1] = value,
            _ => {}
        }
    }
}

/// An I/O BAR is sized with I/O decoding off and left out, and the memory BAR behind it keeps
/// its slot. The command register ends as it began.
#[test_case]
fn an_io_bar_is_not_placed_as_memory() {
    let mut access = PortsThenMemory {
        command: 0x0007,
        bars: [0xc000, 0x4000_0000],
    };
    let function = BusDeviceFunction::new(0, 1, 0).expect("device 1 is in range");
    let mut refusals = 0;
    let bars = memory_bars(function, &mut access, &mut |_, _| refusals += 1);
    assert_eq!(refusals, 0);
    assert!(bars[0].is_none(), "the I/O BAR was taken as memory");
    let memory = bars[1].expect("the memory BAR was sized");
    assert_eq!(
        (memory.base_physical_address(), memory.size_bytes()),
        (0x4000_0000, 0x1000)
    );
    assert!(bars[2..].iter().all(Option::is_none));
    assert_eq!(access.command, 0x0007);
    assert_eq!(access.bars, [0xc001, 0x4000_0000]);
}

/// The window ACPI's MCFG named decodes real PCI configuration space once
/// `arch::x86_64::machine::enable_pcie_ecam` has run. The host bridge (0:0.0) is on every
/// x86_64 machine whatever `-device` flags are passed, and before `enable_pcie_ecam` its
/// address faults (QEMU's monitor, 2026-08-24) rather than reading all-ones, so a wrong address
/// or a skipped enable reads as "nothing found", not a false pass.
#[cfg(target_arch = "x86_64")]
#[test_case]
fn acpi_mcfg_wires_a_real_ecam_window_that_finds_the_host_bridge() {
    assert!(
        is_host_bridge_present(),
        "ACPI's MCFG did not leave a usable window in memory::pci_regions()"
    );

    let mut found_host_bridge = false;
    let mut count = 0usize;
    for function in walk(&mut Ecam::first(), 0, ecam_buses()) {
        let bus_device_function = function.bus_device_function();
        let (vendor, device) = (function.vendor_id(), function.device_id());
        count += 1;
        if (
            bus_device_function.bus(),
            bus_device_function.device(),
            bus_device_function.function(),
        ) == (0, 0, 0)
        {
            // The ids are a diagnostic, not a pass condition: a real machine's bridge
            // answers an id other than q35's.
            assert_ne!(
                vendor, 0xffff,
                "bus 0 device 0 function 0 read back all-ones, which is what an absent \
                 device looks like; the ECAM window is not decoding"
            );
            assert_ne!(
                vendor, 0x0000,
                "bus 0 device 0 function 0 read back zero, which is neither a device nor \
                 the absent pattern; the window is reading memory rather than config space"
            );
            crate::println!("    host bridge: vendor {vendor:#06x}, device {device:#06x}");
            found_host_bridge = true;
        }
    }
    assert!(
        found_host_bridge,
        "bus 0 device 0 function 0 (the host bridge) was not found; ECAM reads are not \
         reaching real config space"
    );
    assert!(
        count >= 1,
        "enumeration walked the bus and found nothing at all"
    );
}

/// A controller behind a PCIe root port is found on the bus behind it.
///
/// Asserts the whole chain, since "an NVMe was found" passes on a flat machine too: the survey
/// recorded more than one bus, a bridge states a subtree, and the controller is on a bus a
/// bridge named. It does not bring the controller up: under PVH nothing programs the bridge's
/// memory window (nifeos/record:notes/pcie.md, "More than one bus", `BUGS`).
#[cfg(target_arch = "x86_64")]
#[test_case]
fn a_controller_behind_a_bridge_is_found_on_the_bus_behind_it() {
    assert!(is_host_bridge_present(), "no ECAM window on this machine");

    // Every bridge's secondary bus, not just the first: the AMD-Vi leg also carries an empty
    // `pci-bridge` for its alias tests.
    let (mut secondaries, mut bridges) = ([0u8; 8], 0usize);
    let mut controller_on = None;
    for f in walk(&mut Ecam::first(), 0, ecam_buses()) {
        if let Some(behind) = f.bridge()
            && behind.secondary() != 0
            && bridges < secondaries.len()
        {
            secondaries[bridges] = behind.secondary();
            bridges += 1;
        }
        if f.class() == CLASS_NON_VOLATILE_MEMORY_EXPRESS && controller_on.is_none() {
            controller_on = Some(f.bus_device_function().bus());
        }
    }
    let secondaries = &secondaries[..bridges];

    if secondaries.is_empty() {
        // The flat `q35` every other leg boots; the skip names the knob.
        crate::testing::skip!(
            "no configured PCI bridge on this machine: q35 is a flat root complex unless \
             NIFE_PCIE_ROOT_PORT=1 puts the NVMe controller behind a root port, which \
             `cargo xtask test --arch x86_64` does on its own leg"
        );
    }
    if controller_on == Some(0) {
        crate::testing::skip!(
            "the NVMe controller is on bus 0 and no bridge leads to it: the bridges here (the \
             AMD-Vi leg's empty alias bridge) have nothing behind them"
        );
    }

    assert!(
        ecam_buses() >= 2,
        "a bridge states a subtree at bus {} but the survey mapped {} bus(es)",
        secondaries[0],
        ecam_buses(),
    );
    assert!(
        controller_on.is_some_and(|bus| secondaries.contains(&bus)),
        "the NVMe controller ({controller_on:?}) was not on a bus a bridge named \
         ({secondaries:?}); before milestone 320 this read as None, because the walk never \
         left bus 0"
    );
}

/// The VL805 is told apart from every other controller by its two ids, and only it is held to 36
/// address bits: Linux's `dma_mask_bits = 36` for 1106:3483. A controller this code does not know
/// keeps 64, so the bound cannot refuse a part nobody asked it to.
#[test_case]
fn only_the_vl805_is_held_to_thirty_six_dma_bits() {
    assert!(is_via_vl805(0x1106, 0x3483));
    assert!(!is_via_vl805(0x1106, 0x3432), "another VIA part");
    assert!(!is_via_vl805(0x8086, 0x3483), "another vendor's 3483");
    assert_eq!(direct_memory_access_address_bits((0x1106, 0x3483)), 36);
    assert_eq!(
        direct_memory_access_address_bits((0x1b36, 0x000d)),
        64,
        "QEMU's xHCI"
    );
}

/// The census joins the halves of a 64-bit BAR, counts a BAR with no direct-map address of its own,
/// and reads no bridge register past BAR 1 as a BAR: the bridge here has primary bus 4, whose low
/// bits read as a 64-bit BAR's.
///
/// Falsification: replayable `kernel/falsifications/pci.tests.the_census_counts_only_bars_the_kernel_cannot_take.patch`
#[test_case]
fn the_census_counts_only_bars_the_kernel_cannot_take() {
    let ram = crate::memory::ram_regions()
        .map(|(start, _)| start.next_multiple_of(PAGE_SIZE))
        .find(|&start| start != 0 && start < 1 << 32)
        .expect("RAM below 4 GiB") as u32;
    let none = 0..0;
    let on_ram = [ram, 0, 0, 0, 0, 0];
    assert!(has_stranded_bar(0, &on_ram, &none));
    let window = u64::from(ram)..u64::from(ram) + PAGE_SIZE;
    assert!(!has_stranded_bar(0, &on_ram, &window), "inside the window");
    let top = crate::memory::ram_regions()
        .map(|(start, size)| start + size)
        .max()
        .expect("a booted kernel has at least one RAM region");
    let above_ram = [ram | 0b100, top.div_ceil(1 << 32) as u32, 0, 0, 0, 0];
    assert!(!has_stranded_bar(0, &above_ram, &none), "a half read alone");
    let past_the_map = [0b100, 1 << 16, 0, 0, 0, 0];
    assert!(has_stranded_bar(0, &past_the_map, &none), "at 2^48");
    let bridge = [0, 0, 0x0005_0504, 0x2000_f0f1, 0, 0];
    assert!(
        !has_stranded_bar(HEADER_TYPE_BRIDGE, &bridge, &none),
        "a bridge"
    );
}

/// Host numbers past the table answer "no host" and never index it, and the hosts counted are the
/// ones present from zero without a gap.
#[test_case]
fn a_host_past_the_table_is_absent_and_the_count_has_no_gap() {
    assert!(!is_host_present(MAXIMUM_PCI_HOSTS));
    assert!(!is_host_present(usize::MAX));
    let count = host_count();
    assert!(count <= MAXIMUM_PCI_HOSTS);
    assert!((0..count).all(is_host_present));
    assert!((count..MAXIMUM_PCI_HOSTS).all(|host| !is_host_present(host)));
}
