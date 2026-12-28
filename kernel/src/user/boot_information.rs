//! **The boot information page the kernel writes for the progenitor** (milestone 1190 (the
//! progenitor reads its devices from a boot information page)): every device this boot hands the
//! progenitor, by kind, with the slots its capabilities landed in, and the boot facts that are not
//! objects. The device grants stage their capabilities here instead of inserting them at fixed
//! slots; [`BootInformation::grant`] places them first-free once every fixed grant is in, writes
//! the page in `boot_information_contract`'s layout, and grants it at
//! [`FixedSlot::BOOT_INFORMATION_PAGE`]. The fixed grants themselves go through [`grant_fixed`].
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.

use boot_information_contract::{Kind, Record, Role, Writer};
use memory_address_kinds::PhysicalMemoryAddress;

use crate::capability_object::{CAPABILITY_TABLE_SLOTS, Capability, Rights, page_frame_capability};

/// **A slot in the progenitor's table that a grant fixes by number**, one of the constants below.
/// The progenitor probes each by its number, and an empty one is how it tells that grant absent.
///
/// Name: provisional, minted 2026-11-30 (UTC) by lane/fixed-slots-drop-16, with every constant
/// below.
#[derive(Clone, Copy)]
pub(super) struct FixedSlot(u64);

/// Declares each [`FixedSlot`] constant and builds [`FIXED_SLOTS`] from the same numbers, so the
/// two cannot disagree. The array takes the literals, not the constants: built from the constants,
/// it would count as a use of each, and a slot no grant fills any more would never fail the lint's
/// dead-code check. Only [`grant_fixed`] reads a constant, so one left without a grant does.
/// A `cfg` on an entry reaches its constant and not the array, so a slot whose grant some builds
/// leave out stays fixed in every build.
///
/// Name: provisional, minted 2026-11-30 (UTC) by lane/fixed-slots-drop-16.
macro_rules! fixed_slots {
    ($($(#[$attribute:meta])* $name:ident = $slot:literal;)*) => {
        impl FixedSlot {
            $($(#[$attribute])* pub(super) const $name: FixedSlot = FixedSlot($slot);)*
        }

        /// The fixed slots a device must not take, filled or not. The fault slot is the last, and
        /// first-free placement stops short of it.
        const FIXED_SLOTS: &[u64] = &[$($slot),*];
    };
}

fixed_slots! {
    /// The build region's root budget, granted on every boot.
    BUDGET = 0;
    /// The boot information page, `READ` alone, granted on every boot.
    BOOT_INFORMATION_PAGE = 1;
    /// The clock page, `READ | WRITE | GRANT`, granted on every boot.
    CLOCK_PAGE = 3;
    /// The configuration page, `READ | GRANT`, granted on every boot.
    CONFIGURATION_PAGE = 4;
    /// A filesystem the kernel mounts itself: its request endpoint.
    FILE_SERVICE = 5;
    /// The file service's client windows, for a mounted filesystem or the disk the progenitor
    /// starts one on.
    FILE_CLIENT_WINDOWS = 6;
    /// A terminal on the firmware's screen when there is no GPU: its endpoint.
    SCREEN_TERMINAL = 10;
    /// That terminal's output page.
    SCREEN_TERMINAL_OUTPUT = 11;
    /// The machine statistics page, granted on every boot.
    MACHINE_STATISTICS_PAGE = 23;
    /// The kernel's log ring.
    KERNEL_LOG_RING = 24;
    /// The kernel log ring's cursor page.
    KERNEL_LOG_CURSOR = 25;
    /// The kernel log ring's notification.
    KERNEL_LOG_NOTIFICATION = 26;
    /// A USB keyboard's attach endpoint.
    USB_KEYBOARD_ATTACH = 27;
    /// The progenitor's own address space, granted on every boot.
    OWN_ADDRESS_SPACE = 28;
    /// The kernel-built network stack's endpoint.
    NETWORK_STACK = 29;
    /// The kernel-built network stack's lease endpoint.
    NETWORK_LEASE = 30;
    /// The reboot object, granted on every boot.
    REBOOT = 31;
    /// The disk tree's request endpoint.
    DISK_TREE = 32;
    /// The disk tree's client windows.
    DISK_TREE_CLIENT_WINDOWS = 33;
    /// The base digest page, granted on every boot.
    BASE_DIGEST_PAGE = 34;
    /// The kernel-half page of the self-test, `READ | GRANT`, granted on every boot.
    #[cfg(not(any(test, feature = "system_tests", feature = "bench")))]
    SELF_TEST_PAGE = 35;
    /// The JH7110 TRNG service's request endpoint, `WRITE | GRANT`, granted only on a JH7110 whose
    /// service answered.
    #[cfg(not(any(test, feature = "system_tests", feature = "bench")))]
    TRNG = 36;
    /// The endpoint the self-test verdict comes back on, `WRITE` alone, granted only when the
    /// kernel has a screen.
    #[cfg(not(any(test, feature = "system_tests", feature = "bench")))]
    SELF_TEST_VERDICT = 40;
    /// The PMIC route's endpoint, on a board whose tree names the power controller's bus.
    POWER_MANAGEMENT_CHIP_ROUTE = 41;
}

/// **Insert `capability` at `slot` in the progenitor's table**, or panic naming `what`. Every
/// fixed grant goes through here; a raw `Some(n)` insert into the progenitor's table would bypass
/// [`FIXED_SLOTS`], and nothing but review catches one.
///
/// Name: provisional, minted 2026-11-30 (UTC) by lane/fixed-slots-drop-16.
pub(super) fn grant_fixed(
    tid: crate::thread::ThreadId,
    capability: Capability,
    slot: FixedSlot,
    what: &str,
) {
    let at = crate::sched::thread_control_block_insert_capability(tid, capability, Some(slot.0))
        .unwrap_or_else(|why| panic!("insert {what}: {why:?}"));
    assert_eq!(at, slot.0, "{what} landed in the wrong slot");
}
const _: () =
    assert!(moho_abi::fault::FAULT_RENDEZVOUS_SLOT as usize == CAPABILITY_TABLE_SLOTS - 1);

/// More than any one boot grants; a boot that stages more panics, since the page would lie by
/// omission.
const MAXIMUM_STAGED: usize = 16;

/// What one boot stages at most: a UART, a clock, six virtio devices, an NVMe controller and a
/// fact, and a [`Kind::DEVICE_HAND_OFF`] for each of the four virtio devices a process builds the
/// driver of (both disks, the display and the keyboard).
const STAGED_AT_MOST: usize = 1 + 1 + 6 + 1 + 1 + 4;
const _: () = assert!(STAGED_AT_MOST <= MAXIMUM_STAGED);

/// One staged record: what the page will say, and the capabilities whose slots it will name, each
/// with its page count.
#[derive(Clone, Copy)]
struct Staged {
    record: Record,
    capabilities: [Option<(Capability, u32)>; 3],
}

/// **The records this boot will write**, in the order they were staged.
pub(super) struct BootInformation {
    staged: [Option<Staged>; MAXIMUM_STAGED],
    count: usize,
}

impl BootInformation {
    /// Nothing staged.
    pub(super) const fn new() -> BootInformation {
        BootInformation {
            staged: [None; MAXIMUM_STAGED],
            count: 0,
        }
    }

    /// Stage a fact: a record with no capabilities.
    pub(super) fn fact(&mut self, kind: Kind, value: u64) {
        self.stage(Record::new(kind, 0, value), [None; 3]);
    }

    /// Stage a device of `kind` and `instance`, with its capabilities by [`Role`] and the pages
    /// each covers (0 for one that is not a run of pages).
    pub(super) fn device(
        &mut self,
        kind: Kind,
        instance: u32,
        capabilities: [Option<(Capability, u32)>; 3],
    ) {
        self.stage(Record::new(kind, instance, 0), capabilities);
    }

    /// Stage the [`Kind::DEVICE_HAND_OFF`] record for the device of `kind` and `instance`, which
    /// is granted direct: its `registers` run and the run's length, and its device handoff record.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
    pub(super) fn hand_off(
        &mut self,
        kind: Kind,
        instance: u32,
        registers: (Capability, u32),
        record: Capability,
    ) {
        let earlier = self
            .staged
            .iter()
            .flatten()
            .filter(|s| s.record.kind == Kind::DEVICE_HAND_OFF)
            .count();
        self.stage(
            Record::new(
                Kind::DEVICE_HAND_OFF,
                earlier as u32,
                boot_information_contract::hand_off_value(kind, instance),
            ),
            [Some(registers), None, Some((record, 1))],
        );
    }

    fn stage(&mut self, record: Record, capabilities: [Option<(Capability, u32)>; 3]) {
        let slot = self
            .staged
            .get_mut(self.count)
            .expect("more boot information records than MAXIMUM_STAGED");
        *slot = Some(Staged {
            record,
            capabilities,
        });
        self.count += 1;
    }

    /// **Place every staged capability first-free, write the page and grant it.** Runs after every
    /// fixed grant, so a device never takes a slot a later fixed grant would have wanted, and never
    /// takes one of [`FIXED_SLOTS`] even when that grant is absent.
    pub(super) fn grant(self, tid: crate::thread::ThreadId) {
        let phys = crate::memory::alloc_zeroed()
            .expect("no frame for the boot information page")
            .physical_address()
            .get();
        // SAFETY: `phys` names that frame, direct-mapped, zeroed and owned by nobody else yet, and
        // the slice is exactly one frame long.
        let page = unsafe {
            core::slice::from_raw_parts_mut(
                crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(phys)).get() as *mut u8,
                boot_information_contract::PAGE_BYTES,
            )
        };
        let mut writer = Writer::new(page).expect("a frame holds the header");
        let mut next = 0;
        for staged in self.staged.iter().flatten() {
            let mut record = staged.record;
            for (role, capability) in [Role::Registers, Role::Interrupt, Role::DirectMemoryAccess]
                .into_iter()
                .zip(staged.capabilities)
            {
                if let Some((capability, pages)) = capability {
                    let slot = insert_first_free(tid, capability, &mut next);
                    record = record.with(role, slot, pages);
                }
            }
            writer
                .push(&record)
                .expect("the boot information page holds every staged record");
        }
        grant_fixed(
            tid,
            page_frame_capability(phys, Rights::READ),
            FixedSlot::BOOT_INFORMATION_PAGE,
            "the boot information page",
        );
    }
}

/// Insert `capability` at the first slot from `next` that is neither one of [`FIXED_SLOTS`], the
/// fault slot, nor filled, and move `next` past it.
fn insert_first_free(tid: crate::thread::ThreadId, capability: Capability, next: &mut u64) -> u32 {
    let last = moho_abi::fault::FAULT_RENDEZVOUS_SLOT;
    while *next < last {
        let slot = *next;
        *next += 1;
        if FIXED_SLOTS.contains(&slot) {
            continue;
        }
        match crate::sched::thread_control_block_insert_capability(tid, capability, Some(slot)) {
            Ok(at) => {
                assert_eq!(at, slot);
                return slot as u32;
            }
            Err(moho_abi::Error::SlotOccupied) => continue,
            Err(why) => panic!("insert a device at slot {slot}: {why:?}"),
        }
    }
    panic!("no free slot for a device in the progenitor's capability table");
}
