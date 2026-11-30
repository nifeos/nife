//! **The boot information page the kernel writes for the progenitor** (milestone 1190 (the
//! progenitor reads its devices from a boot information page)): every device this boot hands the
//! progenitor, by kind, with the slots its capabilities landed in, and the boot facts that are not
//! objects. The device grants stage their capabilities here instead of inserting them at fixed
//! slots; [`BootInformation::grant`] places them first-free once every fixed grant is in, writes
//! the page in `boot_information_contract`'s layout, and grants it at [`PAGE_SLOT`].
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.

use boot_information_contract::{Kind, Record, Role, Writer};

use crate::capability_object::{CAPABILITY_TABLE_SLOTS, Capability, Rights, page_frame_capability};

/// The progenitor's slot for the boot information page, `READ` alone, granted on every boot.
///
/// Name: provisional.
pub(super) const PAGE_SLOT: u64 = 1;

/// The fixed slots a device must not take, filled or not: each is a grant the progenitor probes by
/// its number, and an empty one is how it tells that grant absent. Read off the grant functions
/// beside [`super::boot_progenitor`] and `self_test_hand_over`; the fault slot is the last.
const FIXED_SLOTS: &[u64] = &[
    0, PAGE_SLOT, 3, 4, 5, 6, 10, 11, 16, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36,
    40, 41,
];
const _: () =
    assert!(moho_abi::fault::FAULT_RENDEZVOUS_SLOT as usize == CAPABILITY_TABLE_SLOTS - 1);

/// More than any one boot grants (a UART, a clock, six virtio devices, an NVMe controller and a
/// fact); a boot that stages more panics, since the page would lie by omission.
const MAXIMUM_STAGED: usize = 16;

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
            .physical_address();
        // SAFETY: `phys` names that frame, direct-mapped, zeroed and owned by nobody else yet, and
        // the slice is exactly one frame long.
        let page = unsafe {
            core::slice::from_raw_parts_mut(
                crate::arch::mmu::phys_to_virt(phys) as *mut u8,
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
        let at = crate::sched::thread_control_block_insert_capability(
            tid,
            page_frame_capability(phys, Rights::READ),
            Some(PAGE_SLOT),
        )
        .expect("insert the boot information page");
        assert_eq!(at, PAGE_SLOT);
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
