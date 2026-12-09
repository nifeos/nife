//! **The gate every user-space DMA driver's starter passes before it touches its device** (§86 (whether an NVMe driver can leave the kernel), as
//! ruled 2026-12-09 UTC): with no IOMMU confining the device, the driver runs only when a bench
//! run proves it on this board and the owner named it on the kernel command line.
//!
//! [`admit`] gathers the three facts and asks
//! `machine_discovery::unconfined_direct_memory_access::decide`, prints the boot line when the
//! device is not confined, and hands back an [`Admission`] the starter's bring-up carries. The
//! xHCI, NVMe, e1000e and GMAC bring-ups each return a `Found` with a required `admission` field,
//! and [`Admission`] has no public constructor, so none of them can be built without passing here.
//!
//! The gate computes confinement itself, from the device's requester id ([`admit`]'s `rid`):
//! a starter cannot report its own device confined. A platform device with no requester id (the
//! GMAC) passes `None`, which no IOMMU confines.
//!
//! The board and the owner's words are recorded once at boot, by the front end that reads the
//! command line ([`record`]), beside `trust::record_loader_digests`.
//!
//! # BUGS
//!
//! - The `Found` field is the only thing that makes a fifth driver pass here. A new DMA driver
//!   whose bring-up returns no `Found`, or whose `Found` has no `admission` field, skips the gate,
//!   and no lint notices.
//! - The SD/MMC host's server (`designware_mobile_storage_service`) holds a register page that can
//!   point the controller's internal DMA, on a SoC with no IOMMU, and does not pass here. The
//!   ruling named four drivers; whether it is a fifth is open.
//! - virtio-mmio devices do not pass here: the kernel mediates their rings through the shadow-ring
//!   validator, and no user-space driver programs their DMA addresses.
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
//! Considered `dma_gate` (the abbreviation `naming.md` spells out) and `iommu_or_owner` (names the
//! two ways through, not the thing gated).

use core::sync::atomic::{AtomicU8, Ordering};

use machine_discovery::unconfined_direct_memory_access::{
    self as rule, Board, Driver, Refusal, Verdict,
};

/// **The bench proofs this kernel holds**: each pair is a driver run on a board with no IOMMU and
/// recorded. Only an entry here lets the owner's word through.
///
/// - The GMAC on the VisionFive 2: a radon network-bench boot ended `LEASED-AND-MEASURED` on
///   2026-11-17 UTC (`designware_ethernet_service::PROVEN_ON_SILICON`).
///
/// No USB, NVMe or e1000e run has been made on a board with no IOMMU, and x86 has no board
/// identity, so those three have no entry.
pub(crate) const BENCH_PROVEN_WITHOUT_AN_IOMMU: &[(Board, Driver)] =
    &[(Board::VisionFive2, Driver::DesignwareEthernet)];

/// The board, as [`board_code`] spells it; 0 for none, and until [`record`] runs.
static BOARD: AtomicU8 = AtomicU8::new(0);
/// One bit per [`Driver::ALL`] index the owner named on the command line.
static OPTED_IN: AtomicU8 = AtomicU8::new(0);

const fn board_code(board: Option<Board>) -> u8 {
    match board {
        None => 0,
        Some(Board::VisionFive2) => 1,
    }
}

const fn board_of(code: u8) -> Option<Board> {
    match code {
        1 => Some(Board::VisionFive2),
        _ => None,
    }
}

fn bit(driver: Driver) -> u8 {
    let i = Driver::ALL.iter().position(|&d| d == driver).unwrap_or(0);
    1 << i
}

/// **Record the board and the owner's words**, once at boot, from the command line and the device
/// tree root's `compatible`; `None` for either when the machine has none (x86 has no tree). Takes
/// no lock.
pub(crate) fn record(command_line: Option<&[u8]>, root_compatible: Option<&[u8]>) {
    let board = root_compatible.and_then(rule::board_from_root_compatible);
    BOARD.store(board_code(board), Ordering::Relaxed);
    let line = command_line.unwrap_or(b"");
    let opted = Driver::ALL
        .iter()
        .filter(|&&d| rule::owner_opted_in(line, d))
        .fold(0, |bits, &d| bits | bit(d));
    OPTED_IN.store(opted, Ordering::Relaxed);
}

/// **Proof that the gate let a driver at its device**, and how. Only [`admit`] makes one.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admission {
    verdict: Verdict,
}

impl Admission {
    /// Whether the IOMMU confines the device. `false` means the owner opted in on a proven board,
    /// and the driver is trusted with all of memory.
    pub(crate) fn confined_by_iommu(&self) -> bool {
        self.verdict == Verdict::Confined
    }
}

/// The three facts [`admit`] decides on.
#[derive(Debug, Clone, Copy)]
struct Facts {
    confined_by_iommu: bool,
    board: Option<Board>,
    owner_opted_in: bool,
    proofs: &'static [(Board, Driver)],
}

fn facts(driver: Driver, rid: Option<u32>) -> Facts {
    #[cfg(test)]
    if let Some(forced) = *FORCED.lock() {
        return Facts {
            confined_by_iommu: forced.confined_by_iommu,
            board: forced.board,
            owner_opted_in: forced.owner_opted_in,
            proofs: forced.proofs,
        };
    }
    Facts {
        confined_by_iommu: rid.is_some_and(|rid| {
            crate::iommu::is_active() && crate::iommu::scope_of(rid).is_confining()
        }),
        board: board_of(BOARD.load(Ordering::Relaxed)),
        owner_opted_in: OPTED_IN.load(Ordering::Relaxed) & bit(driver) != 0,
        proofs: BENCH_PROVEN_WITHOUT_AN_IOMMU,
    }
}

/// **May `driver` program its device?** `rid` is the device's requester id, `None` for a platform
/// device no IOMMU fronts. Prints the boot line when the device is not confined, refused or not,
/// and returns the [`Admission`] the starter's `Found` carries, or why not. Takes the IOMMU's
/// scope lookup and no lock of its own; not for interrupt context (it prints).
pub(crate) fn admit(driver: Driver, rid: Option<u32>) -> Result<Admission, Refusal> {
    let f = facts(driver, rid);
    let proven = rule::bench_proven(f.proofs, f.board, driver);
    let verdict = rule::decide(f.confined_by_iommu, proven, f.owner_opted_in);
    if let Some(line) = rule::line(driver, verdict) {
        crate::println!("  {line}");
    }
    #[cfg(test)]
    {
        *LAST.lock() = Some((driver, verdict));
    }
    match verdict {
        Verdict::Refused(why) => Err(why),
        _ => Ok(Admission { verdict }),
    }
}

/// The facts a test puts in place of the machine's, so each case runs on a QEMU machine that has an
/// IOMMU and no board: the real IOMMU still confines the device underneath.
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Forced {
    pub(crate) confined_by_iommu: bool,
    pub(crate) board: Option<Board>,
    pub(crate) owner_opted_in: bool,
    pub(crate) proofs: &'static [(Board, Driver)],
}

#[cfg(test)]
static FORCED: crate::sync::InterruptSafeMutualExclusionLock<Option<Forced>> =
    crate::sync::InterruptSafeMutualExclusionLock::new(crate::sync::rank::RAM, None);

/// The last decision [`admit`] made, so a test can see the line it printed.
#[cfg(test)]
static LAST: crate::sync::InterruptSafeMutualExclusionLock<Option<(Driver, Verdict)>> =
    crate::sync::InterruptSafeMutualExclusionLock::new(crate::sync::rank::RAM, None);

/// Holds [`Forced`] facts in place until dropped.
#[cfg(test)]
pub(crate) struct ForcedFacts(());

#[cfg(test)]
impl ForcedFacts {
    pub(crate) fn hold(forced: Forced) -> Self {
        *FORCED.lock() = Some(forced);
        *LAST.lock() = None;
        Self(())
    }
}

#[cfg(test)]
impl Drop for ForcedFacts {
    fn drop(&mut self) {
        *FORCED.lock() = None;
    }
}

/// The last decision [`admit`] made under a [`ForcedFacts`].
#[cfg(test)]
pub(crate) fn last_decision() -> Option<(Driver, Verdict)> {
    *LAST.lock()
}

/// The three cases every starter's test runs, in order: no IOMMU and no owner's word; the word and
/// no proof for this board; the word and a proof. Each starter's test runs its own bring-up's gate
/// step under each and asserts the result.
#[cfg(test)]
pub(crate) fn three_cases(driver: Driver) -> [(Forced, Verdict); 3] {
    // A proof table naming this driver, so the third case runs for drivers the kernel holds no
    // proof for.
    const fn proofs(driver: Driver) -> &'static [(Board, Driver)] {
        match driver {
            Driver::UsbHost => &[(Board::VisionFive2, Driver::UsbHost)],
            Driver::DesignwareEthernet => BENCH_PROVEN_WITHOUT_AN_IOMMU,
            Driver::E1000e => &[(Board::VisionFive2, Driver::E1000e)],
            Driver::NonVolatileMemoryExpress => {
                &[(Board::VisionFive2, Driver::NonVolatileMemoryExpress)]
            }
        }
    }
    let unconfined = |board, owner_opted_in, proofs| Forced {
        confined_by_iommu: false,
        board,
        owner_opted_in,
        proofs,
    };
    [
        (
            unconfined(Some(Board::VisionFive2), false, proofs(driver)),
            Verdict::Refused(Refusal::NoOwnerOptIn),
        ),
        (
            unconfined(None, true, proofs(driver)),
            Verdict::Refused(Refusal::NoBenchProof),
        ),
        (
            unconfined(Some(Board::VisionFive2), true, proofs(driver)),
            Verdict::UnconfinedByOwner,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The gate decides on the facts it was given and logs what it decided**, for every driver:
    /// refused without the owner's word, refused with it on a board with no proof, admitted
    /// unconfined with both. Observes the gate's recorded decision, which no system call shows.
    #[test_case]
    fn every_driver_is_refused_without_both_and_admitted_with_both() {
        for driver in Driver::ALL {
            for (forced, want) in three_cases(driver) {
                let _held = ForcedFacts::hold(forced);
                let got = admit(driver, None);
                assert_eq!(last_decision(), Some((driver, want)), "{driver:?}");
                match want {
                    Verdict::Refused(why) => assert_eq!(got, Err(why), "{driver:?}"),
                    _ => assert!(got.is_ok_and(|a| !a.confined_by_iommu()), "{driver:?}"),
                }
            }
        }
    }

    /// **The kernel's own proof table admits the GMAC on the VisionFive 2 and nothing else**: with
    /// the owner's word for every driver on that board, only the GMAC runs.
    #[test_case]
    fn the_kernels_proofs_admit_only_the_gmac_on_the_visionfive_2() {
        for driver in Driver::ALL {
            let _held = ForcedFacts::hold(Forced {
                confined_by_iommu: false,
                board: Some(Board::VisionFive2),
                owner_opted_in: true,
                proofs: BENCH_PROVEN_WITHOUT_AN_IOMMU,
            });
            let admitted = admit(driver, None).is_ok();
            assert_eq!(admitted, driver == Driver::DesignwareEthernet, "{driver:?}");
        }
    }

    /// **The recorded words and board come back as the gate reads them**: the owner's list sets
    /// exactly its drivers' bits, and the VisionFive 2's root string names the board.
    #[test_case]
    fn the_boot_record_holds_the_owners_words_and_the_board() {
        let (board, opted) = (
            BOARD.load(Ordering::Relaxed),
            OPTED_IN.load(Ordering::Relaxed),
        );
        record(
            Some(b"nife.base=00 nife.unconfined=e1000e,usb_host"),
            Some(b"starfive,visionfive-v2\0starfive,jh7110\0"),
        );
        assert_eq!(
            board_of(BOARD.load(Ordering::Relaxed)),
            Some(Board::VisionFive2)
        );
        assert_eq!(
            OPTED_IN.load(Ordering::Relaxed),
            bit(Driver::E1000e) | bit(Driver::UsbHost)
        );
        BOARD.store(board, Ordering::Relaxed);
        OPTED_IN.store(opted, Ordering::Relaxed);
    }
}
