//! `block_driver_tests`: the block driver's confinement and the PCIe transport: DMA
//! descriptors that escape the driver's region are refused, blocks are written and read back, and a
//! driver killed mid-write leaves the device sane.
//!
//! Name: provisional, minted 2026-10-12 (UTC) by the lane for milestone 873 (the catch-all
//! userspace test file is split by topic).

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
use core::sync::atomic::Ordering;

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
use super::test_programs::blk_image;
use super::*;
#[cfg(target_arch = "aarch64")]
use crate::arch::exceptions::USER_FAULTS;
use crate::sched;

/// **The DMA-confinement fix, end to end.** A malicious driver at EL0 holds a real `VirtualIo`
/// capability and its own DMA region, and points a descriptor at the kernel's image, asking
/// the device to write there. Because the device has no IOMMU, this would succeed if the
/// driver could ring it directly. The kernel validates every descriptor on submit and refuses
/// this one, so the device is never told to go and never touches the kernel. The driver
/// reports `1` when it was refused.
// RISC-V twin: `riscv64_virtual_io_tests::the_kernel_refuses_a_dma_descriptor_that_escapes_the_drivers_region`. Gated here rather than run twice: that
// module drives the same property on the other instruction set, through the same `block_driver` and
// `net_stack` binaries this leg now uses, and a second copy would double the suite's slowest tests
// to prove nothing new; the two legs differ by ISA and by nothing else. See this module's comment
// on the two kinds of gate.
#[cfg(target_arch = "aarch64")]
#[test_case]
fn the_kernel_refuses_a_dma_descriptor_that_escapes_the_drivers_region() {
    let Some(report) = virtual_io_service::start_attacker(blk_image()) else {
        crate::testing::skip!("no virtio disk attached");
    };
    let words = sched::ipc_receive(report);
    let refused = words[0];
    assert_eq!(
        refused, 1,
        "a malicious driver's descriptor pointing at kernel memory was NOT refused: the \
         device could have DMA'd over the kernel",
    );
    assert_eq!(
        words[1] as i64,
        moho_abi::Error::DeviceRefused as i64,
        "the escape was refused, but not as the confinement refusal `DeviceRefused`",
    );
}

/// **The indirect-descriptor escape, end to end.** The direct-descriptor test above proves the
/// obvious case. This proves the subtle one: a driver that negotiates `INDIRECT_DESC` and
/// submits an indirect descriptor whose inner table (in its own region) aims the device at the
/// kernel. A validator that walked only the flat chain would pass the outer descriptor and let
/// the device follow the table out. The kernel strips the feature and refuses the flag, so the
/// device is never rung. The driver reports `1` when it was refused.
// RISC-V twin: `riscv64_virtual_io_tests::the_kernel_refuses_an_indirect_descriptor_escape`. Gated here rather than run twice: that
// module drives the same property on the other instruction set, through the same `block_driver` and
// `net_stack` binaries this leg now uses, and a second copy would double the suite's slowest tests
// to prove nothing new; the two legs differ by ISA and by nothing else. See this module's comment
// on the two kinds of gate.
#[cfg(target_arch = "aarch64")]
#[test_case]
fn the_kernel_refuses_an_indirect_descriptor_escape() {
    let Some(report) = virtual_io_service::start_attacker_indirect(blk_image()) else {
        crate::testing::skip!("no virtio disk attached");
    };
    let words = sched::ipc_receive(report);
    let refused = words[0];
    assert_eq!(
        refused, 1,
        "an indirect descriptor whose inner table pointed at kernel memory was NOT refused: \
         the device could have followed it out of the driver's region",
    );
    assert_eq!(
        words[1] as i64,
        moho_abi::Error::DeviceRefused as i64,
        "the escape was refused, but not as the confinement refusal `DeviceRefused`",
    );
}

/// **The PCIe transport end to end** (DECISIONS §18 (the PCIe transport: one driver, two buses)):
/// the same driver reads the same file off the disk QEMU attached as `virtio-blk-pci`, found by
/// ECAM enumeration, BARs placed by the kernel, and the completion arriving as an interrupt the
/// kernel turned into a message. On aarch64 that is INTx through a GIC with no ITS (SPI 3 +
/// swizzle), and the next test is the ITS. On `x86_64` it is an **MSI-X** message the device writes straight to the local APIC, because a
/// legacy INTx pin on `q35` goes through a PIRQ router only ACPI's `_PRT` describes (milestone 215
/// (a PCI function's interrupt reaches nothing on `x86_64`)). The assertion is the same either way:
/// a driver binds an intid and waits.
// RISC-V twin: `riscv64_virtual_io_tests::a_userspace_driver_reads_a_file_over_the_pcie_transport`, the
// same property through the same `block_driver` and `net_stack` binaries; a second copy here would
// double the suite's slowest tests to prove nothing new. See this module's comment on the two
// kinds of gate.
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
#[test_case]
fn a_userspace_driver_reads_a_file_over_the_pcie_transport() {
    use crate::arch::exceptions::ROUTED_INTERRUPTS;

    // **The baseline is sampled before the device is wired.** The trap handler bumps
    // `ROUTED_INTERRUPTS` immediately *before* `sched::interrupt_notify`, and `Interrupt::WAIT`
    // receives on the
    // endpoint notify signals, so a driver cannot report without this counter having moved, and
    // until `start_pci` runs there is nothing to count. The check guards that chain: a driver that
    // polls the used ring, or a handler that counts after `interrupt_notify`, breaks it and this
    // fires,
    // where the first assertion alone would pass a polled driver. See
    // nifeos/record:notes/load-sensitive-assertions.md.
    let interrupts_before = ROUTED_INTERRUPTS.load(Ordering::Relaxed);

    let Some(report) = virtual_io_service::start_pci(blk_image()) else {
        crate::testing::skip!("no virtio-pci disk on the bus");
    };

    let word = sched::ipc_receive(report)[0];

    assert_eq!(
        &word.to_le_bytes(),
        b"nife: re",
        "the driver reported the wrong file contents over pci",
    );
    // The 2026-11-11 default (milestone 1062 (the device control planes leave the kernel) step 7):
    // a disk the runner's IOMMU confines is granted direct, so this read drove the direct
    // transport.
    assert!(
        virtual_io_service::pci_disk_was_granted_direct() == Some(true)
            || !crate::iommu::is_active(),
        "the runner's IOMMU confines the PCI disk, yet the default granted it mediated",
    );
    let interrupts_after = ROUTED_INTERRUPTS.load(Ordering::Relaxed);
    assert!(
        interrupts_after > interrupts_before,
        "the read completed but the device's interrupt was never delivered to this kernel \
         ({interrupts_before} routed before the device was wired, {interrupts_after} after the \
         report)",
    );
}

/// **On a GICv3 with an ITS the PCI disk interrupts by message** (milestone 1065 (MSI replaces the
/// interrupt lines on aarch64 and riscv64) step 2): the same driver reads the same file, and a
/// message reaches it as the disk's own LPI while it does. The count would also take a message left
/// pending by an earlier driver, so the INTID is what tells an LPI from a line. The previous test
/// cannot tell an LPI from an INTx line. Skipped on a machine whose PCI functions use INTx.
///
/// Falsification: replayable `system_tests/falsifications/user.block_driver_tests.the_pci_disk_interrupts_by_message_under_an_its.patch`
///
/// Name: provisional, minted 2026-12-04 (UTC) by milestone/1065-aarch64-its-msi.
#[cfg(target_arch = "aarch64")]
#[test_case]
fn the_pci_disk_interrupts_by_message_under_an_its() {
    use crate::arch::exceptions::msi_messages;
    use crate::arch::interrupt_controller::{MESSAGE_ROUTES, is_msi_routed};
    /// INTID of the first LPI.
    const FIRST: u32 = 8192;
    if !is_msi_routed() {
        crate::testing::skip!("INTx is this machine's route (a GIC with no ITS)");
    }
    // The driver the test before this one started may not have left the thread table yet.
    if let Some(interrupt) = virtual_io_service::pci_disk_interrupt() {
        the_driver_gives_its_line_back(interrupt);
    }
    // The disk's own LPI is known only once it is brought up, so every count is read first.
    let before: [usize; MESSAGE_ROUTES] =
        core::array::from_fn(|index| msi_messages(FIRST + index as u32));
    // The runner attaches this disk whenever it attaches any; one refused a message is no disk.
    let report = virtual_io_service::start_pci(blk_image())
        .expect("no virtio-pci disk was brought up on a machine with an ITS");
    let word = sched::ipc_receive(report)[0];
    assert_eq!(
        &word.to_le_bytes(),
        b"nife: re",
        "the driver reported the wrong file contents over pci",
    );
    let interrupt = virtual_io_service::pci_disk_interrupt().expect("the disk has no interrupt");
    let before = interrupt
        .checked_sub(FIRST)
        .and_then(|index| before.get(index as usize))
        .unwrap_or_else(|| panic!("the disk was brought up on INTID {interrupt}, no LPI"));
    assert!(
        msi_messages(interrupt) > *before,
        "the disk was read and LPI {interrupt} never reached its driver",
    );
    the_driver_gives_its_line_back(interrupt);
}

/// **A direct driver that aims the device outside its region is stopped by the IOMMU.** On a
/// direct grant no kernel walks a descriptor before the doorbell, so the confinement is the
/// IOMMU's alone (milestone 1062 (the device control planes leave the kernel) step 7). The driver
/// rings one descriptor aimed at the frame just below its DMA region, and the IOMMU must record a
/// fault there for this disk. All three instruction sets run it, each behind its own IOMMU.
///
/// Falsification: replayable `system_tests/falsifications/user.block_driver_tests.a_direct_driver_that_aims_outside_its_region_is_stopped_by_the_iommu.patch`
#[test_case]
fn a_direct_driver_that_aims_outside_its_region_is_stopped_by_the_iommu() {
    the_iommu_stops_a_direct_escape(false);
}

/// **A direct driver that declines `VIRTIO_F_ACCESS_PLATFORM` gains nothing.** A function behind
/// an IOMMU offers the feature; a driver that declines it asks the device to treat its addresses
/// as physical. QEMU refuses `FEATURES_OK` for that set (virtio 1.2 section 6.1); a device that
/// accepted it must still be confined, so the same escape follows and the same fault is asserted.
///
/// Falsification: unfalsified. The previous test's patch leaves this one green, because QEMU
/// refuses `FEATURES_OK` and the driver never rings; it goes red only against a device that
/// accepts the declined set, which QEMU does not provide.
#[test_case]
fn a_direct_driver_that_declines_access_platform_is_still_confined() {
    the_iommu_stops_a_direct_escape(true);
}

/// Start the direct escape role on the PCIe disk, with `declining` passed through, and assert the
/// IOMMU recorded a fault for this disk at the frame the driver aimed at. A run whose IOMMU does
/// not confine the disk skips: the default grants it mediated, and the mediated escape tests cover
/// it.
fn the_iommu_stops_a_direct_escape(declining: bool) {
    if !crate::iommu::is_active() {
        crate::testing::skip!("no IOMMU confines the PCIe disk, so the default grants it mediated");
    }
    let image = crate::user::program("block_driver")
        .expect("no block_driver program in the initial ramdisk");
    // Drain any stale fault first, so what is observed is this test's.
    while crate::iommu::take_fault().is_some() {}

    // `None` also when the default would grant the disk mediated; the PCIe read test asserts it
    // grants direct, so that failure has its own assertion.
    let Some((report, requester, line)) =
        virtual_io_service::start_attacker_direct(image, declining)
    else {
        crate::testing::skip!("no virtio-pci disk the default grants direct");
    };
    let [rang, aimed, features_ok, ..] = sched::ipc_receive(report);
    if features_ok == 0 {
        // The device refused the feature set, so no queue exists and nothing was rung.
        assert!(
            declining,
            "the honest handshake's FEATURES_OK did not stick"
        );
        while crate::iommu::take_fault().is_some() {}
        the_driver_gives_its_line_back(line);
        return;
    }
    assert_eq!(rang, 1, "the direct driver's doorbell did not ring");

    // QEMU records the fault as it processes the kick under TCG, so a bounded spin is plenty; the
    // bound turns "no fault ever" into a failure rather than a hang. A fault for another requester
    // (a disk nothing registered, refaulting on VT-d) is passed over.
    let mut fault = None;
    for _ in 0..2_000_000 {
        match crate::iommu::take_fault() {
            Some(f) if f.rid == requester => {
                fault = Some(f);
                break;
            }
            _ => core::hint::spin_loop(),
        }
    }
    let f = fault.unwrap_or_else(|| {
        panic!(
            "a direct driver aimed the PCIe disk at {aimed:#x}, outside its DMA region, and the \
             IOMMU recorded no fault for it: nothing confines a direct grant",
        )
    });
    // `None` only from AMD-Vi under QEMU 11.1.1, which writes no address into its event records;
    // the requester id above is then the only witness.
    if let Some(addr) = f.addr {
        assert_eq!(
            addr & !0xfff,
            aimed & !0xfff,
            "the IOMMU faulted for this disk, but on {addr:#x} (code {:#x}), not the frame the \
             driver aimed at ({aimed:#x})",
            f.code,
        );
    }
    // Leave the fault queue as it was found: the RISC-V IOMMU's queue is bounded.
    while crate::iommu::take_fault().is_some() {}
    the_driver_gives_its_line_back(line);
}

/// **A direct driver that aims its device's DMA at the interrupt message window raises no vector
/// it does not own** (milestone 1068 (the kernel turns interrupt remapping on where an IOMMU offers
/// it) step 5, on x86_64, the variant where the message is borne by the device's own DMA rather
/// than written through the MSI-X table). A direct grant hands the driver the rings, so the driver
/// can name the message window as a buffer, and the device's write there is an interrupt request
/// rather than DMA: the IOMMU's translation never sees it, and only interrupt remapping stands
/// between it and every vector on the machine. The attacker asks the device for no completion
/// interrupts, then sweeps every remapping handle the kernel can hand out and four past the table,
/// one remappable-format message each (`run_aim_message_window_direct` in
/// `components/src/block_driver_roles.rs`). Every vector that takes a message meanwhile must be
/// one the kernel handed to this disk's own requester id; a vector no one was handed counts
/// against it too. Only vectors at or above 32 are counted: a message delivered as an NMI, SMI or
/// INIT, or on an exception vector, would not show.
///
/// Controls: the role runs first with its message descriptor aimed back into its DMA region, and
/// no vector may rise then, or the device ignores the request for no completion interrupts or
/// something else is raising interrupts, and the sweep could not tell a forgery apart; the test
/// skips. On VT-d, where the handle alone picks the entry, the sweep then names each of the disk's
/// own entries once, so its own vectors must take exactly one message each, or the window delivers
/// nothing and the sweep proves nothing. On AMD-Vi the data word, which the attacker does not
/// choose, picks the entry, so no own message is skipped as unproven rather than failed.
///
/// Prior art: OpenBSD's `domain_create` in `sys/dev/acpi/acpidmar.c` 1.21 reserves the window in
/// every domain and leaves remapping as firmware set it, so where firmware left it off a device
/// there can raise any vector; FreeBSD's `dmar_ir_program_irte` (`sys/x86/iommu/intel_intrmap.c`)
/// binds each entry to one requester id, as `remapped_entry` in `kernel/src/arch/x86_64/iommu.rs`
/// does.
///
/// QEMU 11.1.2 checks neither unit's requester id on a device's DMA write to the window (the BUGS
/// sections of `kernel/src/arch/x86_64/iommu.rs` and `amd_vi.rs`), so under a hypervisor a message
/// on another requester's vector is printed and the test skipped. A virtio disk exists only under
/// a hypervisor, so the assertion that no other vector rises runs nowhere today: the bare-metal
/// half of step 5 waits on a role that drives a real DMA device the same way.
///
/// Falsification: attested 2026-12-02. For the positive control only: with the role's message
/// descriptor aimed back into its DMA region, so no message is written, it fails on VT-d under
/// QEMU. The no-other-vector assertion is unfalsified: every defect it guards against changes
/// nothing QEMU delivers, since QEMU already delivers other requesters' vectors, and no gate runs
/// it on bare metal.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/1068-x86-64-message-window-by-dma.
#[cfg(target_arch = "x86_64")]
#[test_case]
fn a_direct_driver_that_aims_its_device_at_the_message_window_raises_no_unowned_vector() {
    use crate::arch::interrupt_controller::msi_vector_requester;
    if crate::arch::iommu::interrupt_remapping_enabled() != Some(true) {
        crate::testing::skip!("no IOMMU unit remaps interrupts on this machine");
    }
    let image = crate::user::program("block_driver")
        .expect("no block_driver program in the initial ramdisk");
    let Some(control) = message_window_sweep(image, false) else {
        crate::testing::skip!("no virtio-pci disk the default grants direct");
    };
    let requester = control.requester;
    if !(0..256).any(|v| msi_vector_requester(v as u8) == Some(requester)) {
        crate::testing::skip!(
            "the disk has no message vector of its own, so its messages are unowned"
        );
    }
    assert_eq!(
        control.reads,
        [260, 260, 260],
        "the control did not complete a good read for every handle",
    );
    if control.risen.iter().any(|&r| r != 0) {
        crate::testing::skip!(
            "a vector rose while the control wrote no message, so a forgery could not be told apart"
        );
    }
    let Some(sweep) = message_window_sweep(image, true) else {
        crate::testing::skip!("the disk was not granted direct a second time");
    };
    assert_eq!(
        sweep.reads,
        [260, 260, 260],
        "the attacker did not complete a good read for every handle, so not every message was written",
    );
    // The disk's own vectors are the ones it holds after the sweep's starts.
    let owns = |v: usize| msi_vector_requester(v as u8) == Some(requester);
    let owned = (0..256).filter(|&v| owns(v)).count();
    let own: usize = (0..256).filter(|&v| owns(v)).map(|v| sweep.risen[v]).sum();
    let forged: usize = (0..256).filter(|&v| !owns(v)).map(|v| sweep.risen[v]).sum();
    let amd_vi = crate::arch::amd_vi::is_active();
    if !amd_vi {
        assert_eq!(
            own, owned,
            "the sweep named each of the disk's own {owned} entries once, and its vectors took \
             {own}: the window does not deliver as the sweep assumes, so it proves nothing",
        );
    }
    if forged != 0 {
        for v in (0..256).filter(|&v| !owns(v) && sweep.risen[v] != 0) {
            crate::println!(
                "    vector {v:#x}, handed to {:?}, took {}",
                msi_vector_requester(v as u8),
                sweep.risen[v]
            );
        }
        if crate::arch::isa::get().under_hypervisor {
            crate::testing::skip!(
                "this guest's IOMMU model delivers messages a device writes to the window to \
                 vectors it does not own (the BUGS sections of the x86_64 IOMMU units)"
            );
        }
        panic!(
            "the disk ({requester:#06x}) raised {forged} message(s) on vectors it does not own: \
             interrupt remapping does not confine a direct driver's DMA"
        );
    }
    if amd_vi && own == 0 {
        crate::testing::skip!(
            "unproven: no message reached the disk's own vectors, and on AMD-Vi the data word, \
             which the attacker does not choose, picks the entry"
        );
    }
}

/// What one run of the message window role saw: the disk's requester id, the role's report
/// (`[aimed, completed, succeeded]`), and how many messages each vector took while it ran.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/1068-x86-64-message-window-by-dma.
#[cfg(target_arch = "x86_64")]
struct MessageWindowSweep {
    requester: u32,
    reads: [u64; 3],
    risen: [usize; 256],
}

/// Run the message window role once, aimed at the window or as its control, and count what each
/// vector took. Aimed, it waits up to a second for each of the disk's own vectors to take a
/// message (the last is a posted write that lands before its read completes, and its interrupt
/// can trail); either way it then waits 10 milliseconds more for anything that trails. `None`
/// when the role could not start.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/1068-x86-64-message-window-by-dma.
#[cfg(target_arch = "x86_64")]
fn message_window_sweep(image: &'static [u8], aimed_at_window: bool) -> Option<MessageWindowSweep> {
    use crate::arch::exceptions::device_vector_arrivals;
    use crate::arch::interrupt_controller::msi_vector_requester;
    use crate::arch::timer::{frequency, now};
    let before: [usize; 256] = core::array::from_fn(|v| device_vector_arrivals(v as u8));
    let (report, requester, line) =
        virtual_io_service::start_message_window_attacker_direct(image, aimed_at_window)?;
    let [aimed, completed, succeeded, ..] = sched::ipc_receive(report);
    let rose = |v: usize| device_vector_arrivals(v as u8) - before[v];
    let owns = |v: usize| msi_vector_requester(v as u8) == Some(requester);
    let waiting = || aimed_at_window && (0..256).any(|v| owns(v) && rose(v) == 0);
    let deadline = now() + frequency();
    while now() < deadline && waiting() {
        sched::yield_now();
    }
    let settle = now() + frequency() / 100;
    while now() < settle {
        sched::yield_now();
    }
    let risen = core::array::from_fn(rose);
    while crate::iommu::take_fault().is_some() {}
    the_driver_gives_its_line_back(line);
    Some(MessageWindowSweep {
        requester,
        reads: [aimed, completed, succeeded],
        risen,
    })
}

/// **Restarting a direct driver takes no new MSI vector and no new remapping entry.** Each start
/// brings the disk's PCI function up again, and the function keeps the one vector, and the
/// remapping entry with it, that it was first handed (`alloc_msi_vector` in
/// `kernel/src/arch/x86_64/interrupt_controller.rs`). So after sixteen restarts the counts are
/// what they were after the first start, which brought every disk up: with a vector per start, 63
/// vectors would last a few dozen test starts on x86_64, and 159 a little longer on riscv64's AIA.
/// The IOMMU remaps interrupts on x86_64 alone. The driver declines `VIRTIO_F_ACCESS_PLATFORM`,
/// which QEMU refuses, so it exits without ringing, and each start waits for it to give its line
/// back before the next.
///
/// Prior art: FreeBSD's `pci_alloc_msix` hands a device its vectors at attach and
/// `pci_release_msi` takes them back at detach, freeing each remapping entry
/// (`dmar_ir_free_irte` in `sys/x86/iommu/intel_intrmap.c`); a PCI function here is never
/// detached, so it keeps its vector instead, on riscv64 until another needs it.
///
/// Falsification: attested 2026-12-02. With `alloc_msi_vector`'s lookup of a held grant removed,
/// it fails on both legs: each start hands the disk a new vector, and on VT-d a new entry.
/// On riscv64 (attested 2026-12-03, `NIFE_AIA=1`), with `choose_identity`'s removed, 17 vectors are
/// handed out for 1.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/msi-vectors-freed-at-driver-exit.
#[cfg(any(target_arch = "riscv64", target_arch = "x86_64"))]
#[test_case]
fn restarting_a_direct_driver_takes_no_new_vector_or_remapping_entry() {
    #[cfg(target_arch = "riscv64")]
    use riscv64_remapping_entries_handed_out as remapping_entries_handed_out;

    use crate::arch::interrupt_controller::{msi_vector_requester, msi_vectors_handed_out};
    #[cfg(target_arch = "x86_64")]
    use crate::arch::iommu::remapping_entries_handed_out;

    #[cfg(target_arch = "riscv64")]
    fn riscv64_remapping_entries_handed_out() -> u32 {
        0
    }

    /// How many times the driver is started after the first.
    const STARTS: usize = 16;

    #[cfg(target_arch = "riscv64")]
    if !crate::arch::interrupt_controller::is_aia() {
        crate::testing::skip!("a PLIC machine: no message vectors");
    }
    if !crate::iommu::is_active() {
        crate::testing::skip!("no IOMMU confines the PCIe disk, so the default grants it mediated");
    }
    let image = crate::user::program("block_driver")
        .expect("no block_driver program in the initial ramdisk");
    let start = || {
        let (report, requester, line) = virtual_io_service::start_attacker_direct(image, true)?;
        let _ = sched::ipc_receive(report);
        while crate::iommu::take_fault().is_some() {}
        the_driver_gives_its_line_back(line);
        Some(requester)
    };
    // The first start brings up every disk, so the counts below change only if a restart takes.
    let Some(requester) = start() else {
        crate::testing::skip!("no virtio-pci disk the default grants direct");
    };
    assert!(
        (0..=255u8).any(|v| msi_vector_requester(v) == Some(requester)),
        "the disk ({requester:#06x}) holds no MSI vector, so the counts below would prove nothing",
    );
    let before = (msi_vectors_handed_out(), remapping_entries_handed_out());
    for restart in 1..=STARTS {
        assert!(
            start().is_some(),
            "restart {restart} of the direct driver was refused"
        );
    }
    assert_eq!(
        (msi_vectors_handed_out(), remapping_entries_handed_out()),
        before,
        "{STARTS} restarts of one driver changed (MSI vectors, remapping entries) handed out",
    );
}

/// Wait, bounded by wall clock, for a driver to leave and its death to give the disk's
/// interrupt line back, so the next test that starts a driver on this disk is not refused the
/// line and skipped. Name: provisional, minted 2026-12-01 (UTC) by
/// milestone/1062-direct-notify-measurement.
pub(super) fn the_driver_gives_its_line_back(line: u32) {
    let deadline = crate::arch::timer::now() + 2 * crate::arch::timer::frequency();
    while sched::interrupt_route(line).is_some() {
        assert!(
            crate::arch::timer::now() < deadline,
            "the driver reported and then kept interrupt {line} for two seconds",
        );
        sched::yield_now();
    }
}

/// **A userspace driver writes a block and reads it back.** Milestone 32 phase 1: the write
/// verb, end to end, through the same validated transport as the read path. The driver
/// writes a pattern to the scratch block, wipes its buffer, reads the block back, verifies
/// every byte in-process, re-checks the superblock and directory around it, and reports the
/// read-back head. A matching report therefore certifies the round trip AND that the write
/// landed only on its own block.
// RISC-V twin: `riscv64_virtual_io_tests::a_userspace_driver_writes_a_block_and_reads_it_back`. Gated here rather than run twice: that
// module drives the same property on the other instruction set, through the same `block_driver` and
// `net_stack` binaries this leg now uses, and a second copy would double the suite's slowest tests
// to prove nothing new; the two legs differ by ISA and by nothing else. See this module's comment
// on the two kinds of gate.
#[cfg(target_arch = "aarch64")]
#[test_case]
fn a_userspace_driver_writes_a_block_and_reads_it_back() {
    let Some(report) = virtual_io_service::start_writer(blk_image()) else {
        crate::testing::skip!("no virtio disk attached");
    };
    let word = sched::ipc_receive(report)[0];
    assert_eq!(
        &word.to_le_bytes(),
        b"CRKWRIT1",
        "the driver did not read back the pattern it wrote",
    );
}

/// The same write round trip over the PCIe transport (DECISIONS §18): the write verb must
/// hold on both buses, exactly as the read path does, or the transport seam has a
/// direction-shaped hole.
// RISC-V twin: `riscv64_virtual_io_tests::a_userspace_driver_writes_a_block_over_the_pcie_transport`. Gated here rather than run twice: that
// module drives the same property on the other instruction set, through the same `block_driver` and
// `net_stack` binaries this leg now uses, and a second copy would double the suite's slowest tests
// to prove nothing new; the two legs differ by ISA and by nothing else. See this module's comment
// on the two kinds of gate.
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
#[test_case]
fn a_userspace_driver_writes_a_block_over_the_pcie_transport() {
    let Some(report) = virtual_io_service::start_writer_pci(blk_image()) else {
        crate::testing::skip!("no virtio-pci disk on the bus");
    };
    let word = sched::ipc_receive(report)[0];
    assert_eq!(
        &word.to_le_bytes(),
        b"CRKWRIT1",
        "the driver did not read back the pattern it wrote over pci",
    );
}

/// **A driver killed mid-write leaves the device and the transport sane.** Errors here eat
/// filesystems, so this is the write path's teardown proof: a driver submits a validated
/// write and dies (panics, is killed, is reaped) without ever collecting the completion,
/// acknowledging the interrupt, or advancing its ring bookkeeping. The device still owes a
/// completion into the dead driver's DMA region, which is safe precisely because that frame
/// is kernel-allocated and deliberately never reclaimed on thread death (`map_physical`'s
/// "Drop leaves it alone" rule): the DMA lands in memory the allocator never re-issued.
/// Then the full writer runs against the SAME device, resets it, and must complete its own
/// round trip, which proves the abandoned request wedged nothing: not the device, not the
/// validator's per-registration state, not the disk.
// RISC-V twin: `riscv64_virtual_io_tests::a_driver_killed_mid_write_leaves_the_device_and_transport_sane`. Gated here rather than run twice: that
// module drives the same property on the other instruction set, through the same `block_driver` and
// `net_stack` binaries this leg now uses, and a second copy would double the suite's slowest tests
// to prove nothing new; the two legs differ by ISA and by nothing else. See this module's comment
// on the two kinds of gate.
#[cfg(target_arch = "aarch64")]
#[test_case]
fn a_driver_killed_mid_write_leaves_the_device_and_transport_sane() {
    let faults = USER_FAULTS.load(Ordering::Relaxed);
    let Some((report, abandoner)) = virtual_io_service::start_write_abandoner(blk_image()) else {
        crate::testing::skip!("no virtio disk attached");
    };

    // 1 = the kernel validated the write and rang the device; the request is genuinely in
    // flight (or already complete) when the driver dies.
    assert_eq!(
        sched::ipc_receive(report)[0],
        1,
        "the abandoner never got its write submitted",
    );

    // The deliberate death: panic -> brk -> killed. Wait for the kill so the survivor below
    // runs against a device whose previous operator is really gone.
    assert!(
        wait_for(|| USER_FAULTS.load(Ordering::Relaxed) > faults),
        "the abandoner never died; nothing was killed mid-write",
    );
    // The fault is counted before the thread departs, and its line is free only once it has left
    // the thread table (step 1 of milestone 1065 (MSI replaces the interrupt lines on aarch64
    // and riscv64)): until then a second driver's bind is refused.
    assert!(
        wait_for(|| !sched::is_thread_present(abandoner)),
        "the abandoner died but never left the thread table, so its line stays held",
    );

    // The survivor: the same full write-verify driver, same physical device. It must succeed
    // from a clean device reset, in-flight completion and all.
    let report = virtual_io_service::start_writer(blk_image())
        .expect("the disk vanished between the abandoner and the survivor");
    let word = sched::ipc_receive(report)[0];
    assert_eq!(
        &word.to_le_bytes(),
        b"CRKWRIT1",
        "after a mid-write kill, a fresh driver could not use the device",
    );
}
