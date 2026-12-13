//! **The session ledger page: one page of a session's memory figures, written by the spawn service
//! and read by `free` and `slabtop`.**
//!
//! A session (the boot shell, or an isolated `swish -c` child) owns one region its jobs are carved
//! from. The spawn service asks it for its [`moho_abi::usage`] records and writes the answers into
//! one frame before each job that carries the page is built. A program that holds the page maps it
//! read-only at [`PAGE_VIRTUAL_ADDRESS`] and reads it with [`read_mapped`].
//!
//! **Fork 9a, ruled D on 2026-12-13 (UTC)** (nifeos/nife#4824): the page is a read-only memory
//! capability that travels through nife's own spawn protocol, with no published `moho_abi` slot
//! number. A program holds it only if its spawner passes it, by a pass list and never a drop list,
//! as the `swish -c` ruling B of 2026-12-12 does for services. It replaces the `moho_abi` view of
//! the shell's budget (fork 7, ruled C on 2026-12-12 (UTC)).
//!
//! **Who writes it:** the spawn service alone (`crates/system_initializer`). **Who reads it:** `free`
//! and `slabtop`. A shell holds its own session's page at [`SHELL_SLOT`] (the boot shell) or
//! `SHELL_CHILD_SLOTS.ledger` (an isolated child); a job finds the page its shell passed at [`SLOT`].
//! The layout is [`WORDS`] words, little-endian: the [`MAGIC`], the [`VERSION`], then one figure per
//! word in the order of [`word`], in pages (objects for [`word::RENDEZVOUS`]).
//!
//! **A numbered, versioned interface (ruled B′, 2026-12-13 (UTC)).** basalt is built from packages,
//! so the spawn service, `free` and `slabtop` can be updated apart, and the page is an interface
//! between them. It is interface [`INTERFACE_ID`] in the `Interface ids` table of milestone 0956
//! (the linked interfaces carry checkable versions); `free` and `slabtop` declare the minimum
//! [`VERSION`] they need and the loader checks it before they run (nifeos/nife#4625).
//!
//! # How the layout changes
//!
//! - A new figure takes the next word after [`word::RENDEZVOUS`] and raises [`VERSION_ADDITIONS`].
//! - Within one breaking part, no word moves, goes, or changes meaning.
//! - Any such change raises [`VERSION_BREAKING`], sets [`VERSION_ADDITIONS`] to 0 and re-mints
//!   [`MAGIC`] with the new breaking part as its last digit, all in one change.
//! - Before the first release, a break is allowed (ruled 2026-12-09).
//!
//! # BUGS
//!
//! The loader judges the `INTERFACES` note on the image path only; a program the spawn path takes
//! from the boot archive is not judged (milestone 0956's first BUGS entry, unchanged here).
//!
//! Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page, as is the number.

use core::sync::atomic::{AtomicU64, Ordering};

use memory_address_kinds::VirtualCpuAddress;
use moho_abi::interfaces_note::InterfaceVersion;
use moho_abi::usage;

/// **Where a program finds the page's capability in its own table**, `READ` alone.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub const SLOT: u64 = 19;

// A program's table is built from `moho_abi::grant`'s named slots; the page must not land on one.
// The `std` layout's slots are checked in `tests`, because this crate does not link its contract.
const _: () = {
    use moho_abi::grant::{
        CATALOG_SLOT, DIAGNOSTICS_SLOT, DOMAIN_SLOT, ENTROPY_SLOT, INDEX_SOURCES_SLOT,
        INSTALLER_REPLY_SLOT, INSTALLER_SLOT, MACHINE_SLOT, NETWORK_SLOT,
        POWER_MANAGEMENT_CHIP_ROUTE_SLOT, REBOOT_SLOT, SHELL_CONFIGURATION_SLOT, SYNC_SLOT,
    };
    let taken = [
        CATALOG_SLOT,
        DIAGNOSTICS_SLOT,
        DOMAIN_SLOT,
        ENTROPY_SLOT,
        INDEX_SOURCES_SLOT,
        INSTALLER_REPLY_SLOT,
        INSTALLER_SLOT,
        MACHINE_SLOT,
        NETWORK_SLOT,
        POWER_MANAGEMENT_CHIP_ROUTE_SLOT,
        REBOOT_SLOT,
        SHELL_CONFIGURATION_SLOT,
        SYNC_SLOT,
    ];
    let mut i = 0;
    while i < taken.len() {
        assert!(taken[i] != SLOT, "the ledger page's slot is a grant slot");
        i += 1;
    }
};

/// **Where the boot shell holds its own session's page**, `READ | GRANT`, so it can delegate the
/// page to a job on its pass list and not write it. A named slot probed at `_start`, for
/// [`crate::spawn_protocol::RUN_UNVOUCHED_SLOT`]'s reasons.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub const SHELL_SLOT: u64 = 29;

const _: () = assert!(crate::spawn_protocol::SHELL_GPU_SLOT + 6 < SHELL_SLOT);
const _: () = assert!(SHELL_SLOT < crate::spawn_protocol::RUN_UNVOUCHED_SLOT);

/// **Where a program that holds the page finds it, read-only.** A pair page on the address-space
/// map, the page just below the machine statistics page. The page above it is
/// `FS_CLIENT_PAGE_VA`, which a child with a directory grant maps.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page. An address is
/// `_VIRTUAL_ADDRESS` in every location.
pub const PAGE_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(VirtualCpuAddress::new(0x005F_E000))
    .start()
    .get();

const _: () = assert!(
    PAGE_VIRTUAL_ADDRESS.is_multiple_of(4096),
    "a mapping starts on a page boundary"
);

/// The page's magic: the first eight bytes, read as one little-endian word.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub const MAGIC: [u8; 8] = *b"LEDGERP1";

/// **The interface's number** in the `Interface ids` table of milestone 0956.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub const INTERFACE_ID: u64 = 29;

/// The breaking part of the layout version: a reader built against it reads no other.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub const VERSION_BREAKING: u16 = 1;

/// The additions part: how many figures were appended after [`word::RENDEZVOUS`].
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub const VERSION_ADDITIONS: u16 = 0;

/// The layout version, breaking part in the high half, as `moho_abi` forms its own. Word 1 of the
/// page holds it as `u64::from(VERSION)`.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub const VERSION: u32 = (VERSION_BREAKING as u32) << 16 | VERSION_ADDITIONS as u32;

/// Words in the page's content. The rest of the frame is zero.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub const WORDS: usize = 8;

/// **Word indices into the page.**
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub mod word {
    /// [`MAGIC`](super::MAGIC), as a little-endian word.
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    pub const MAGIC: usize = 0;
    /// [`VERSION`](super::VERSION).
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    pub const VERSION: usize = 1;
    /// The session's ceiling in pages (`moho_abi::usage::SIZE_PAGES`).
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    pub const SIZE_PAGES: usize = 2;
    /// Pages the session has charged (`moho_abi::usage::COMMITTED`).
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    pub const COMMITTED: usize = 3;
    /// Frames the session holds (`moho_abi::usage::FRAMES`).
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    pub const FRAMES: usize = 4;
    /// Threads in the session (`moho_abi::usage::THREADS`).
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    pub const THREADS: usize = 5;
    /// Address spaces in the session (`moho_abi::usage::ADDRESS_SPACES`).
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    pub const ADDRESS_SPACES: usize = 6;
    /// Rendezvous objects in the session (`moho_abi::usage::RENDEZVOUS`).
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    pub const RENDEZVOUS: usize = 7;
}

const _: () = assert!(word::RENDEZVOUS + 1 == WORDS);
const _: () = assert!(
    WORDS * 8 <= 4096,
    "the page must fit the frame it is mapped as"
);

/// **Why a page was refused.**
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LedgerRefusal {
    /// The magic is not [`MAGIC`], or fewer than [`WORDS`] words were given: nothing wrote here.
    UnknownMagic,
    /// The version word does not fit in 32 bits, or the page's version cannot serve this build's
    /// [`VERSION`]: another breaking part, or fewer additions than this build reads. Words past
    /// [`WORDS`] are a newer writer's additions and are never read.
    UnknownVersion,
}

/// **One reading of the page**: the session's figures, as the spawn service last wrote them.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ledger {
    ceiling_pages: u64,
    charged_pages: u64,
    frames: u64,
    threads: u64,
    address_spaces: u64,
    rendezvous: u64,
}

impl Ledger {
    /// Ask each record of the session's region and build the figures, or give `None` when any
    /// answer is negative (the region refused). `ask` takes a `moho_abi::usage` record number.
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    #[must_use]
    pub fn from_usage(ask: impl Fn(u64) -> i64) -> Option<Ledger> {
        let get = |record: u64| u64::try_from(ask(record)).ok();
        Some(Ledger {
            ceiling_pages: get(usage::SIZE_PAGES)?,
            charged_pages: get(usage::COMMITTED)?,
            frames: get(usage::FRAMES)?,
            threads: get(usage::THREADS)?,
            address_spaces: get(usage::ADDRESS_SPACES)?,
            rendezvous: get(usage::RENDEZVOUS)?,
        })
    }

    /// The session's ceiling, in pages.
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    #[must_use]
    pub fn ceiling_pages(&self) -> u64 {
        self.ceiling_pages
    }

    /// Pages the session has charged against its ceiling.
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    #[must_use]
    pub fn charged_pages(&self) -> u64 {
        self.charged_pages
    }

    /// Frames the session holds.
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    #[must_use]
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Threads in the session.
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    #[must_use]
    pub fn threads(&self) -> u64 {
        self.threads
    }

    /// Address spaces in the session.
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    #[must_use]
    pub fn address_spaces(&self) -> u64 {
        self.address_spaces
    }

    /// Rendezvous objects in the session.
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    #[must_use]
    pub fn rendezvous(&self) -> u64 {
        self.rendezvous
    }

    /// Write the figures into `page`, the spawn service's own view of the frame.
    ///
    /// # Panics
    ///
    /// When `page` holds fewer than [`WORDS`] words.
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    pub fn write(&self, page: &mut [u64]) {
        page[word::MAGIC] = u64::from_le_bytes(MAGIC);
        page[word::VERSION] = u64::from(VERSION);
        page[word::SIZE_PAGES] = self.ceiling_pages;
        page[word::COMMITTED] = self.charged_pages;
        page[word::FRAMES] = self.frames;
        page[word::THREADS] = self.threads;
        page[word::ADDRESS_SPACES] = self.address_spaces;
        page[word::RENDEZVOUS] = self.rendezvous;
    }

    /// Decode a page's words.
    ///
    /// # Errors
    ///
    /// [`LedgerRefusal::UnknownMagic`] when the magic is wrong or `words` is short;
    /// [`LedgerRefusal::UnknownVersion`] when the version word cannot serve [`VERSION`].
    ///
    /// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
    pub fn read(words: &[u64]) -> Result<Ledger, LedgerRefusal> {
        if words.len() < WORDS || words[word::MAGIC] != u64::from_le_bytes(MAGIC) {
            return Err(LedgerRefusal::UnknownMagic);
        }
        let Ok(word) = u32::try_from(words[word::VERSION]) else {
            return Err(LedgerRefusal::UnknownVersion);
        };
        let built = InterfaceVersion::from_word(VERSION);
        if !built.is_served_by(InterfaceVersion::from_word(word)) {
            return Err(LedgerRefusal::UnknownVersion);
        }
        Ok(Ledger {
            ceiling_pages: words[word::SIZE_PAGES],
            charged_pages: words[word::COMMITTED],
            frames: words[word::FRAMES],
            threads: words[word::THREADS],
            address_spaces: words[word::ADDRESS_SPACES],
            rendezvous: words[word::RENDEZVOUS],
        })
    }
}

/// Decode a page's words; see [`Ledger::read`].
///
/// # Errors
///
/// As [`Ledger::read`].
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub fn read(words: &[u64]) -> Result<Ledger, LedgerRefusal> {
    Ledger::read(words)
}

/// Read the page where a shell maps it, at [`PAGE_VIRTUAL_ADDRESS`].
///
/// Every load is relaxed: the mapping is read-only, the standard library guarantees only a relaxed
/// load of at most eight bytes for atomic access to read-only memory, and the words need no ordering
/// with each other.
///
/// # Safety
///
/// The page must be mapped, at least read-only, at [`PAGE_VIRTUAL_ADDRESS`] for the call. A shell
/// maps it there together with the capability, so a program that holds the capability at [`SLOT`]
/// may read it.
///
/// # Errors
///
/// As [`Ledger::read`].
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/session-ledger-page.
pub unsafe fn read_mapped() -> Result<Ledger, LedgerRefusal> {
    let page = PAGE_VIRTUAL_ADDRESS as usize as *const AtomicU64;
    let mut words = [0u64; WORDS];
    for (i, w) in words.iter_mut().enumerate() {
        // SAFETY: the caller's contract names a mapped, page-aligned (so 8-byte-aligned) page, and
        // `i < WORDS`, far under the frame.
        *w = unsafe { &*page.add(i) }.load(Ordering::Relaxed);
    }
    Ledger::read(&words)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Ledger {
        Ledger::from_usage(|record| 100 + i64::try_from(record).unwrap()).unwrap()
    }

    #[test]
    fn a_written_page_reads_back_whole() {
        let mut page = [0u64; 512];
        sample().write(&mut page);
        let back = read(&page).unwrap();
        assert_eq!(back, sample());
        assert_eq!(back.ceiling_pages(), 100 + usage::SIZE_PAGES);
        assert_eq!(back.charged_pages(), 100 + usage::COMMITTED);
        assert_eq!(back.frames(), 100 + usage::FRAMES);
        assert_eq!(back.threads(), 100 + usage::THREADS);
        assert_eq!(back.address_spaces(), 100 + usage::ADDRESS_SPACES);
        assert_eq!(back.rendezvous(), 100 + usage::RENDEZVOUS);
    }

    #[test]
    fn a_zeroed_or_foreign_page_is_refused_by_its_magic() {
        assert_eq!(read(&[0u64; WORDS]), Err(LedgerRefusal::UnknownMagic));
        let mut page = [0u64; WORDS];
        sample().write(&mut page);
        page[word::MAGIC] ^= 1;
        assert_eq!(read(&page), Err(LedgerRefusal::UnknownMagic));
        assert_eq!(read(&page[..WORDS - 1]), Err(LedgerRefusal::UnknownMagic));
    }

    #[test]
    fn a_page_of_another_version_is_refused_by_its_version() {
        let mut page = [0u64; WORDS];
        sample().write(&mut page);
        for version in [2u64 << 16, 1, 0, 1 << 32 | u64::from(VERSION), u64::MAX] {
            page[word::VERSION] = version;
            assert_eq!(
                read(&page),
                Err(LedgerRefusal::UnknownVersion),
                "{version:#x}"
            );
        }
    }

    #[test]
    fn a_page_with_more_additions_is_read_and_its_extra_words_ignored() {
        let mut page = [0xFFFF_FFFFu64; 16];
        sample().write(&mut page);
        page[word::VERSION] = 1 << 16 | 5;
        assert_eq!(read(&page), Ok(sample()));
    }

    #[test]
    fn a_negative_answer_from_any_record_gives_no_ledger() {
        for refused in 0..6 {
            let got = Ledger::from_usage(|record| if record == refused { -1 } else { 7 });
            assert_eq!(got, None, "record {refused} refused");
        }
        assert!(Ledger::from_usage(|_| 0).is_some());
    }

    #[test]
    fn the_page_sits_below_the_machine_statistics_page() {
        assert!(PAGE_VIRTUAL_ADDRESS + 4096 <= machine_statistics_contract::PAGE_VIRTUAL_ADDRESS);
    }

    #[test]
    fn the_slot_is_free_in_the_std_runtime_layout() {
        use std_runtime_contract as std_layout;
        let taken = [
            std_layout::FS_DIR_SLOT,
            std_layout::STDOUT_SLOT,
            std_layout::STACK_SLOT,
            std_layout::NET_MEMORY_REGION_SLOT,
            std_layout::MEMORY_REGION_SLOT,
            std_layout::CLOCK_SLOT,
            std_layout::ENTROPY_SLOT,
            std_layout::CONFIG_SLOT,
            std_layout::ARGS_SLOT,
            std_layout::PROCESS_SLOT,
            std_layout::THREAD_SLOT,
            std_layout::SPACE_SLOT,
            std_layout::STDIN_SLOT,
            std_layout::STDIN_STREAM_SLOT,
        ];
        assert!(!taken.contains(&SLOT));
        assert!(!std_layout::RESOLVER_SLOTS.contains(&SLOT));
        assert!(SLOT < std_layout::SLOTS);
    }
}
