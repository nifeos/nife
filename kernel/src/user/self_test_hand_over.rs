//! **What the kernel hands the progenitor for the boot self-test's userspace half** (milestone
//! 1063): the page that carries the kernel's half (`self_test_contract::kernel_half`), the JH7110
//! TRNG service the `clock` and `true_random_number_generator` checks read, and disk 0 for
//! `block_device`, mediated or direct. The progenitor passes all of it to `boot_self_test` and
//! keeps none of it. On a machine with a screen it also grants the endpoint the verdict comes back
//! on, for the kernel to paint ([`paint_the_verdict`]). See
//! nifeos/record:notes/self-test-checks.md, "The two halves".
//!
//! Name: provisional, minted 2026-11-10 (UTC) by lane
//! `milestone/1063-the-boot-self-test-spawns-from-userspace`.

//! # BUGS
//!
//! - The JH7110 TRNG service and disk 0's grant are started here, in the hand-over, by the kernel:
//!   milestone 811 (the boot services leave the kernel) moves every such starter to userspace.
//! - A TRNG service that never sends its readiness report leaves a kernel thread parked on the
//!   receive; the boot carries on after five seconds and `true_random_number_generator` says why.
//! - A progenitor that never sends on the screen endpoint, because the program died before its
//!   verdict or was never built, leaves [`paint_the_verdict`]'s kernel thread parked on its
//!   receive for the life of the boot.

use memory_address_kinds::PhysicalMemoryAddress;
use self_test_contract::kernel_half::{KernelHalf, flag, word};

use super::boot_information::{FixedSlot, grant_fixed};
use super::*;
use crate::capability_object::{Rights, page_frame_capability, rendezvous_capability};

/// **Grant the self-test's slots**: build the kernel-half page from the kernel's tally and the
/// facts below, then insert it and whatever services this machine has. Disk 0, when there is one,
/// is staged in `information` as block device instance 0 ([`wire_disk_zero`]).
pub(super) fn grant_self_test(
    tid: crate::thread::ThreadId,
    information: &mut super::boot_information::BootInformation,
) {
    let mut half = KernelHalf {
        tally: crate::self_test::kernel_tally(),
        ..KernelHalf::default()
    };
    if crate::self_test::injects() {
        half.flags |= flag::INJECT;
    }
    // Certainly mapped, and certainly not a user program's: the kernel's own fault counter.
    half.words[word::KERNEL_VIRTUAL_ADDRESS] =
        &raw const crate::arch::exceptions::USER_FAULTS as u64;

    if let Some(request) = start_jh7110_trng(&mut half) {
        grant_fixed(
            tid,
            rendezvous_capability(request, Rights::WRITE.union(Rights::GRANT)),
            FixedSlot::TRNG,
            "the JH7110 TRNG service",
        );
    }
    // `None` is a disk 0 not staged; `block_device` reports it absent itself.
    let _ = wire_disk_zero(&mut half, information);

    if crate::console::peek_screen().is_some()
        && let Some(verdict) = paint_the_verdict()
    {
        grant_fixed(
            tid,
            rendezvous_capability(verdict, Rights::WRITE),
            FixedSlot::SELF_TEST_VERDICT,
            "the self-test's screen endpoint",
        );
    }
    let words = half.to_words();
    // Zeroed, so a previous occupant's bytes are not visible past the words written.
    let phys = crate::memory::alloc_zeroed()
        .expect("no frame for the self-test page")
        .physical_address()
        .get();
    // SAFETY: `phys` names that frame, direct-mapped and owned by nobody else yet, and the words
    // are 120 bytes, far under `FRAME_BYTES`, so the copy stays inside the frame.
    unsafe {
        core::ptr::copy_nonoverlapping(
            words.as_ptr(),
            crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(phys)).get() as *mut u64,
            words.len(),
        );
    }
    grant_fixed(
        tid,
        page_frame_capability(phys, Rights::READ.union(Rights::GRANT)),
        FixedSlot::SELF_TEST_PAGE,
        "the self-test page",
    );
}

/// **Wait for the self-test's verdict on a fresh endpoint and paint it on the screen.**
///
/// The progenitor's console reaches the UART alone while the kernel paints the screen (aarch64 and
/// riscv64 with a `ramfb`, and a firmware screen until it is handed to a terminal), so the verdict
/// `boot_self_test` prints would never be on it. One message comes back here: the tally, in
/// `boot_ladder::verdict::Tally::to_packed`'s form. The kernel renders the line from it with the
/// code the program printed it with, so nothing the progenitor sends is painted as text, and paints
/// it on the screen only, since the UART already carries the program's own copy. The thread takes
/// one message and ends. `None` when no thread could be spawned, and then nothing is granted.
fn paint_the_verdict() -> Option<crate::sched::RendezvousId> {
    let verdict = crate::sched::create_rendezvous();
    crate::sched::spawn(move || {
        let [packed, ..] = crate::sched::ipc_receive(verdict);
        let tally = boot_ladder::verdict::Tally::from_packed(packed);
        crate::console::paint_on_screen(format_args!("{}\n", tally.verdict(crate::console::HEADS)));
    })?;
    Some(verdict)
}

/// **Stage disk 0 for `block_device`** in `information` as block device instance 0: virtio-mmio
/// first, else the PCIe virtio-blk. A PCIe function [`virtual_io_grant::choose_for_hand_over`]
/// grants direct is staged by [`stage_direct`](super::progenitor_boot::stage_direct): its register
/// run, its interrupt, a one-page DMA run and a device handoff record naming `block_driver`'s read
/// role. A PCIe function whose direct grant cannot be carved, and any other, is registered with the kernel's virtio confinement, its interrupt routed and
/// enabled, with a zeroed DMA page that records its own physical base
/// (`moho_abi::virtual_io::DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET`). The
/// hand-over's file service, installer and surveyor use disks of their own. Nothing is staged with
/// no virtio disk, which is every boot `boot-check` makes and every board, nor when the IOMMU
/// refuses to attach it or the line already has a driver.
fn wire_disk_zero(
    half: &mut KernelHalf,
    information: &mut super::boot_information::BootInformation,
) -> Option<()> {
    let (transport, intid, rid, bit) = if let Some(d) = crate::virtual_io::find_block_device() {
        (
            crate::virtual_io::Transport::Mmio {
                mmio_phys: d.mmio_phys,
            },
            d.intid,
            None, // virtio-mmio has no IOMMU in front of it on either board
            flag::DISK_MEMORY_MAPPED,
        )
    } else {
        let d = crate::pci::find_block_device()?;
        match virtual_io_grant::choose_for_hand_over(&d) {
            Ok((window, registers)) => match super::progenitor_boot::stage_direct(
                information,
                &super::progenitor_boot::DirectStage {
                    device: (boot_information_contract::Kind::VIRTUAL_IO_BLOCK, 0),
                    name: "disk 0",
                    function: (&d, d.intid, Some(d.rid)),
                    grant: (&window, registers),
                    pages: 1,
                },
                ::driver_process_contract::device_hand_off::BlockDriverRole::Read,
            ) {
                Ok(_) => {
                    half.flags |= flag::DISK_PCI;
                    return Some(());
                }
                Err(super::progenitor_boot::DirectRefusal::Line) => return None,
                // The route is taken back, and the disk is granted mediated below.
                Err(super::progenitor_boot::DirectRefusal::Carve) => {}
            },
            Err(why) => crate::println!("  disk 0: mediated grant ({why:?})"),
        }
        (
            crate::virtual_io::Transport::pci(&d),
            d.intid,
            Some(d.rid), // the PCIe requester id the IOMMU keys its tables on
            flag::DISK_PCI,
        )
    };
    // Zeroed first, so no stale descriptor is visible to the device or the driver's first read.
    // No free frame refuses the grant, as for a direct carve refused for want of memory.
    let Some(dma) = crate::memory::alloc_zeroed() else {
        crate::println!("  disk 0: REFUSED, no DMA frame is free");
        return None;
    };
    let dma = dma.physical_address().get();
    // Registered first, so a device the IOMMU refuses leaves nothing else behind.
    let Some(vid) =
        crate::virtual_io::register(transport, PhysicalMemoryAddress::new(dma), FRAME_BYTES, rid)
    else {
        let dma = PhysicalMemoryAddress::new(dma);
        crate::memory::free(page_frames::PageFrame::from_physical_address(dma));
        return None;
    };
    write_dma_phys(dma);
    // A line that already has a driver is refused (step 1 of milestone 1065 (MSI replaces the
    // interrupt lines on aarch64 and riscv64)), and the disk is not handed over.
    if !route_interrupt_or_report(intid, crate::sched::create_rendezvous(), "disk 0", rid) {
        crate::virtual_io::unregister(vid);
        let dma = PhysicalMemoryAddress::new(dma);
        crate::memory::free(page_frames::PageFrame::from_physical_address(dma));
        return None;
    }
    crate::arch::interrupt_controller::enable(intid);
    half.flags |= bit;
    information.device(
        boot_information_contract::Kind::VIRTUAL_IO_BLOCK,
        0,
        super::progenitor_boot::virtual_io_trio(&VirtualIoBootGrant { vid, intid, dma }),
    );
    Some(())
}

/// How long the hand-over waits for the TRNG service's readiness report, in seconds: far beyond an
/// honest bring-up, which takes milliseconds.
const TRNG_READY_SECONDS: u64 = 5;

/// **Bring the JH7110 TRNG up and wire its service**, recording in `half` what the clock-and-reset
/// controller and the service answered. `Some(request)` when the service sent its readiness report
/// in time. `None` on every machine but a JH7110, which is every machine CI boots.
fn start_jh7110_trng(half: &mut KernelHalf) -> Option<crate::sched::RendezvousId> {
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    static REPORT: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
    static DONE: AtomicBool = AtomicBool::new(false);

    let device = entropy_service::jh7110_trng_device()?;
    half.flags |= flag::TRUE_RANDOM_NUMBER_GENERATOR_FOUND;
    if device.status_okay {
        half.flags |= flag::TRUE_RANDOM_NUMBER_GENERATOR_STATUS_OKAY;
    }
    half.words[word::TRUE_RANDOM_NUMBER_GENERATOR_REGISTERS] = device.registers_physical_address;
    let Some(image) = program("jh7110_entropy") else {
        half.flags |= flag::TRUE_RANDOM_NUMBER_GENERATOR_PROGRAM_MISSING;
        return None;
    };
    let start = crate::arch::timer::now();
    let w = entropy_service::ensure(image, entropy_service::Bus::Jh7110)?;
    half.flags |= flag::TRUE_RANDOM_NUMBER_GENERATOR_WIRED;
    if let Some(report) = w.clock {
        half.flags |= flag::CLOCK_REPORTED;
        let summary = report.summary;
        for (ok, bit) in [
            (
                summary.clocks_running == summary.clocks_in_plan,
                flag::CLOCK_RUNNING,
            ),
            (
                summary.resets_released == summary.resets_in_plan,
                flag::CLOCK_RELEASED,
            ),
            (summary.already_up, flag::CLOCK_ALREADY_UP),
        ] {
            if ok {
                half.flags |= bit;
            }
        }
        // The server answers a count, not the raw registers or a poll count, so the clocks' words
        // are read back through it after the bring-up, and the before and poll words stay zero.
        let read = |index| {
            crate::user::jh7110_clock_and_reset_service::read_clock(
                device.registers_physical_address,
                index,
            )
            .unwrap_or(0)
        };
        half.words[word::CLOCK_AFTER] = u64::from(read(0)) | (u64::from(read(1)) << 32);
    }
    if let Some(window) = entropy_service::jh7110_crg_window() {
        half.words[word::CLOCK_WINDOW] = window.base_physical_address();
        if window.is_from_tree() {
            half.flags |= flag::CLOCK_FROM_TREE;
        }
    }

    // The report arrives on a helper thread, because a receive has no deadline.
    let ready = w.ready?;
    DONE.store(false, Ordering::SeqCst);
    crate::sched::spawn(move || {
        let report = crate::sched::ipc_receive(ready);
        for (slot, word) in REPORT.iter().zip(report) {
            slot.store(word, Ordering::Relaxed);
        }
        DONE.store(true, Ordering::SeqCst);
    })?;
    let deadline = start + TRNG_READY_SECONDS * crate::arch::timer::frequency();
    while !DONE.load(Ordering::SeqCst) && crate::arch::timer::now() < deadline {
        crate::sched::yield_now();
    }
    if !DONE.load(Ordering::SeqCst) {
        return None;
    }
    half.flags |= flag::TRUE_RANDOM_NUMBER_GENERATOR_ANSWERED;
    half.words[word::TRUE_RANDOM_NUMBER_GENERATOR_BRING_UP_TICKS] =
        crate::arch::timer::now().wrapping_sub(start);
    for (i, slot) in REPORT.iter().enumerate() {
        half.words[word::TRUE_RANDOM_NUMBER_GENERATOR_REPORT + i] = slot.load(Ordering::Relaxed);
    }
    if (half.words[word::TRUE_RANDOM_NUMBER_GENERATOR_REPORT + 1] >> 32) as u32
        & jh7110_entropy::STATUS_256_BIT_OUTPUT
        != 0
    {
        half.flags |= flag::TRUE_RANDOM_NUMBER_GENERATOR_256_BIT;
    }
    Some(w.request)
}
