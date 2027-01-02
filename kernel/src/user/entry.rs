//! **Entering user mode**: the spawn description, the ELF child builders' loader, and the `run`
//! family that fakes a trap frame and returns into a program.
//!
//! Name: provisional (milestone 872's lane, 2026-10-11 UTC; §281 (the kernel's user-mode file
//! splits into child modules of `user`)).

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use super::*;

/// A physical page to map into a new process's address space, at a chosen VA.
///
/// The frame is **not** owned by the process (it is shared, or it is device MMIO), so it is not
/// freed when the process dies. See [`AddressSpace::map_physical`].
#[derive(Clone, Copy)]
pub struct Mapping {
    pub va: u64,
    pub phys: PhysicalMemoryAddress,
    pub flags: Flags,
}

/// **Everything a new process is handed at birth.** Its world, made explicit.
///
/// A capability system has no ambient environment: no inherited file descriptors, no `PATH`, no
/// uid. So a process gets *exactly* what is in this struct and nothing else. The whole of what it
/// can do is a function of `arg0`, `grants`, and `maps`, and reading a `Spawn` literal tells you
/// the complete authority of the thing you are about to start.
pub struct Spawn<'a> {
    /// Lands in `x0` at `_start`. A tiny channel for "which role are you" that needs no
    /// capability, the way a real kernel hands a new process its argc.
    pub arg0: u64,
    /// Lands in `x1`. A second scalar the process needs before it can name anything: the virtio
    /// driver's DMA region physical address, which it must write into device descriptors and
    /// cannot discover, because a process only knows virtual addresses.
    pub arg1: u64,
    /// Lands in `x2`. The virtio driver's device registers sit at a sub-page offset (slots are
    /// 0x200 apart, pages are 0x1000), so we map the containing page and tell the driver where in
    /// it the slot begins.
    pub arg2: u64,
    /// Capabilities, granted into slots 0, 1, 2, ... in order.
    pub grants: &'a [crate::capability_object::Capability],
    /// Extra pages: a shared buffer, a device's registers. Mapped after the ELF's own segments.
    pub maps: &'a [Mapping],
    /// **The windows the startup page lists**, so the program reads where they are rather than
    /// compiling the address in (`startup_page_contract`). Each one's first page must be mapped
    /// by [`Self::maps`] or the device run, which [`run`] asserts. A required field with no default,
    /// so every spawner says which of its mappings are windows; empty for a spawner whose program
    /// does not read the page yet. Name provisional.
    pub windows: &'a [startup_page_contract::Window],
}

/// The interrupt the kernel routes for the interrupt-delegation test (19d.2b), which
/// `interrupt_child_builder` delegates to the child it builds.
///
/// aarch64: SGI 3, distinct from the scheduler's RESCHED (0) and the endpoint SGIs (1, 2). RISC-V
/// has no software-generated interrupt a test can raise on itself (the SBI IPI arrives down the
/// software-interrupt arm, never touching `interrupt_route`), so it names the console UART's own
/// line,
/// the same number as [`UART_RECEIVE_INTID`] there; [`spawn_elf_child_builder`] binds that route
/// once and grants two capabilities naming it. `sched::tests`' `delivery_interrupt_number` reaches
/// the same
/// answer.
///
/// Name: ratified 2026-10-18 (calef), with the rule that took `init` out of nife's own names. It is
/// an SGI only on aarch64, which the name no longer claims.
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
#[cfg(target_arch = "aarch64")]
pub const DELEGATED_TEST_INTERRUPT: u32 = 3;
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
#[cfg(target_arch = "riscv64")]
pub const DELEGATED_TEST_INTERRUPT: u32 = 10;
/// `x86_64` (milestone 161 (the x86_64 kernel port)): **the local APIC's self-IPI test vector**.
/// The local APIC delivers a vector to its own CPU on demand through the ICR
/// (`arch::x86_64::interrupt_controller::raise_self_interrupt`), so this ISA is on aarch64's side
/// of the split. The
/// intid for such a source is its vector, hence 0x22; see
/// `arch::x86_64::exceptions::x86_trap_body`'s self-IPI arm.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
#[cfg(target_arch = "x86_64")]
pub const DELEGATED_TEST_INTERRUPT: u32 =
    crate::arch::interrupt_controller::SELF_TEST_VECTOR as u32;

/// **Route a builder's two lines**, the test interrupt and the UART receive interrupt: the UART's
/// number, then each line routed with its rendezvous, one entry where the two are the same line.
/// Panics after printing why a line is refused.
///
/// Name: provisional, minted 2026-12-01 (UTC) by milestone/1065-interrupt-bind-refusal.
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
fn route_builder_interrupts() -> (u32, [Option<(u32, crate::sched::RendezvousId)>; 2]) {
    let bind_for_builder = |intid: u32| {
        let ep = crate::sched::create_rendezvous();
        if !super::route_interrupt_or_report(intid, ep, "child builder", None) {
            panic!(
                "interrupt {intid} is refused as a builder starts, for the reason printed above: an \
                 earlier builder's holding was not released, another driver holds the line, or it \
                 cannot be armed",
            );
        }
        crate::arch::interrupt_controller::enable(intid);
        Some((intid, ep))
    };
    // Routed before the builder exists: the test raises it as soon as the builder is spawned. A
    // raise that finds no route is masked (each architecture's handler), so it would wait for the
    // next `enable`. The child's WAIT drains the count. A line that already has a driver is
    // refused (step 1 of milestone 1065 (MSI replaces the interrupt lines on aarch64 and
    // riscv64)): here that means the last builder was not released, which is the test's bug, so
    // it fails by name.
    let test_line = bind_for_builder(DELEGATED_TEST_INTERRUPT);
    // And the UART receive interrupt (19d.2c), the machine's own number, printed with its source.
    // On QEMU RISC-V it is the same source as DELEGATED_TEST_INTERRUPT, and a second bind of it
    // would be refused, so bind once and grant twice.
    let (uart_receive_intid, uart_interrupt_source) = uart_interrupt_number_and_source();
    crate::println!("  uart interrupt   : {uart_receive_intid} ({uart_interrupt_source})");
    let uart_line = if uart_receive_intid != DELEGATED_TEST_INTERRUPT {
        bind_for_builder(uart_receive_intid)
    } else {
        None
    };
    (uart_receive_intid, [test_line, uart_line])
}

/// **Spawn one of the ELF child builders**, the archive entry `entry`, in the bare world every
/// builder gets (19d.2c, in milestone 19d (run a real workload)).
///
/// `image` is the initial ramdisk and `report` the endpoint granted at slot 1. `entry` must be in
/// the archive and in its measurement table (`trust::require_program_in`): otherwise this panics or halts,
/// rather than leaving a test waiting on a report nobody sends. Slots 0 to 4 hold the building
/// budget, `report`, the console UART's registers, the test interrupt and the UART receive
/// interrupt. This is not the boot path; [`boot_progenitor`] is. See nifeos/record:notes/progenitor-boot.md.
/// Returns a [`holding::Holding`] over the thread and its 12,288-page budget, to hand back.
///
/// Name: ratified 2026-10-18 (calef), with the rule that took `init` out of nife's own names.
/// Refused keeping `spawn_hello`: `hello` was the one binary all six builders were roles of, and
/// that binary is gone.
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
pub fn spawn_elf_child_builder(
    image: &'static [u8],
    entry: &'static str,
    report: crate::sched::RendezvousId,
) -> holding::Holding {
    let (initial_ramdisk_start, initial_ramdisk_len) =
        memory::initial_ramdisk_region().expect("no initial ramdisk to hand the builder");
    // Before anything maps it: a larger archive would run over the next runtime window.
    require_initial_ramdisk_fits(initial_ramdisk_len);
    let initial_ramdisk_pages = initial_ramdisk_len.div_ceil(FRAME_BYTES);

    // Measured before the thread exists, so the check decides whether one is created at all
    // (milestone 22 (trusted init) phase B.1). The chain is the progenitor's, two links long: the
    // archive's measurement table against this kernel image (milestone 104 (the measurement
    // continues past init)), then the builder against the table. Either mismatch halts. The kernel
    // image names no builder; the table does (milestone 697 (the trust root leaves the kernel
    // binary), part 1).
    let boot_fs = match nifefs::Fs::parse(image) {
        Ok(fs) => fs,
        Err(e) => {
            crate::println!("  archive is not a nifefs image: {e:?}");
            crate::sched::exit();
        }
    };
    let Some(builder_bytes) = crate::trust::require_program_in(&boot_fs, entry) else {
        panic!("the initial ramdisk has no '{entry}' program to enter");
    };

    // Carved here rather than inside the thread, so the caller can name it and reclaim it
    // (nifeos/record:notes/frames.md).
    let build_region = crate::memory_region::create_with_ceilings(
        12288,
        crate::memory_region::progenitor_ceilings(),
    )
    .expect("no building budget for the builder");

    // Last before the spawn, so no path that leaves this function early has routed a line.
    let (uart_receive_intid, lines) = route_builder_interrupts();
    let tid = crate::sched::spawn(move || {
        let elf = match Elf::parse_with(builder_bytes, static_elf::NATIVE_MACHINE, FRAME_PAGE_BYTES)
        {
            Ok(e) => e,
            Err(e) => {
                crate::println!("  the {entry} image is not loadable: {e:?}");
                crate::sched::exit();
            }
        };
        // The builder's segments, the archive's page tables and mapping log, a deep stack, and slack.
        let content: u64 = elf
            .segments()
            .map(|seg| {
                let pages = seg.page_range(FRAME_PAGE_BYTES);
                (pages.end - pages.start) / FRAME_BYTES
            })
            .sum::<u64>()
            + 1
            + initial_ramdisk_pages / 512
            + crate::revoke::log_pages_for(initial_ramdisk_pages)
            + PROGENITOR_STACK_PAGES
            + 8;
        crate::sched::defer_kill();
        let mut space = AddressSpace::new(content).expect("no memory for the builder");
        map_segments(&mut space, &elf).expect("could not lay out the builder");
        // A builder's loader and parser have deep call chains, so one page overflows. The entry sp
        // stays USER_STACK_TOP.
        for k in 0..PROGENITOR_STACK_PAGES {
            space
                .map_new(
                    VirtualCpuAddress::new(USER_STACK_VA - k * FRAME_BYTES),
                    Flags::user_data(),
                )
                .expect("could not map the builder's stack");
        }
        #[cfg(any(target_arch = "x86_64", target_arch = "riscv64"))]
        map_timebase_page(&mut space).expect("could not map the builder's timebase page");

        // Reserved RAM the frame allocator does not own, so mapped rather than allocated.
        for i in 0..initial_ramdisk_pages {
            space
                .map_physical(
                    VirtualCpuAddress::new(INITIAL_RAMDISK_VIRTUAL_ADDRESS.get() + i * FRAME_BYTES),
                    PhysicalMemoryAddress::new(initial_ramdisk_start + i * FRAME_BYTES),
                    Flags::user_read_only_data(),
                    crate::revoke::PageMapSource::NoCapability,
                )
                .expect("could not map the initial ramdisk into the builder");
        }

        crate::sched::adopt_address_space(space);
        crate::sched::allow_kill();
        // Slots 0 to 4 in order: `grant` takes the next free slot, and builders name them by number.
        crate::sched::grant(crate::capability_object::memory_region_root_capability(
            build_region,
        ))
        .expect("grant untyped");
        crate::sched::grant(crate::capability_object::rendezvous_capability(
            report,
            crate::capability_object::Rights::WRITE.union(crate::capability_object::Rights::GRANT),
        ))
        .expect("grant report");
        // On x86_64 `UART_PHYS` is zero, so this grants a device capability over physical page
        // zero: a foot gun, marked rather than designed away. The slot is positional, so skipping
        // it would renumber the interrupts after it; every fixture that would map it asks
        // `machine_has_no_device_page_for_the_console()` first and skips.
        crate::sched::grant(crate::capability_object::device_frame_capability(
            UART_PHYS,
            crate::capability_object::Rights::WRITE.union(crate::capability_object::Rights::GRANT),
        ))
        .expect("grant uart device");
        crate::sched::grant(crate::capability_object::interrupt_capability_rights(
            DELEGATED_TEST_INTERRUPT,
            crate::capability_object::Rights::READ.union(crate::capability_object::Rights::GRANT),
        ))
        .expect("grant test interrupt");
        // The number the route above was bound with, or the cap names a source no endpoint serves.
        crate::sched::grant(crate::capability_object::interrupt_capability_rights(
            uart_receive_intid,
            crate::capability_object::Rights::READ.union(crate::capability_object::Rights::GRANT),
        ))
        .expect("grant uart receive interrupt");

        // A builder has no filesystem, so `x2` (the file-service rights the boot path passes) is 0.
        enter_frame(elf.entry(), USER_STACK_TOP, [0, initial_ramdisk_len, 0, 0])
    })
    .expect("could not spawn the builder");
    // The builder's death, at its holding's release, gives both lines back (milestone 1065 step
    // 1), so the next builder routes them again.
    for (intid, ep) in lines.into_iter().flatten() {
        own_interrupt_line_or_report(intid, ep, tid, "builder");
    }

    let mut held = holding::Holding::new();
    held.add_thread(tid);
    held.add_region(build_region);
    held
}

/// **A run of contiguous pages mapped into a new process before it starts**, for a window too large
/// to spell as [`Mapping`]s (the shell on the firmware screen: a screen's aperture is a thousand
/// pages or more, and the kernel has no heap to build a slice that long in; the GPU's DMA region on
/// a direct grant, 684 pages at the 1120x624 scanout).
///
/// Writable, and typed as [`Self::flags`] says. Like every [`Spawn::maps`] entry the process holds
/// no *name* for it: it cannot
/// map it again, delegate it, or revoke it, which is the property `non_volatile_memory_express_service`
/// and milestone 159's TRNG driver chose spawn-time mappings for. **Name provisional.**
#[derive(Clone, Copy)]
pub(crate) struct DeviceRun {
    /// Where the first page lands in the new process.
    pub va: u64,
    /// The first page's physical address. Page-aligned.
    pub phys: PhysicalMemoryAddress,
    /// How many pages. The address space's region grows by the tables and mapping records they need
    /// (`load`'s `windowed`), so the caller's window is the only bound on it.
    pub pages: u64,
    /// **How each page is mapped**: `page_tables::Flags::user_write_combining` only for memory the
    /// process writes and never reads (a framebuffer aperture; a register window combined would
    /// lose the order of its stores), `Flags::user_device` for registers, and `Flags::user_data`
    /// for a DMA region in RAM. A required field with no default, so each caller says which.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
    pub flags: Flags,
}

/// Load the initial ramdisk program and become it, handed the world described by `spawn`. Never
/// returns.
pub fn run(image: &[u8], spawn: Spawn) -> ! {
    run_with(image, spawn, None, None)
}

/// [`run`], with one [`DeviceRun`] mapped as well. Never returns. **Name provisional.**
pub(crate) fn run_with_device_run(image: &[u8], spawn: Spawn, device: DeviceRun) -> ! {
    run_with(image, spawn, Some(device), None)
}

/// [`run`], and the process also holds its own address space, `WRITE`, at `slot` (§255 (each
/// socket is its own capability)): the network stack's spawn, so it can `UNMAP` a closed socket's
/// page. `supervision_contract::CHILDS_OWN_SPACE` is the progenitor's twin. Never
/// returns. Name provisional.
pub fn run_with_own_space(image: &[u8], spawn: Spawn, slot: u64) -> ! {
    run_with(image, spawn, None, Some(slot))
}

fn run_with(image: &[u8], spawn: Spawn, device: Option<DeviceRun>, own_space: Option<u64>) -> ! {
    // Every window this process will have mapped beyond its image: the `Spawn` windows, a device
    // run, and every granted `PageFrame` run, both those still in `spawn.grants` and those the spawn
    // closure already placed with `grant_at`. See [`load`] and nifeos/record:notes/user-address-spaces.md.
    let granted_runs: u64 = spawn
        .grants
        .iter()
        .map(|g| g.object().mappable_pages())
        .sum::<u64>()
        + crate::sched::current_mappable_pages();
    let windowed = spawn.maps.len() as u64 + device.as_ref().map_or(0, |d| d.pages) + granted_runs;
    crate::sched::defer_kill();
    for w in spawn.windows {
        assert!(
            window_is_mapped(w, spawn.maps, device.as_ref()),
            "the startup page lists {w:?}, which this spawn does not map whole",
        );
    }
    let (mut space, entry) = match load(image, windowed, spawn.windows) {
        Ok(v) => v,
        Err(e) => {
            crate::println!();
            crate::println!("  refused to load a user program: {e}");
            crate::println!("  the kernel is fine.");
            crate::sched::exit();
        }
    };

    // The extra pages go in before the address space is handed off.
    for m in spawn.maps {
        space
            .map_physical(
                VirtualCpuAddress::new(m.va),
                m.phys,
                m.flags,
                crate::revoke::PageMapSource::NoCapability,
            )
            .expect("could not map a Spawn page into the new address space");
    }
    if let Some(d) = device {
        for k in 0..d.pages {
            space
                .map_physical(
                    VirtualCpuAddress::new(d.va + k * FRAME_BYTES),
                    PhysicalMemoryAddress::new(d.phys.get() + k * FRAME_BYTES),
                    d.flags,
                    crate::revoke::PageMapSource::NoCapability,
                )
                .expect("could not map a device run into the new address space");
        }
    }

    let name = crate::sched::adopt_address_space(space);
    crate::sched::allow_kill();

    // In order, so slot k is `grants[k]`: the `Spawn` literal is the process's whole authority.
    for &granted in spawn.grants {
        crate::sched::grant(granted).expect("no free capability slot");
    }
    if let Some(slot) = own_space {
        crate::sched::grant_at(
            slot,
            crate::capability_object::address_space_capability(
                name,
                crate::capability_object::Rights::WRITE,
            ),
        )
        .expect("the own-space slot was already occupied");
    }

    enter_at(entry, spawn.arg0, spawn.arg1, spawn.arg2)
}

/// Does the spawn map `w`'s first page, through `maps` or the device run? A window listed at an
/// address the space lacks would send the program to a fault; refusing it at spawn names the
/// spawner instead. A window may be sparse inside its
/// span: the xHCI register window maps only the pages its register mask names.
fn window_is_mapped(
    w: &startup_page_contract::Window,
    maps: &[Mapping],
    device: Option<&DeviceRun>,
) -> bool {
    let first = w.virtual_address;
    maps.iter().any(|m| m.va == first)
        || device.is_some_and(|d| first >= d.va && first < d.va + d.pages * FRAME_BYTES)
}

/// Drop the **current** thread to user mode at `entry` on `user_sp`, with the four start words in
/// the first four argument registers. Never returns.
///
/// The entry path for a thread started through the TCB object surface, which runs on the freshly
/// scheduled thread with its address space already installed by the context switch.
pub(crate) fn enter_at_on_current(entry: u64, user_sp: u64, args: [u64; 4]) -> ! {
    enter_frame(entry, user_sp, args)
}

/// Drop to EL0 at `entry` on a fresh stack, with `arg0` in `x0` and start word 3 zero. Never
/// returns.
fn enter_at(entry: u64, arg0: u64, arg1: u64, arg2: u64) -> ! {
    enter_frame(entry, USER_STACK_TOP, [arg0, arg1, arg2, 0])
}

/// Build the user-entry trap frame at the top of this thread's kernel stack and return into user
/// mode at `entry` on `user_sp`. Never returns.
///
/// The frame must be at the top, because the next trap rebuilds it there, and above the live `sp`,
/// because a callee or a trap builds below it. Both are asserted. See nifeos/record:notes/userspace.md and
/// nifeos/record:notes/riscv-port.md.
fn enter_frame(entry: u64, user_sp: u64, args: [u64; 4]) -> ! {
    #[cfg(feature = "coverage")]
    crate::sched::record_current_entry(entry, user_sp);

    // Not a local: `enter_userspace` does `mov sp, x0`, and the next trap's `SAVE_CONTEXT` rebuilds
    // the frame at exactly this address, so it must be writable stack, never `.rodata`.
    let top = crate::sched::current_kernel_stack_top()
        .expect("a user thread needs a kernel stack of its own to be trapped onto");

    // Only the TCB entry path can be shallow, so only `user_entry_trampoline` drops `sp` by a frame
    // before the first Rust frame; `thread_trampoline` reaches here through `run` and the ELF
    // loader, far below the top. If that stops being true, the second assertion below says so.
    let slot = top - size_of::<TrapFrame>() as u64;
    let frame = slot as *mut TrapFrame;

    // One check per exec, against a fault storm that walks `sp` through the kernel image.
    assert!(
        mmu::translate(frame as u64).is_some_and(|(_, f)| f.is_writable()),
        "the user's TrapFrame at {frame:p} is not in writable memory",
    );

    // Necessary, not sufficient: this function's own frame above `sp` is covered by the
    // trampoline's reservation.
    assert!(
        slot >= crate::arch::current_sp(),
        "the user's TrapFrame at {frame:p} is below the live sp: a callee frame or a trap frame \
         will be built over it",
    );

    // SAFETY: `frame` is 16-byte-aligned writable kernel stack (a KernelStack top is page
    // aligned and TrapFrame is a multiple of 16), the user code and stack are mapped, and the
    // user address space is installed. `arch` owns the register layout: we ask for a user-entry
    // frame and hand it back to `arch` to make the jump (nifeos/record:notes/riscv-port.md, leak #3).
    unsafe {
        frame.write(TrapFrame::for_user_entry(entry, user_sp, args));
        enter_user(frame)
    }
}

/// The `kernel_test_subject` program's roles (`fixtures/src/kernel_test_subject.rs`), passed in the
/// first argument register.
///
/// `ROUND_TRIP` yields twice and exits: two system calls from user mode, where the second can only
/// happen if the return from the first genuinely put the thread back at EL0/U-mode.
///
/// Name: provisional, minted 2026-10-22 (UTC) by lane maintainer/rename-outlaw: the program's
/// ratified name and the role.
// The tests use it on both ISAs; of the two boot tours only RISC-V's has a system-call-count step.
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
pub const KERNEL_TEST_SUBJECT_ROUND_TRIP: u64 = 0;

/// `READ_KERNEL` reads the address handed to it in the second argument register, which is what makes
/// the program portable: the kernel's own memory lives at a different virtual address on each ISA,
/// and the caller knows which. See `tests::a_user_program_cannot_read_a_kernel_address`.
///
/// Name: provisional, minted 2026-10-22 (UTC) by lane maintainer/rename-outlaw: the program's
/// ratified name and the role.
// The tour uses it, and the shell/bench boots skip the tour.
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
pub const KERNEL_TEST_SUBJECT_READ_KERNEL: u64 = 1;

/// `BUILD_WITH_NOTHING` tries to mint a page, a message and a kernel object on slots it was never
/// granted, and reports the three errnos, which is claim 23's zero-authority corner: with no
/// untyped budget in the table, every path to building must answer "nothing there".
///
/// Name: provisional, minted 2026-10-22 (UTC) by lane maintainer/rename-outlaw: the program's
/// ratified name and the role.
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
pub const KERNEL_TEST_SUBJECT_BUILD_WITH_NOTHING: u64 = 2;
