//! **The gate every user-space direct memory access (DMA) driver's starter passes before it
//! touches its device** (§86 (whether an NVMe driver can leave the kernel), as ruled 2026-12-09
//! UTC): with no IOMMU confining the device, the driver runs only when a bench run proves it on
//! this board and the owner named it on the kernel command line. A virtio-mmio device needs the
//! owner's word alone (§23 (multi-queue DMA confinement)); `virtual_io::register` asks for it.
//!
//! [`admit`] asks `machine_discovery::unconfined_direct_memory_access::decide`, prints the boot
//! line when the device is not confined, and hands back an [`Admission`], which has no public
//! constructor and which each starter's `Found` requires. It computes confinement from the
//! requester id itself, so a starter cannot call its own device confined. [`record`] keeps the
//! board and the owner's words at boot, beside `trust::record_loader_digests`.
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
//! Considered `dma_gate` (the abbreviation `naming.md` spells out) and `iommu_or_owner` (names the
//! two ways through, not the thing gated).

use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use machine_discovery::unconfined_direct_memory_access::{
    self as rule, Board, Driver, Refusal, Verdict,
};

/// **The bench proofs this kernel holds**: each pair is a driver run on a board with no IOMMU and
/// recorded. Only an entry here lets the owner's word through.
///
/// - The GMAC on the VisionFive 2: a radon network-bench boot ended `LEASED-AND-MEASURED` on
///   2026-11-17 UTC (`designware_ethernet_service::PROVEN_ON_SILICON`).
/// - The SD/MMC host on the VisionFive 2: a radon `storage_bench` boot read and wrote the card
///   through its server on 2026-10-22 UTC, `READ-OK 10960 KiB/s, WRITE-VERIFIED sectors
///   2040..2048 (were zero), restored, EL0 block server served`
///   (`bench/radon-2026-10-22/53-storage-write.log`,
///   `designware_mobile_storage_service::PROVEN_ON_SILICON`).
///
/// No USB, NVMe, e1000e or PWMDAC run has been recorded on a board with no IOMMU, and x86 has no
/// board identity, so those four have no entry. virtio-mmio needs none.
pub(crate) const BENCH_PROVEN_WITHOUT_AN_IOMMU: &[(Board, Driver)] = &[
    (Board::VisionFive2, Driver::DesignwareEthernet),
    (Board::VisionFive2, Driver::DesignwareMobileStorage),
];

/// **The driver this build counts as bench-proven before its run**, `None` in every build but a
/// bench build (§86's first bench run of a driver, ruled 2026-12-10 UTC). The kernel feature
/// `bench_driver_under_test` turns it on, and the build variable `NIFE_BENCH_DRIVER_UNDER_TEST`
/// names the driver by its [`Driver::word`]; a word that names no driver fails the build. It
/// counts on any board a proof can name, and the owner's word is still needed. [`record`] prints
/// `rule::BENCH_BUILD_MARKER` and the word at boot, and every release image builder refuses a
/// kernel that carries it (`xtask`'s `refuse_a_bench_build`).
///
/// Name: provisional, minted 2026-12-10 (UTC) by lane/bench-driver-under-test, for the constant,
/// the feature and the build variable. Considered `UNPROVEN_DRIVER` (the ruling makes it proven in
/// this build, not unproven) and `PROBE_DRIVER` (a probe build is another feature's word).
#[cfg(feature = "bench_driver_under_test")]
const DRIVER_UNDER_TEST: Option<Driver> =
    match rule::driver_named(env!("NIFE_BENCH_DRIVER_UNDER_TEST").as_bytes()) {
        Some(driver) => Some(driver),
        None => panic!("NIFE_BENCH_DRIVER_UNDER_TEST names no driver; use one Driver::word"),
    };
#[cfg(not(feature = "bench_driver_under_test"))]
const DRIVER_UNDER_TEST: Option<Driver> = None;

/// The board, as [`board_code`] spells it; 0 for none, and until [`record`] runs.
static BOARD: AtomicU8 = AtomicU8::new(0);
/// One bit per [`Driver::ALL`] index the owner named on the command line.
static OPTED_IN: AtomicU8 = AtomicU8::new(0);
/// One bit per driver and verdict whose boot line [`admit`] has printed, so a driver started many
/// times (every virtio-mmio device registers through it) says so once.
static PRINTED: AtomicU32 = AtomicU32::new(0);

const fn board_code(board: Option<Board>) -> u8 {
    match board {
        None => 0,
        Some(Board::VisionFive2) => 1,
    }
}

/// **The name of the board [`record`] identified**, or "none"; for a refusal line that says what
/// the gate saw. Only the `storage_bench` boot prints it.
#[cfg(feature = "storage_bench")]
pub(crate) fn recorded_board_name() -> &'static str {
    board_of(BOARD.load(Ordering::Relaxed)).map_or("none", Board::name)
}

const fn board_of(code: u8) -> Option<Board> {
    match code {
        1 => Some(Board::VisionFive2),
        _ => None,
    }
}

/// [`PRINTED`]'s bit for `driver`'s line under `verdict`: three per driver.
fn printed_bit(driver: Driver, verdict: Verdict) -> u32 {
    let i = Driver::ALL.iter().position(|&d| d == driver).unwrap_or(0);
    let v = match verdict {
        Verdict::Confined => 0,
        Verdict::UnconfinedByOwner => 1,
        Verdict::Refused(_) => 2,
    };
    1 << (i * 3 + v)
}

fn bit(driver: Driver) -> u8 {
    let i = Driver::ALL.iter().position(|&d| d == driver).unwrap_or(0);
    1 << i
}

/// **Record the board and the owner's words**, once at boot, from the command line and the device
/// tree root's `model`; `None` for either when the machine has none (x86 has no tree). Takes
/// no lock.
pub(crate) fn record(command_line: Option<&[u8]>, root_model: Option<&[u8]>) {
    let board = root_model.and_then(rule::board_from_root_model);
    BOARD.store(board_code(board), Ordering::Relaxed);
    let line = command_line.unwrap_or(b"");
    let opted = Driver::ALL
        .iter()
        .filter(|&&d| rule::owner_has_opted_in(line, d))
        .fold(0, |bits, &d| bits | bit(d));
    OPTED_IN.store(opted, Ordering::Relaxed);
    // Compiled only into a bench build, so no other kernel holds the marker's bytes, which the
    // release image builders search for.
    #[cfg(feature = "bench_driver_under_test")]
    if let Some(driver) = DRIVER_UNDER_TEST {
        crate::println!(
            "  unconfined: bench build, {}{} counts as bench-proven; no release carries this kernel",
            rule::BENCH_BUILD_MARKER,
            driver.word()
        );
    }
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
    under_test: Option<Driver>,
}

fn facts(driver: Driver, rid: Option<u32>) -> Facts {
    #[cfg(test)]
    if let Some(forced) = *FORCED.lock() {
        return Facts {
            confined_by_iommu: forced.confined_by_iommu,
            board: forced.board,
            owner_opted_in: forced.owner_opted_in,
            proofs: forced.proofs,
            under_test: forced.under_test,
        };
    }
    Facts {
        confined_by_iommu: rid.is_some_and(|rid| {
            crate::iommu::is_active() && crate::iommu::scope_of(rid).is_confining()
        }),
        board: board_of(BOARD.load(Ordering::Relaxed)),
        owner_opted_in: OPTED_IN.load(Ordering::Relaxed) & bit(driver) != 0,
        proofs: BENCH_PROVEN_WITHOUT_AN_IOMMU,
        under_test: DRIVER_UNDER_TEST,
    }
}

/// **May `driver` program its device?** `rid` is the device's requester id, `None` for a platform
/// device no IOMMU fronts. Prints the boot line when the device is not confined, refused or not,
/// and returns the [`Admission`] the starter's `Found` carries, or why not. Takes the IOMMU's
/// scope lookup and no lock of its own; not for interrupt context (it prints).
///
/// # BUGS
///
/// - Only the `Found` field makes a driver pass here; a new DMA driver whose bring-up returns no
///   `Found` with an `admission` skips the gate, and no lint notices.
/// - A virtio-mmio device is admitted or refused at `virtual_io::register`, which keeps no
///   [`Admission`]; a new path that drives one without registering it skips the gate.
pub(crate) fn admit(driver: Driver, rid: Option<u32>) -> Result<Admission, Refusal> {
    let f = facts(driver, rid);
    let proven = rule::is_bench_proven_or_under_test(f.proofs, f.under_test, f.board, driver);
    let verdict = rule::decide(f.confined_by_iommu, proven, f.owner_opted_in);
    if let Some(line) = rule::line(driver, verdict) {
        let once = printed_bit(driver, verdict);
        if PRINTED.fetch_or(once, Ordering::Relaxed) & once == 0 {
            crate::println!("  {line}");
        }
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
    /// A bench build's driver under test; `None` as in every other build.
    pub(crate) under_test: Option<Driver>,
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
/// step under each and asserts the result. The second admits a virtio-mmio device, which needs no
/// proof.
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
            Driver::DesignwareMobileStorage | Driver::VirtualIoMmio => {
                BENCH_PROVEN_WITHOUT_AN_IOMMU
            }
            Driver::PulseWidthModulationAudio => {
                &[(Board::VisionFive2, Driver::PulseWidthModulationAudio)]
            }
        }
    }
    let unconfined = |board, owner_opted_in, proofs| Forced {
        confined_by_iommu: false,
        board,
        owner_opted_in,
        proofs,
        under_test: None,
    };
    [
        (
            unconfined(Some(Board::VisionFive2), false, proofs(driver)),
            Verdict::Refused(Refusal::NoOwnerOptIn),
        ),
        (
            unconfined(None, true, proofs(driver)),
            if driver.needs_bench_proof() {
                Verdict::Refused(Refusal::NoBenchProof)
            } else {
                Verdict::UnconfinedByOwner
            },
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
    /// refused without the owner's word, refused with it on a board with no proof (a virtio-mmio
    /// device, which needs none, is admitted there), admitted unconfined with both. Observes the
    /// gate's recorded decision, which no system call shows.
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

    /// **The kernel's own proof table admits the GMAC and the SD/MMC host on the VisionFive 2, and
    /// virtio-mmio needs none**: with the owner's word for every driver on that board, only those
    /// three run.
    #[test_case]
    fn the_kernels_proofs_admit_only_the_gmac_and_the_sd_mmc_host_on_the_visionfive_2() {
        for driver in Driver::ALL {
            let _held = ForcedFacts::hold(Forced {
                confined_by_iommu: false,
                board: Some(Board::VisionFive2),
                owner_opted_in: true,
                proofs: BENCH_PROVEN_WITHOUT_AN_IOMMU,
                under_test: None,
            });
            let admitted = admit(driver, None).is_ok();
            let want = matches!(
                driver,
                Driver::DesignwareEthernet
                    | Driver::DesignwareMobileStorage
                    | Driver::VirtualIoMmio
            );
            assert_eq!(admitted, want, "{driver:?}");
        }
    }

    /// **A bench build's driver under test runs only on the owner's word and a known board**, for
    /// every driver that needs a proof, with the kernel's own table and the driver named under
    /// test: refused without the owner's word; refused with it on a board no proof can name;
    /// admitted unconfined with both. A different driver under test proves nothing for this one.
    /// Observes the gate's recorded decision, which no system call shows.
    #[test_case]
    fn the_driver_under_test_runs_only_with_the_owners_word_on_a_known_board() {
        for driver in Driver::ALL.into_iter().filter(|d| d.needs_bench_proof()) {
            let forced = |board, owner_opted_in, under_test| Forced {
                confined_by_iommu: false,
                board,
                owner_opted_in,
                proofs: &[],
                under_test,
            };
            let board = Some(Board::VisionFive2);
            let other = Driver::ALL
                .into_iter()
                .find(|&d| d != driver)
                .unwrap_or(driver);
            for (facts, want) in [
                (
                    forced(board, false, Some(driver)),
                    Verdict::Refused(Refusal::NoOwnerOptIn),
                ),
                (
                    forced(None, true, Some(driver)),
                    Verdict::Refused(Refusal::NoBenchProof),
                ),
                (
                    forced(board, true, Some(driver)),
                    Verdict::UnconfinedByOwner,
                ),
                (
                    forced(board, true, Some(other)),
                    Verdict::Refused(Refusal::NoBenchProof),
                ),
            ] {
                let _held = ForcedFacts::hold(facts);
                let got = admit(driver, None);
                assert_eq!(last_decision(), Some((driver, want)), "{driver:?}");
                match want {
                    Verdict::Refused(why) => assert_eq!(got, Err(why), "{driver:?}"),
                    _ => assert!(got.is_ok_and(|a| !a.confined_by_iommu()), "{driver:?}"),
                }
            }
        }
    }

    /// **This build names no driver under test**: the kernel the tests boot is not a bench build,
    /// so its gate is the table alone.
    #[test_case]
    fn the_test_kernel_names_no_driver_under_test() {
        assert_eq!(DRIVER_UNDER_TEST, None);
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
            Some(b"StarFive VisionFive V2\0"),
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
