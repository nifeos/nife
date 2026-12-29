use memory_address_kinds::PhysicalMemoryAddress;

use super::*;
use crate::capability_object::{Rights, rendezvous_capability};
use crate::sched::RendezvousId;

/// Where the service expects its two mappings.
///
/// `CLOCK_VA` is public because the set authority lives there, and the NTP tests aim a write at it
/// from a process that holds no such mapping.
pub const CLOCK_VA: u64 = driver_process_contract::clock::PAGE_VIRTUAL_ADDRESS;
const RTC_VA: u64 = driver_process_contract::clock::REGISTERS_VIRTUAL_ADDRESS;

/// What the clock service was wired with, so a test (or a real progenitor) can play its clients.
pub struct Wiring {
    /// The service's startup report.
    pub report: RendezvousId,
    /// The propose endpoint. A holder of `WRITE` here may ask; it may not tell.
    pub propose: RendezvousId,
    /// The clock page's physical frame, so a reader can be given a read-only mapping of it
    /// (and so the kernel's own tests can read it through the direct map).
    pub page_phys: PhysicalMemoryAddress,
    /// Which RTC the machine turned out to have, one of `driver_process_contract::clock::real_time_clock`.
    pub kind: u64,
}

/// Does this machine have an RTC at all?
///
/// Elsewhere the device tree answers (`memory::rtc_region()`). On `x86_64` the answer is always
/// yes: every PC-compatible machine has the CMOS at `driver_process_contract::clock::real_time_clock::INDEX_PORT`, and the
/// kernel no longer reads it, so it cannot tell a dead battery from a live clock. A test asks
/// before [`start`], so a skip leaves no service's frames charged to it.
///
/// # BUGS
/// - On `x86_64` a CMOS that reads as no date (a dead battery with no host to seed it) fails the
///   RTC-dependent tests instead of skipping them: only the clock service reads the CMOS, and it
///   reports that case as `State::UNKNOWN`.
pub fn machine_has_no_rtc() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        false
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        crate::memory::rtc_region().is_none()
    }
}

/// The reason every RTC-dependent test gives when it skips. One string, because four files share
/// one cause and a reader comparing two runs should not have to decide whether two wordings mean
/// the same thing.
pub const NO_RTC: &str = "this machine has no real-time clock (no RTC binding in its device \
                          tree)";

/// Wire and spawn the clock service.
pub fn start(image: &'static [u8]) -> Wiring {
    // Zeroed: a page nobody has published to reads as `State::UNKNOWN`, not as 1970.
    let page_phys = crate::memory::alloc_zeroed()
        .expect("no frame for the clock page")
        .physical_address();

    let report = crate::sched::create_rendezvous();
    let propose = crate::sched::create_rendezvous();
    spawn_with(image, page_phys, report, propose).0
}

/// The pages [`start_in`] retypes from its region: the clock page and the two endpoints.
pub const REGION_PAGES: u64 = 3;

/// [`start`], with everything it builds retyped from `region`, and the service's thread beside
/// the wiring, so a caller can hand it all back.
///
/// The service blocks in `RECEIVE` on `propose`, which lives in `region`, so reclaiming the region
/// is what wakes it to spend an armed kill: `Holding`'s ordinary case. Reclaim it only once
/// nothing else reads the clock page, which is in the region too.
pub fn start_in(image: &'static [u8], region: u64) -> (Wiring, crate::thread::ThreadId) {
    let page_phys = crate::memory_region::retype_page(region).expect("no clock page in the region");
    let report = crate::sched::create_rendezvous_from(region).expect("no report endpoint");
    let propose = crate::sched::create_rendezvous_from(region).expect("no propose endpoint");
    spawn_with(image, page_phys, report, propose)
}

fn spawn_with(
    image: &'static [u8],
    page_phys: PhysicalMemoryAddress,
    report: RendezvousId,
    propose: RendezvousId,
) -> (Wiring, crate::thread::ThreadId) {
    let rtc = crate::memory::rtc_region();

    // On x86_64 the RTC is the CMOS behind two I/O ports, which the service reads itself through
    // the `PortRange` granted below (§130 (how the userspace clock service reads the x86 CMOS RTC));
    // elsewhere the device tree names a page.
    #[cfg(target_arch = "x86_64")]
    let kind = driver_process_contract::clock::real_time_clock::CMOS;
    #[cfg(not(target_arch = "x86_64"))]
    let kind = rtc.map_or(
        driver_process_contract::clock::real_time_clock::NONE,
        |(_, _, k)| k,
    );

    // The RTC page is mapped with no `DeviceFrame` capability, as the console's UART is: the
    // service never delegates it, and §41 (a device is revoked by taking it back)'s revocation
    // reaches the mapping either way.
    let mut maps = [
        Mapping {
            va: CLOCK_VA,
            phys: page_phys,
            flags: Flags::user_data(), // read/WRITE: the service is a setter
        },
        Mapping {
            va: RTC_VA,
            phys: PhysicalMemoryAddress::new(0),
            flags: Flags::user_device(),
        },
    ];
    let n_maps = match rtc {
        Some((phys, _, _)) => {
            maps[1].phys = PhysicalMemoryAddress::new(phys);
            2
        }
        None => 1,
    };

    let grants = [
        rendezvous_capability(propose, Rights::READ), // slot 0: serve proposals
        rendezvous_capability(report, Rights::WRITE), // slot 1: the startup verdict
        // Slot 2, x86_64 only: the CMOS ports. `WRITE` because the I/O permission bitmap cannot
        // permit `in` without `out`; no `GRANT`, since the service never lends them on.
        #[cfg(target_arch = "x86_64")]
        crate::capability_object::port_range_capability(
            driver_process_contract::clock::real_time_clock::INDEX_PORT,
            driver_process_contract::clock::real_time_clock::DATA_PORT
                - driver_process_contract::clock::real_time_clock::INDEX_PORT
                + 1,
            Rights::WRITE,
        ),
    ];

    let tid = crate::sched::spawn(move || {
        run(
            image,
            Spawn {
                arg0: kind, // which register layout the MACHINE has, not which ISA we are
                arg1: 0,
                arg2: 0,
                grants: &grants,
                maps: &maps[..n_maps],
                windows: &[],
            },
        )
    })
    .expect("could not spawn the clock service");

    (
        Wiring {
            report,
            propose,
            page_phys,
            kind,
        },
        tid,
    )
}

impl Wiring {
    /// The clock page as the kernel sees it, through the direct map. A reader process would
    /// hold a read-only mapping instead; the publish protocol and the layout are the same either
    /// way, because they come from the one contract crate.
    pub fn page(&self) -> moho_abi::clock::ClockPage {
        // SAFETY: a frame this module allocated and still owns, named through the direct map.
        unsafe {
            moho_abi::clock::ClockPage::new(mmu::phys_to_virt(self.page_phys).get() as *const _)
        }
    }

    /// Wall-clock nanoseconds as a reader would compute them: the page's offset plus the
    /// monotonic counter. 0 when the machine does not know.
    pub fn wall_nanoseconds(&self) -> u64 {
        let r = self.page().read();
        if r.state.is_known() {
            moho_abi::clock::wall_nanoseconds(r.offset_nanoseconds, monotonic_nanoseconds())
        } else {
            0
        }
    }

    /// Play a proposer: `CALL` the propose endpoint. Returns `(status, wall_nanos_after)`.
    pub fn propose_nanoseconds(
        &self,
        unix_nanoseconds: u64,
    ) -> (
        Result<moho_abi::clock::Status, moho_abi::service_error::Decoded>,
        u64,
    ) {
        let r = crate::sched::ipc_call(
            self.propose,
            [
                moho_abi::clock::request(moho_abi::clock::Operation::PROPOSE),
                unix_nanoseconds,
            ],
        );
        (moho_abi::clock::Status::from_reply(r[0]), r[1])
    }
}

/// Monotonic nanoseconds since boot, the kernel's copy of the reader's arithmetic. Split into
/// seconds and a remainder for the same reason the service's version is: the naive
/// `ticks * 1_000_000_000` overflows a `u64` a few minutes into a boot.
pub fn monotonic_nanoseconds() -> u64 {
    let freq = crate::arch::timer::frequency();
    let ticks = crate::arch::timer::now();
    let seconds = ticks / freq;
    let rem = ticks % freq;
    seconds * moho_abi::clock::NANOSECONDS_PER_SECOND
        + rem * moho_abi::clock::NANOSECONDS_PER_SECOND / freq
}
