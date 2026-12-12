//! **Whether a user-space direct memory access (DMA) driver may run on a machine whose IOMMU does
//! not confine its device**, and the line the boot prints when it may not, or when it does.
//!
//! A device that can master the bus, a Non-Volatile Memory Express (NVMe) disk as much as a
//! network controller, reaches every byte of memory unless an IOMMU stands in front of it, so a
//! driver process that programs such a device is as trusted as the kernel. nife refuses that by
//! default (§86 (whether an NVMe driver can leave the kernel), as ruled 2026-12-09 UTC). The
//! driver runs unconfined only when both of two things hold:
//!
//! - a bench proof: someone ran this driver on this board, without an IOMMU, and recorded the run;
//!   the kernel holds the table of such proofs ([`is_bench_proven`] reads it);
//! - the owner's word: the machine's owner put [`OPT_IN_KEY`] on the kernel command line naming
//!   the driver ([`owner_has_opted_in`]). The distribution and the card writer never write it.
//!
//! A virtio-mmio device needs the owner's word alone (§23 (multi-queue DMA confinement), as ruled
//! 2026-11-10 UTC): it exists only on an emulator, so there is no board to prove it on, and the
//! kernel mediates its rings ([`Driver::needs_bench_proof`]).
//!
//! This module is the decision and its text. It reads no hardware; the kernel's gate gathers the
//! three facts (whether the IOMMU confines the device, the board, the command line) and asks
//! [`decide`].
//!
//! # BUGS
//!
//! - The opt-in is a word on the command line, so whoever can write the boot medium can opt in.
//!   On a board that boots from a removable card that is anyone holding the card; the word stops a
//!   distribution or an installer from opting in on the owner's behalf, not an attacker at the
//!   desk.
//! - x86 has no board identity here (the kernel reads no firmware Desktop Management Interface (DMI) table), so no x86 machine can carry a bench
//!   proof, and every DMA driver on an x86 machine with no IOMMU is refused.
//! - nife's own U-Boot boot scripts (`xtask`'s card writer) set `bootargs` to the loader's two
//!   digests alone, so on a VisionFive 2 booted by one of them the owner's word never reaches the
//!   kernel. The owner can opt in today only by typing the boot at the U-Boot prompt, and the
//!   bench boots of the GMAC and the SD/MMC host carry no word.
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
//! Considered `dma_admission` (the abbreviation `naming.md` spells out) and `unconfined_device`
//! (which the kernel's gate module uses, so the two would read as one).

use core::fmt;

/// The command-line word an owner writes to let a driver run with no IOMMU confining its device:
/// `nife.unconfined=<driver>[,<driver>...]`, each `<driver>` one [`Driver::word`]. More than one
/// such word may appear; each adds to the set.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
/// Considered `nife.trust-dma=` (says what the owner accepts, not what the kernel does) and a bare
/// `unconfined-dma` covering every driver (one word would opt in drivers the owner never named).
pub const OPT_IN_KEY: &[u8] = b"nife.unconfined=";

/// A user-space driver that programs a bus-mastering device.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Driver {
    /// The server of the xHCI Universal Serial Bus (USB) host controller.
    UsbHost,
    /// The JH7110's Synopsys `DesignWare` Ethernet media access controller (MAC), which `StarFive`
    /// calls the gigabit MAC (GMAC).
    DesignwareEthernet,
    /// An Intel e1000e network interface controller (NIC).
    E1000e,
    /// An NVMe controller.
    NonVolatileMemoryExpress,
    /// The JH7110's Synopsys `DesignWare` SD/MMC host, whose internal DMA controller the server
    /// can point anywhere.
    DesignwareMobileStorage,
    /// Any driver of a virtio device on the virtio-mmio bus, which no IOMMU fronts. The kernel
    /// mediates its rings through the shadow-ring validator, which §86 does not count as
    /// confinement.
    VirtualIoMmio,
    /// The JH7110's pulse-width-modulation audio converter (PWMDAC), fed by the chip's Synopsys
    /// `DesignWare` DMA engine, which the driver points at its ring.
    ///
    /// Name: provisional, minted 2026-12-10 (UTC) by milestone/1172-pwmdac-audio-out. Considered
    /// `DesignwareAxiDirectMemoryAccess` (names the engine, which other drivers will share, not
    /// this driver) and `Jh7110AudioOutput` (the crate's name, which says nothing of the device).
    PulseWidthModulationAudio,
}

impl Driver {
    /// Every driver the gate knows.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
    pub const ALL: [Self; 7] = [
        Self::UsbHost,
        Self::DesignwareEthernet,
        Self::E1000e,
        Self::NonVolatileMemoryExpress,
        Self::DesignwareMobileStorage,
        Self::VirtualIoMmio,
        Self::PulseWidthModulationAudio,
    ];

    /// **Whether the owner's word lets this driver run only on a board a bench run proves it on.**
    /// True for every driver but [`Driver::VirtualIoMmio`], which §23 (multi-queue DMA
    /// confinement) runs on the owner's word alone: virtio-mmio exists only on an emulator, which
    /// is no board.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
    pub const fn needs_bench_proof(self) -> bool {
        !matches!(self, Self::VirtualIoMmio)
    }

    /// How the owner names this driver after [`OPT_IN_KEY`].
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
    pub const fn word(self) -> &'static str {
        match self {
            Self::UsbHost => "usb_host",
            Self::DesignwareEthernet => "designware_ethernet",
            Self::E1000e => "e1000e",
            Self::NonVolatileMemoryExpress => "non_volatile_memory_express",
            Self::DesignwareMobileStorage => "designware_mobile_storage",
            Self::VirtualIoMmio => "virtual_io_mmio",
            Self::PulseWidthModulationAudio => "pulse_width_modulation_audio",
        }
    }

    /// The boot log's subsystem column for this driver's line.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
    pub const fn subsystem(self) -> &'static str {
        match self {
            Self::UsbHost => "usb",
            Self::DesignwareEthernet | Self::E1000e => "network",
            Self::NonVolatileMemoryExpress | Self::DesignwareMobileStorage => "disk",
            Self::VirtualIoMmio => "virtio",
            Self::PulseWidthModulationAudio => "audio",
        }
    }

    /// The device, as the boot log's sentence names it.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
    pub const fn device(self) -> &'static str {
        match self {
            Self::UsbHost => "the USB host controller",
            Self::DesignwareEthernet => "the GMAC",
            Self::E1000e => "the e1000e",
            Self::NonVolatileMemoryExpress => "the NVMe controller",
            Self::DesignwareMobileStorage => "the SD/MMC host",
            Self::VirtualIoMmio => "the virtio-mmio device",
            Self::PulseWidthModulationAudio => "the PWMDAC's DMA engine",
        }
    }
}

/// A board a bench proof can name. Only boards a proof names are listed.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Board {
    /// `StarFive`'s `VisionFive` 2 as radon is: a JH7110 with no IOMMU.
    VisionFive2,
}

/// The root `model` strings that name each [`Board`]. Only a string read off a board a bench run
/// was made on is here: radon's U-Boot passes `StarFive VisionFive V2` (dumped 2026-08-21 UTC),
/// and that tree's root `compatible` is the bare chip string `starfive,jh7110`, which every JH7110
/// board carries and which therefore names no board (ruled 2026-12-10 UTC). The revision is not
/// in that tree, so whether a 1.2A reports the same model is not known; the vendor and mainline
/// `compatible` strings that carry a revision were transcribed from source, never read off a
/// board, and are not trusted here.
const BOARD_MODELS: [(&[u8], Board); 1] = [(b"StarFive VisionFive V2", Board::VisionFive2)];

/// **Which board this is**, from the device tree root's `model`, one NUL-terminated string. `None`
/// for a board no entry names, which is every board no proof can name. The root `compatible` is
/// not read: a chip string names a chip, and a proof names a board.
///
/// Name: provisional, minted 2026-12-10 (UTC) by lane/visionfive2-identify-by-model, replacing
/// `board_from_root_compatible`. Considered keeping that name (it would no longer say what is read).
pub fn board_from_root_model(model: &[u8]) -> Option<Board> {
    let model = model.split(|&b| b == 0).next().unwrap_or(model);
    BOARD_MODELS
        .iter()
        .find(|(m, _)| *m == model)
        .map(|&(_, b)| b)
}

impl Board {
    /// The board as the boot log names it.
    ///
    /// Name: provisional, minted 2026-12-10 (UTC) by lane/visionfive2-identify-by-model.
    pub const fn name(self) -> &'static str {
        match self {
            Self::VisionFive2 => "the VisionFive 2",
        }
    }
}

/// **Whether the owner's command line names `driver`** after an [`OPT_IN_KEY`] word. Words are
/// separated by ASCII whitespace; a value is a comma-separated list, and only a whole entry
/// matches, so `e1000e_extra` does not opt in `e1000e`.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
pub fn owner_has_opted_in(command_line: &[u8], driver: Driver) -> bool {
    command_line
        .split(|b| b.is_ascii_whitespace())
        .filter_map(|word| word.strip_prefix(OPT_IN_KEY))
        .flat_map(|value| value.split(|&b| b == b','))
        .any(|entry| entry == driver.word().as_bytes())
}

/// **Whether `proofs` holds a bench run of `driver` on `board`.** No board, no proof.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
pub fn is_bench_proven(proofs: &[(Board, Driver)], board: Option<Board>, driver: Driver) -> bool {
    board.is_some_and(|board| proofs.contains(&(board, driver)))
}

/// **Whether the proof half of the rule holds for `driver`**: [`decide`]'s `bench_proven`. A
/// driver that [needs no proof](Driver::needs_bench_proof) holds it on every machine; every other
/// driver holds it only where [`is_bench_proven`] does.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
pub fn bench_proof_holds(proofs: &[(Board, Driver)], board: Option<Board>, driver: Driver) -> bool {
    !driver.needs_bench_proof() || is_bench_proven(proofs, board, driver)
}

/// **The driver `word` names**, spelled as [`Driver::word`] spells it, or `None` for a word that
/// names none. A `const fn`, so a bench build names its driver under test at compile time and a
/// misspelled name fails the build rather than the boot.
///
/// Name: provisional, minted 2026-12-10 (UTC) by lane/bench-driver-under-test. Considered
/// `Driver::from_word` (reads as a conversion that cannot fail).
pub const fn driver_named(word: &[u8]) -> Option<Driver> {
    // Slice patterns, not index counters: a const fn has no iterators, and a loop that steps
    // an index hangs under a mutated step instead of failing a test.
    let mut rest: &[Driver] = &Driver::ALL;
    while let [driver, tail @ ..] = rest {
        if are_equal_bytes(driver.word().as_bytes(), word) {
            return Some(*driver);
        }
        rest = tail;
    }
    None
}

/// Whether two byte strings are equal, in a const fn.
///
/// Name: provisional, minted 2026-12-10 (UTC) by lane/bench-driver-under-test.
const fn are_equal_bytes(mut left: &[u8], mut right: &[u8]) -> bool {
    loop {
        match (left, right) {
            ([], []) => return true,
            ([a, left_tail @ ..], [b, right_tail @ ..]) if *a == *b => {
                left = left_tail;
                right = right_tail;
            }
            _ => return false,
        }
    }
}

/// **The text every bench build's kernel carries, followed by the driver under test's word**
/// (§86's first bench run of a driver, ruled 2026-12-10 UTC). A bench build counts one named
/// driver as bench-proven before its run; a release or distribution image must never carry that
/// build, so every tool that makes one refuses a kernel holding this text
/// ([`carries_bench_build_marker`]). The kernel prints it at boot, which keeps it in the binary.
///
/// Name: provisional, minted 2026-12-10 (UTC) by lane/bench-driver-under-test.
pub const BENCH_BUILD_MARKER: &str = "nife.bench-driver-under-test=";

/// **Whether `image` holds [`BENCH_BUILD_MARKER`]**: the check a release build runs on its kernel.
///
/// Name: provisional, minted 2026-12-10 (UTC) by lane/bench-driver-under-test.
pub fn carries_bench_build_marker(image: &[u8]) -> bool {
    image
        .windows(BENCH_BUILD_MARKER.len())
        .any(|w| w == BENCH_BUILD_MARKER.as_bytes())
}

/// **The proof half of the rule in a build that may name a driver under test**: [`bench_proof_holds`],
/// and also true for `under_test` on any board a proof can name. `under_test` is `None` in every
/// build but a bench build. The owner's word is still [`decide`]'s to check.
///
/// Name: provisional, minted 2026-12-10 (UTC) by lane/bench-driver-under-test. Considered
/// `bench_proof_holds_in_build` (not the shape of a question).
pub fn is_bench_proven_or_under_test(
    proofs: &[(Board, Driver)],
    under_test: Option<Driver>,
    board: Option<Board>,
    driver: Driver,
) -> bool {
    bench_proof_holds(proofs, board, driver) || (board.is_some() && under_test == Some(driver))
}

/// What the gate decided for one device.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The IOMMU confines the device: the driver runs, and nothing is trusted.
    Confined,
    /// No IOMMU confines the device, a bench run proves the driver on this board, and the owner
    /// opted in: the driver runs, trusted, and the boot says so.
    UnconfinedByOwner,
    /// No IOMMU confines the device, and the driver does not run.
    Refused(Refusal),
}

/// Why an unconfined driver was refused.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The owner did not name the driver on the command line. Checked first, because it is the
    /// one the owner can change.
    NoOwnerOptIn,
    /// The owner did, and no bench run proves this driver on this board.
    NoBenchProof,
}

/// **The decision.** An unconfined driver runs only when both the bench proof and the owner's
/// word hold; a confined one always runs.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
pub const fn decide(confined: bool, bench_proven: bool, owner_opted_in: bool) -> Verdict {
    if confined {
        Verdict::Confined
    } else if !owner_opted_in {
        Verdict::Refused(Refusal::NoOwnerOptIn)
    } else if !bench_proven {
        Verdict::Refused(Refusal::NoBenchProof)
    } else {
        Verdict::UnconfinedByOwner
    }
}

/// **The boot log's line for `verdict`**, or `None` for [`Verdict::Confined`], which the driver's
/// own line already reports.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
pub const fn line(driver: Driver, verdict: Verdict) -> Option<Line> {
    match verdict {
        Verdict::Confined => None,
        _ => Some(Line { driver, verdict }),
    }
}

/// One boot log line, written through [`fmt::Display`] so the kernel needs no buffer for it.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    driver: Driver,
    verdict: Verdict,
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let d = self.driver;
        let key = core::str::from_utf8(OPT_IN_KEY).unwrap_or("");
        match self.verdict {
            Verdict::Confined => write!(f, "{}: confined by the IOMMU", d.subsystem()),
            Verdict::Refused(Refusal::NoOwnerOptIn) => write!(
                f,
                "{}: REFUSED, no IOMMU confines {}; the owner may opt in ({key}{})",
                d.subsystem(),
                d.device(),
                d.word(),
            ),
            Verdict::Refused(Refusal::NoBenchProof) => write!(
                f,
                "{}: REFUSED, no IOMMU confines {} and no bench run proves it on this board, \
                 so the owner's opt-in is not enough",
                d.subsystem(),
                d.device(),
            ),
            Verdict::UnconfinedByOwner => write!(
                f,
                "{}: UNCONFINED, no IOMMU confines {}; it runs because the owner opted in, \
                 and its DMA can reach all of memory",
                d.subsystem(),
                d.device(),
            ),
        }
    }
}

/// Machine-checked proof that the decision admits an unconfined driver on both facts and never on
/// one. Nothing in the types ties [`Verdict::UnconfinedByOwner`] to the two inputs, and a reorder
/// of [`decide`]'s branches is a one-line edit that lets a driver run trusted on the owner's word
/// alone.
///
/// Names: provisional, minted 2026-12-09 (UTC) by lane/dma-drivers-refused-without-iommu.
#[cfg(kani)]
mod verification {
    use super::*;

    /// **An unconfined driver is admitted only with both the bench proof and the owner's word.**
    /// Falsification: replayable `crates/machine_discovery/falsifications/unconfined_direct_memory_access.verification.an_unconfined_driver_is_admitted_only_with_both_the_proof_and_the_owners_word.patch`
    #[kani::proof]
    fn an_unconfined_driver_is_admitted_only_with_both_the_proof_and_the_owners_word() {
        let confined: bool = kani::any();
        let proven: bool = kani::any();
        let opted: bool = kani::any();
        let verdict = decide(confined, proven, opted);
        assert_eq!(verdict == Verdict::Confined, confined);
        if verdict == Verdict::UnconfinedByOwner {
            assert!(proven && opted && !confined);
        }
        if !confined {
            assert!(matches!(verdict, Verdict::Refused(_)) || (proven && opted));
        }
        kani::cover!(
            verdict == Verdict::UnconfinedByOwner,
            "an unconfined run is reachable"
        );
    }
}
