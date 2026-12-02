//! The RISC-V AIA's supervisor-level interrupt files and APLIC, read from QEMU `virt`'s trees on
//! the host.
//!
//! The AIA fixture is `qemu-system-riscv64 -machine virt,aia=aplic-imsic,dumpdtb=... -smp 4`,
//! the machine `NIFE_AIA=1` boots. It has two IMSICs and two APLICs, machine and supervisor level,
//! and these tests hold that the supervisor pair is the one found.

use machine_discovery::advanced_interrupt_architecture::{self, AdvancedInterruptArchitecture};

const QEMU_VIRT_AIA_SMP4: &[u8] = include_bytes!("fixtures/qemu-riscv64-virt-aia-smp4.dtb");
const QEMU_VIRT_SMP4: &[u8] = include_bytes!("fixtures/qemu-riscv64-virt-smp4.dtb");

fn tree(bytes: &[u8]) -> device_tree_blob::DeviceTreeBlob<'_> {
    device_tree_blob::DeviceTreeBlob::from_bytes(bytes).expect("fixture is a valid device tree")
}

fn qemu_aia() -> AdvancedInterruptArchitecture {
    advanced_interrupt_architecture::discover(&tree(QEMU_VIRT_AIA_SMP4))
        .expect("the AIA parses")
        .expect("the AIA machine has a supervisor IMSIC")
}

/// **The supervisor files, not the machine ones.** QEMU puts the machine-level IMSIC at
/// `0x2400_0000` and the supervisor-level one at `0x2800_0000`; a lookup by `compatible` alone
/// finds whichever comes first in the tree.
#[test]
fn the_supervisor_interrupt_files_are_found() {
    let files = qemu_aia().interrupt_files;
    assert_eq!(
        files.region.start, 0x2800_0000,
        "the supervisor IMSIC's base"
    );
    assert_eq!(files.region.size_bytes, 0x4000, "four harts, one page each");
    assert_eq!(files.identities, 255, "QEMU's riscv,num-ids");
    assert_eq!(files.guest_index_bits, 0);
    assert_eq!(files.len(), 4);
}

/// **Hart h's file is page h here**, and the message address is that page.
#[test]
fn each_harts_message_goes_to_its_own_page() {
    let files = qemu_aia().interrupt_files;
    for hart in 0..4 {
        assert_eq!(
            files.hart_index(hart),
            Some(hart),
            "hart {hart}'s file index"
        );
        assert_eq!(
            files.message_physical_address(hart),
            Some(0x2800_0000 + 0x1000 * hart as u64),
            "hart {hart}'s message address"
        );
    }
    assert_eq!(
        files.message_physical_address(4),
        None,
        "no fifth hart, no fifth file"
    );
}

/// **The supervisor APLIC is the one that feeds the supervisor files**: QEMU's root (machine)
/// domain at `0x0c00_0000` delegates every source to the child at `0x0d00_0000`.
#[test]
fn the_supervisor_aplic_is_the_child_domain() {
    let aplic = qemu_aia()
        .platform_controller
        .expect("the AIA machine has an APLIC");
    assert_eq!(aplic.region.start, 0x0d00_0000);
    assert_eq!(aplic.region.size_bytes, 0x8000);
    assert_eq!(aplic.sources, 96, "QEMU's riscv,num-sources");
}

/// **A PLIC machine has no AIA**, which is an absence and not a refusal: the kernel falls back to
/// the PLIC.
#[test]
fn a_plic_machine_answers_none() {
    assert_eq!(
        advanced_interrupt_architecture::discover(&tree(QEMU_VIRT_SMP4)),
        Ok(None)
    );
}
