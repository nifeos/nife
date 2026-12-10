//! **The machine statistics page: how the machine is doing, held as a capability rather than
//! ambient.**
//!
//! One read-only page in which a kernel keeps its machine-wide counters: physical frames, and per
//! cpu the ticks spent busy and idle, the context switches, the interrupts taken and the run queue.
//! This crate is the one definition of where each word lives, so the kernel (the one writer) and
//! every reader agree through a dependency and not through a copy of the layout. The page is
//! granted to a program, never ambient.
//!
//! Each word is an `AtomicU64` the writer updates in place, one writer per word, with relaxed
//! stores and no sequence counter. A reader loads the words one at a time, so **the words are not
//! consistent with each other**: a sum of busy and idle ticks may mix two instants. [`Snapshot`] is
//! one copy of the page taken once, and it carries that same limit. The design is deliberate. A reader that needs only each word's own value never waits for the
//! writer, and the page needs no lock a read-only mapping could not take.
//!
//! # Layout
//!
//! The page is [`PAGE_WORDS`] words of eight bytes: a header line of [`word::LINE_WORDS`] words, then
//! one such line per possible cpu. The header holds the magic at word 0, the frame size at 1, the
//! tick rate at 2, and the total and free frame counts at 3 and 4. Words 5 to 7 of the header and
//! words 6 and 7 of every cpu line are growth slots: the writer writes them zero and a reader
//! ignores them. Defining one, like any change a reader can see, raises [`VERSION`]'s breaking part
//! and re-mints [`MAGIC`]'s digit in one change. The page carries no version word: a reader's check
//! is the magic, whose digit is the breaking part.
//!
//! The kernel writes the counters while readers read, so the page has no safe reader over its
//! bytes: [`Snapshot::read`] and [`atomic_word`] take a pointer to the page's [`PAGE_WORDS`] atomic
//! words, never an integer address, and [`Snapshot::read_mapped`] reads the page where a parent maps
//! it.
//!
//! # BUGS
//!
//! - The words are not consistent with each other, and no sequence counter lets a reader detect
//!   a torn read.
//! - Busy time is not split into user and system time.
//! - A sample's age is bounded by the writer's tick and not by the page: a counter the writer
//!   publishes once per tick is up to one tick old, and a parked cpu keeps its last sample.
//! - The line count is fixed at [`PROCESSOR_LINES`]; a machine with more cpus does not fit.
//! - There is no swap, page-cache or block I/O counter.
//!
//! Name: ratified 2026-09-27, for the crate and for "the machine statistics
//! page". §225 called it the machine memory page; it carries the scheduler's counters too, because
//! `vmstat` needs them and a second page would be a second grant for one question.

#![no_std]

use core::sync::atomic::{AtomicU64, Ordering};

/// The number of processor lines after the header line: one per possible processor, eight today.
/// This page's layout depends on it (see [`PAGE_WORDS`]), so it is this crate's own constant and part
/// of the page's identity, frozen with [`MAGIC`], [`VERSION`] and [`INTERFACE_ID`].
///
/// It must equal `moho_abi::current_cpu::CPU_ID_BOUND`, and a compile-time assertion below holds the
/// two together. The rule: a change to that bound fails this crate's build until this page's
/// [`MAGIC`] digit and [`VERSION`] move in the same change, and only then does this constant
/// follow. A kernel and a reader that agree on the identity values therefore cannot disagree on the
/// layout, because the bound moves only together with the version a reader checks.
///
/// Name: ratified 2026-11-19 (UTC). A name says what the thing is, and a count says what it counts.
pub const PROCESSOR_LINES: usize = 8;

const _: () = assert!(
    PROCESSOR_LINES == moho_abi::current_cpu::CPU_ID_BOUND,
    "the processor-line count moved with the CPU id bound: bump VERSION and re-mint MAGIC first"
);

/// The page's first word: what tells a prepared page from a frame nobody has written.
///
/// Name: ratified 2026-11-19 (UTC).
pub const MAGIC: [u8; 8] = *b"MACHSTA1";

/// This interface's version, 1.0: the breaking part in bits 31 to 16, the additions part in bits 15
/// to 0, held at zero, so any change a peer can see raises the breaking part. It covers every
/// number a second party compiles in: [`MAGIC`], [`PROCESSOR_LINES`], [`PAGE_WORDS`],
/// [`PAGE_CONTENT_BYTES`], [`PAGE_VIRTUAL_ADDRESS`], [`word::LINE_WORDS`], every index in
/// [`word::header`] and offset in [`word::line`], and the growth slots, which read zero. `VERSION`
/// rides on no page, only in the pair a program declares. The magic's last digit is the breaking
/// part, and a reader's check is the magic itself: a break raises both in one change.
///
/// Name: ratified 2026-11-19 (UTC).
pub const VERSION: u32 = 1 << 16;

// The magic's digit is the breaking part.
const _: () = assert!((MAGIC[7] - b'0') as u32 == VERSION >> 16);

/// This interface's identity in a program's `INTERFACES` note: 4, naming the machine statistics
/// page. The number is the crate's to keep across a rename and no other interface ever reuses it. A
/// program declares the pair of this id and [`VERSION`].
///
/// Name: ratified 2026-11-19 (UTC).
pub const INTERFACE_ID: u64 = 4;

/// The words the page carries: one header line, then one line per possible cpu.
///
/// Name: ratified 2026-11-19 (UTC). Spelled `PAGE_WORDS` so the name says what it counts.
pub const PAGE_WORDS: usize = word::LINE_WORDS * (1 + PROCESSOR_LINES);

/// The page's size in bytes. Far under one frame, which is the unit it is mapped as.
///
/// Name: ratified 2026-11-19 (UTC). The bytes are the page's content, not the frame it is mapped as.
pub const PAGE_CONTENT_BYTES: usize = PAGE_WORDS * 8;

const _: () = assert!(
    PAGE_CONTENT_BYTES <= 4096,
    "the page must fit the frame it is mapped as"
);
const _: () = assert!(
    PAGE_CONTENT_BYTES == core::mem::size_of::<[u64; PAGE_WORDS]>(),
    "the page is exactly the words the kernel writes, eight bytes each"
);
const _: () = assert!(
    PAGE_VIRTUAL_ADDRESS.is_multiple_of(4096),
    "a mapping starts on a page boundary"
);

/// **Where a child that declares `machine_statistics` finds the page**, read-only. A pair page on the
/// address-space map (`moho_abi::layout::pair_page`): the program that maps the page and the one
/// child it builds agree on the address, the way they agree on the clock page's address. Under the
/// map it costs what any pair page does.
///
/// Name: ratified 2026-11-19 (UTC). An address is `_VIRTUAL_ADDRESS` in every location.
pub const PAGE_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x005F_F000))
    .start()
    .get();

/// **Word indices into the page.** The header line and each cpu line have their own namespaces: the
/// header's indices are absolute and live in [`header`](word::header), and a cpu line's offsets are
/// relative to the line's first word and live in [`line`](word::line). A cpu word is
/// `cpu(id) + line::OFFSET`.
///
/// Name: ratified 2026-11-19 (UTC). The two submodules keep an absolute index and a relative offset
/// from sharing a type-compatible spelling, so `words[line::ONLINE]` is a visible mistake.
pub mod word {
    /// Words per 64-byte line.
    ///
    /// Name: ratified 2026-11-19 (UTC). Spelled `LINE_WORDS` so the name says what it counts.
    pub const LINE_WORDS: usize = 8;

    /// The first word of cpu `id`'s line. `id` is a cpu id, a name and not an index into the
    /// online set.
    ///
    /// Name: ratified 2026-11-19 (UTC).
    #[must_use]
    pub const fn cpu(id: usize) -> usize {
        LINE_WORDS * (1 + id)
    }

    /// **Absolute indices into the header line.**
    ///
    /// Name: ratified 2026-11-19 (UTC).
    pub mod header {
        /// [`MAGIC`](super::super::MAGIC), as a little-endian word.
        ///
        /// Name: ratified 2026-11-19 (UTC).
        pub const MAGIC: usize = 0;
        /// Bytes per frame, so a reader can print bytes without assuming a page size.
        ///
        /// Name: ratified 2026-11-19 (UTC).
        pub const FRAME_BYTES: usize = 1;
        /// How many ticks make a second, so a reader can turn tick counts into time without a clock.
        ///
        /// Name: ratified 2026-11-19 (UTC).
        pub const TICK_HERTZ: usize = 2;
        /// Frames the allocator tracks in total.
        ///
        /// Name: ratified 2026-11-19 (UTC).
        pub const TOTAL_FRAMES: usize = 3;
        /// Frames free right now. Words 5 to 7 after it are growth slots.
        ///
        /// Name: ratified 2026-11-19 (UTC).
        pub const FREE_FRAMES: usize = 4;
    }

    /// **Offsets into one cpu's line**, added to [`cpu`]`(id)`.
    ///
    /// Name: ratified 2026-11-19 (UTC).
    pub mod line {
        /// 1 once the cpu has taken a tick. A cpu never seen stays 0.
        ///
        /// Name: ratified 2026-11-19 (UTC).
        pub const ONLINE: usize = 0;
        /// Ticks this cpu spent running something other than its idle thread.
        ///
        /// Name: ratified 2026-11-19 (UTC).
        pub const BUSY_TICKS: usize = 1;
        /// Ticks this cpu spent in its idle thread.
        ///
        /// Name: ratified 2026-11-19 (UTC).
        pub const IDLE_TICKS: usize = 2;
        /// Context switches this cpu has made.
        ///
        /// Name: ratified 2026-11-19 (UTC).
        pub const CONTEXT_SWITCHES: usize = 3;
        /// Interrupts this cpu has taken: timer, cross-cpu and device.
        ///
        /// Name: ratified 2026-11-19 (UTC).
        pub const INTERRUPTS: usize = 4;
        /// Threads runnable on this cpu at its last tick, counting the running one unless it is idle.
        ///
        /// Name: ratified 2026-11-19 (UTC).
        pub const RUNNABLE: usize = 5;
    }
}

/// Build a fresh page's header: the magic, the frame size and the tick rate, with the growth slots
/// zero. The writer puts this into a zeroed frame once, before any counter moves.
///
/// Name: ratified 2026-11-19 (UTC). Spelled out.
#[must_use]
pub fn build_header(frame_size_bytes: u64, tick_hertz: u64) -> [u64; word::LINE_WORDS] {
    let mut line = [0u64; word::LINE_WORDS];
    line[word::header::MAGIC] = u64::from_le_bytes(MAGIC);
    line[word::header::FRAME_BYTES] = frame_size_bytes;
    line[word::header::TICK_HERTZ] = tick_hertz;
    line
}

/// **One word of the page, for its one writer.** Every access is relaxed, and the reason is in the
/// crate docs: each word has one writer and no reader needs the words consistent with each other.
///
/// The reference lives for `'a`, which the caller chooses and must not let outlast the mapping. A
/// reader holding a read-only mapping may only load through it, and only with
/// [`Ordering::Relaxed`]: the standard library guarantees nothing else for atomic access to
/// read-only memory. A store or a read-modify-write through a read-only page faults.
///
/// # Safety
///
/// `page` must point at a mapped, 8-byte-aligned page of [`PAGE_WORDS`] words that stays mapped for
/// `'a`, and `index` must be under [`PAGE_WORDS`].
///
/// Name: ratified 2026-11-19 (UTC). Renamed from `counter`, which read as a count when it returns the atomic word itself; no alias.
/// The parameter `page` is provisional, the spelling `moho_abi::current_cpu::publish` has.
#[inline]
pub unsafe fn atomic_word<'a>(page: *const [AtomicU64; PAGE_WORDS], index: usize) -> &'a AtomicU64 {
    debug_assert!(index < PAGE_WORDS, "the index is inside the page");
    // SAFETY: the caller's contract: in bounds, aligned, mapped for `'a`. The offset keeps the
    // pointer's provenance over the whole page.
    unsafe { &*page.cast::<AtomicU64>().add(index) }
}

/// The page where a parent maps it, as the pointer [`Snapshot::read`] and [`atomic_word`] take.
const fn mapped_page() -> *const [AtomicU64; PAGE_WORDS] {
    // The address is a `u64` and must become a pointer: refuse a target whose pointer is narrower.
    const {
        assert!(
            usize::BITS >= u64::BITS,
            "the page address must fit a pointer"
        );
    };
    PAGE_VIRTUAL_ADDRESS as usize as *const [AtomicU64; PAGE_WORDS]
}

/// One cpu's line, as a reader sees it.
///
/// Name: ratified 2026-11-19 (UTC). Says whose line it is: a cpu in the scheduler's sense.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cpu {
    /// The cpu has taken at least one tick.
    pub online: bool,
    /// Ticks spent running something other than the idle thread.
    pub busy_ticks: u64,
    /// Ticks spent idle.
    pub idle_ticks: u64,
    /// Context switches.
    pub context_switches: u64,
    /// Interrupts taken.
    pub interrupts: u64,
    /// Runnable threads at the last tick.
    pub runnable: u64,
}

/// **The page, read once.** Each field is one word as it stood when it was read; see the crate docs
/// for why the fields are not consistent with each other. It is a 416-byte `Copy` value, copied
/// once by a reader and then passed by reference.
///
/// Name: ratified 2026-11-19 (UTC). Kept: the type is one copy of the page taken once; the module documentation says the words in it are not consistent with each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// Bytes per frame.
    pub frame_size_bytes: u64,
    /// Ticks per second.
    pub tick_hertz: u64,
    /// Frames the allocator tracks.
    pub total_frames: u64,
    /// Frames free.
    pub free_frames: u64,
    /// Every possible cpu's line, indexed by cpu id.
    pub cpus: [Cpu; PROCESSOR_LINES],
}

impl Snapshot {
    /// Read a page from its words, or refuse it when the magic is missing: a frame nobody prepared
    /// reads as zeroes, and zero free memory is a plausible, wrong answer. A magic that differs only
    /// in its version digit is a refusal of its own. The growth slots are ignored.
    ///
    /// # Examples
    ///
    /// A reader over a page a kernel filled, here built on the host from words:
    ///
    /// ```
    /// use machine_statistics_contract::{PAGE_WORDS, ReadError, Snapshot, word};
    ///
    /// let mut words = [0u64; PAGE_WORDS];
    /// words[word::header::MAGIC] = u64::from_le_bytes(*b"MACHSTA1");
    /// words[word::header::FRAME_BYTES] = 4096;
    /// words[word::header::TICK_HERTZ] = 100;
    /// words[word::header::TOTAL_FRAMES] = 32768;
    /// words[word::header::FREE_FRAMES] = 30000;
    /// words[word::cpu(0) + word::line::ONLINE] = 1;
    /// words[word::cpu(0) + word::line::BUSY_TICKS] = 25;
    /// words[word::cpu(0) + word::line::IDLE_TICKS] = 75;
    ///
    /// let s = Snapshot::from_words(&words).expect("a page the kernel prepared");
    /// assert_eq!(s.total_bytes(), 32768 * 4096);
    /// assert_eq!(s.online_cpus(), 1);
    /// assert_eq!(s.busy_ticks(), 25);
    ///
    /// // A frame nobody prepared has no answer, rather than an answer of zero.
    /// assert_eq!(Snapshot::from_words(&[0u64; PAGE_WORDS]), Err(ReadError::Unknown));
    /// ```
    ///
    /// Name: ratified 2026-11-19 (UTC). Reads a page from its words.
    ///
    /// # Errors
    ///
    /// [`ReadError::Unknown`] for a page whose first word is not a machine statistics magic, and
    /// [`ReadError::OtherVersion`] for one whose magic ends in another version digit.
    pub fn from_words(words: &[u64; PAGE_WORDS]) -> Result<Snapshot, ReadError> {
        // The magic check before any counter word is trusted: a page written by another generation
        // reads as no page at all rather than as words in the wrong places.
        let magic = words[word::header::MAGIC].to_le_bytes();
        if magic != MAGIC {
            // The first seven bytes name this page; only the version digit differs.
            if magic[..7] == MAGIC[..7] {
                return Err(ReadError::OtherVersion { digit: magic[7] });
            }
            return Err(ReadError::Unknown);
        }
        let mut cpus = [Cpu::default(); PROCESSOR_LINES];
        for (id, c) in cpus.iter_mut().enumerate() {
            let at = |offset: usize| words[word::cpu(id) + offset];
            *c = Cpu {
                online: at(word::line::ONLINE) != 0,
                busy_ticks: at(word::line::BUSY_TICKS),
                idle_ticks: at(word::line::IDLE_TICKS),
                context_switches: at(word::line::CONTEXT_SWITCHES),
                interrupts: at(word::line::INTERRUPTS),
                runnable: at(word::line::RUNNABLE),
            };
        }
        Ok(Snapshot {
            frame_size_bytes: words[word::header::FRAME_BYTES],
            tick_hertz: words[word::header::TICK_HERTZ],
            total_frames: words[word::header::TOTAL_FRAMES],
            free_frames: words[word::header::FREE_FRAMES],
            cpus,
        })
    }

    /// Read the page at `page`, a pointer to its [`PAGE_WORDS`] atomic words. A program reads the
    /// page its parent mapped with [`Snapshot::read_mapped`]; this form is for a writer's own view
    /// of the frame, such as a kernel's direct map.
    ///
    /// Every load is [`Ordering::Relaxed`]. The mapping is read-only, and the standard library
    /// guarantees only a relaxed load of at most eight bytes for atomic access to read-only memory;
    /// the words need no ordering with each other, because they are not consistent with each other
    /// by design.
    ///
    /// # Safety
    ///
    /// `page` must point at a mapped, 8-byte-aligned page of [`PAGE_WORDS`] words that stays mapped
    /// for the call. A read-only mapping is enough: the reader only loads.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::from_words`].
    ///
    /// Name: ratified 2026-11-19 (UTC). Reads the mapped page. The parameter `page` is
    /// provisional, the spelling `moho_abi::current_cpu::CurrentCpuPage::new` has.
    pub unsafe fn read(page: *const [AtomicU64; PAGE_WORDS]) -> Result<Snapshot, ReadError> {
        let mut words = [0u64; PAGE_WORDS];
        for (i, w) in words.iter_mut().enumerate() {
            // SAFETY: the caller's contract, and `i < PAGE_WORDS`.
            *w = unsafe { atomic_word(page, i) }.load(Ordering::Relaxed);
        }
        Snapshot::from_words(&words)
    }

    /// Read the page where a parent maps it, at [`PAGE_VIRTUAL_ADDRESS`].
    ///
    /// # Safety
    ///
    /// The page must be mapped, at least read-only, at [`PAGE_VIRTUAL_ADDRESS`] for the call. A
    /// parent maps it there together with the grant, so a program that holds the grant may read it.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::from_words`].
    ///
    /// Name: provisional. The address is the contract's, so the reader takes no argument.
    pub unsafe fn read_mapped() -> Result<Snapshot, ReadError> {
        // SAFETY: the caller's contract names the page at the address `mapped_page` gives.
        unsafe { Snapshot::read(mapped_page()) }
    }

    /// Bytes the allocator tracks.
    ///
    /// Name: ratified 2026-11-19 (UTC). Units spelled out.
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        self.total_frames.saturating_mul(self.frame_size_bytes)
    }

    /// Bytes free.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/bytes-quantity-words. Free space is room, so capacity.
    #[must_use]
    pub fn free_capacity_bytes(&self) -> u64 {
        self.free_frames.saturating_mul(self.frame_size_bytes)
    }

    /// The sum of one counter over the online cpus, saturating: a page the reader accepted can hold
    /// any word, and no accessor panics on it.
    fn sum(&self, f: impl Fn(&Cpu) -> u64) -> u64 {
        self.cpus
            .iter()
            .filter(|c| c.online)
            .map(f)
            .fold(0, u64::saturating_add)
    }

    /// Cpus that have ticked. A count that indexes an array is a `usize`, where every other
    /// accessor returns the page's own `u64` words.
    ///
    /// Name: ratified 2026-11-19 (UTC). A count that indexes an array is a `usize`, as the standard library has it.
    #[must_use]
    pub fn online_cpus(&self) -> usize {
        self.cpus.iter().filter(|c| c.online).count()
    }

    /// Busy ticks over every online cpu.
    ///
    /// Name: ratified 2026-11-19 (UTC). Units spelled out.
    #[must_use]
    pub fn busy_ticks(&self) -> u64 {
        self.sum(|c| c.busy_ticks)
    }

    /// Idle ticks over every online cpu.
    ///
    /// Name: ratified 2026-11-19 (UTC). Units spelled out.
    #[must_use]
    pub fn idle_ticks(&self) -> u64 {
        self.sum(|c| c.idle_ticks)
    }

    /// Context switches over every online cpu.
    ///
    /// Name: ratified 2026-11-19 (UTC). Spelled out.
    #[must_use]
    pub fn context_switches(&self) -> u64 {
        self.sum(|c| c.context_switches)
    }

    /// Interrupts over every online cpu.
    ///
    /// Name: ratified 2026-11-19 (UTC). Spelled out.
    #[must_use]
    pub fn interrupts(&self) -> u64 {
        self.sum(|c| c.interrupts)
    }

    /// Runnable threads over every online cpu, as of each cpu's last tick.
    ///
    /// Name: ratified 2026-11-19 (UTC). Spelled out.
    #[must_use]
    pub fn runnable(&self) -> u64 {
        self.sum(|c| c.runnable)
    }
}

/// Why a [`Snapshot`] reader gave no answer. Each refusal points at a different cause, so a reader
/// can tell a frame nobody prepared from a writer of another layout.
///
/// Name: provisional, the form `moho_abi::current_cpu::ReadError` has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ReadError {
    /// The page does not start with [`MAGIC`] or with a machine statistics magic of another
    /// version: a frame nobody prepared, or a page of another kind.
    Unknown,
    /// The page starts with a machine statistics magic whose version digit is `digit`, not the
    /// digit of this build's [`VERSION`]: a page from a writer of another layout, which this build
    /// cannot read.
    #[non_exhaustive]
    OtherVersion {
        /// The digit the page's magic ends with.
        digit: u8,
    },
}

impl core::fmt::Display for ReadError {
    fn fmt(&self, output: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ReadError::Unknown => output.write_str("the page is not a machine statistics page"),
            ReadError::OtherVersion { digit } => write!(
                output,
                "the page is a machine statistics page of version digit {}, not {}",
                *digit as char, MAGIC[7] as char
            ),
        }
    }
}

impl core::error::Error for ReadError {}

#[cfg(kani)]
mod verification {
    use super::*;

    /// A page of any 64 words.
    fn any_words() -> [u64; PAGE_WORDS] {
        kani::any()
    }

    /// **The reader admits a page exactly when its magic word matches, and copies every field from
    /// its word.** Over every page: a refusal exactly when the magic word differs, `OtherVersion`
    /// exactly when only its last byte does, and otherwise each header field and each cpu field
    /// equals its word, with `online` the nonzero test of the first word of the line.
    /// Falsification: replayable `crates/machine_statistics_contract/falsifications/verification.the_reader_admits_exactly_the_pages_it_names.patch`
    #[kani::proof]
    #[kani::unwind(10)]
    fn the_reader_admits_exactly_the_pages_it_names() {
        let words = any_words();
        let magic = words[word::header::MAGIC];
        let admitted = magic == u64::from_le_bytes(MAGIC);
        let same_name = magic << 8 == u64::from_le_bytes(MAGIC) << 8;
        match Snapshot::from_words(&words) {
            Err(ReadError::Unknown) => assert!(!same_name),
            Err(ReadError::OtherVersion { digit }) => {
                assert!(same_name && !admitted);
                assert_eq!(digit, (magic >> 56) as u8);
            }
            Ok(s) => {
                assert!(admitted);
                assert_eq!(s.frame_size_bytes, words[word::header::FRAME_BYTES]);
                assert_eq!(s.tick_hertz, words[word::header::TICK_HERTZ]);
                assert_eq!(s.total_frames, words[word::header::TOTAL_FRAMES]);
                assert_eq!(s.free_frames, words[word::header::FREE_FRAMES]);
                for (id, c) in s.cpus.iter().enumerate() {
                    let at = word::cpu(id);
                    assert_eq!(c.online, words[at + word::line::ONLINE] != 0);
                    assert_eq!(c.busy_ticks, words[at + word::line::BUSY_TICKS]);
                    assert_eq!(c.idle_ticks, words[at + word::line::IDLE_TICKS]);
                    assert_eq!(c.context_switches, words[at + word::line::CONTEXT_SWITCHES]);
                    assert_eq!(c.interrupts, words[at + word::line::INTERRUPTS]);
                    assert_eq!(c.runnable, words[at + word::line::RUNNABLE]);
                }
            }
        }
    }

    /// **Every accessor of a snapshot of any admitted page returns without panicking**, and the
    /// byte totals saturate where the product would overflow.
    /// Falsification: replayable `crates/machine_statistics_contract/falsifications/verification.every_reading_is_total_over_an_admitted_page.patch`
    #[kani::proof]
    #[kani::unwind(10)]
    fn every_reading_is_total_over_an_admitted_page() {
        let mut words = any_words();
        words[word::header::MAGIC] = u64::from_le_bytes(MAGIC);
        let s = Snapshot::from_words(&words).unwrap();
        let _ = (s.busy_ticks(), s.idle_ticks(), s.context_switches());
        let _ = (s.interrupts(), s.runnable(), s.online_cpus());
        let (total, free) = (s.total_bytes(), s.free_capacity_bytes());
        assert_eq!(total, s.total_frames.saturating_mul(s.frame_size_bytes));
        assert_eq!(free, s.free_frames.saturating_mul(s.frame_size_bytes));
    }

    /// **A built header followed by zeroes reads back as an empty page**: the frame size and tick
    /// rate it was built with, no online cpu, every total zero.
    /// Falsification: replayable `crates/machine_statistics_contract/falsifications/verification.a_built_header_reads_back_as_an_empty_page.patch`
    #[kani::proof]
    #[kani::unwind(10)]
    fn a_built_header_reads_back_as_an_empty_page() {
        let (frame_size_bytes, tick_hertz): (u64, u64) = (kani::any(), kani::any());
        let mut words = [0u64; PAGE_WORDS];
        words[..word::LINE_WORDS].copy_from_slice(&build_header(frame_size_bytes, tick_hertz));
        let s = Snapshot::from_words(&words).unwrap();
        assert_eq!(s.frame_size_bytes, frame_size_bytes);
        assert_eq!(s.tick_hertz, tick_hertz);
        assert_eq!(s.online_cpus(), 0);
        assert_eq!(s.total_frames, 0);
        assert_eq!(s.free_frames, 0);
        assert_eq!(s.busy_ticks(), 0);
        assert_eq!(s.total_bytes(), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Each refusal prints its cause and is an error.**
    #[test]
    fn each_refusal_prints_its_cause_and_is_an_error() {
        extern crate std;
        use std::string::ToString;

        fn is_an_error(_: &dyn core::error::Error) {}
        assert_eq!(
            ReadError::Unknown.to_string(),
            "the page is not a machine statistics page"
        );
        assert_eq!(
            ReadError::OtherVersion { digit: b'2' }.to_string(),
            "the page is a machine statistics page of version digit 2, not 1"
        );
        is_an_error(&ReadError::Unknown);
    }

    fn prepared() -> [u64; PAGE_WORDS] {
        let mut w = [0u64; PAGE_WORDS];
        w[..word::LINE_WORDS].copy_from_slice(&build_header(4096, 100));
        w
    }

    /// Falsification: replayable `crates/machine_statistics_contract/falsifications/tests.the_processor_line_count_equals_the_cpu_id_bound.patch`
    #[test]
    fn the_processor_line_count_equals_the_cpu_id_bound() {
        assert_eq!(PROCESSOR_LINES, moho_abi::current_cpu::CPU_ID_BOUND);
    }

    #[test]
    fn every_line_is_its_own_cache_line() {
        assert_eq!(word::cpu(0), 8);
        assert_eq!(
            word::cpu(PROCESSOR_LINES - 1) + word::LINE_WORDS,
            PAGE_WORDS
        );
    }

    #[test]
    fn an_offline_cpu_counts_for_nothing_even_if_its_words_are_not_zero() {
        let mut w = prepared();
        w[word::cpu(1) + word::line::ONLINE] = 1;
        w[word::cpu(1) + word::line::CONTEXT_SWITCHES] = 7;
        w[word::cpu(3) + word::line::CONTEXT_SWITCHES] = 1000; // never ticked
        let s = Snapshot::from_words(&w).unwrap();
        assert_eq!(s.online_cpus(), 1);
        assert_eq!(s.context_switches(), 7);
    }

    #[test]
    fn the_header_carries_what_a_reader_needs_to_print_units() {
        let s = Snapshot::from_words(&prepared()).unwrap();
        assert_eq!((s.frame_size_bytes, s.tick_hertz), (4096, 100));
    }

    #[test]
    fn a_page_without_the_magic_has_no_answer() {
        let mut w = prepared();
        w[word::header::MAGIC] ^= 1;
        assert_eq!(Snapshot::from_words(&w), Err(ReadError::Unknown));
    }

    /// **A page of another generation reads as no page at all**, and says so: a magic that differs
    /// only in its version digit is refused as `OtherVersion`, so a reader built against one layout
    /// cannot print another layout's words in its own places.
    #[test]
    fn a_page_of_another_version_has_no_answer() {
        let mut w = prepared();
        w[word::header::MAGIC] = u64::from_le_bytes(*b"MACHSTA2");
        assert_eq!(
            Snapshot::from_words(&w),
            Err(ReadError::OtherVersion { digit: b'2' })
        );
    }

    /// **The header's growth slots are ignored**: the writer writes them zero, and a reader that
    /// finds them set still reads the page. The page of the first layout, which kept its version in
    /// word 5, is refused by its magic, not by that word.
    #[test]
    fn the_growth_slots_are_ignored() {
        let mut w = prepared();
        for slot in &mut w[word::header::FREE_FRAMES + 1..word::LINE_WORDS] {
            assert_eq!(*slot, 0, "the writer writes a growth slot zero");
            *slot = u64::MAX;
        }
        assert_eq!(Snapshot::from_words(&w), Snapshot::from_words(&prepared()));
    }

    /// **The magic's digit is the version's breaking part.**
    #[test]
    fn the_identity_is_pinned() {
        assert_eq!(MAGIC, *b"MACHSTA1");
        assert_eq!(VERSION, 0x0001_0000);
        assert_eq!(INTERFACE_ID, 4);
    }

    /// **Every accessor sums only the online cpus, and each answers its own word.** Two online
    /// cpus carry distinct values in every counter and a third, offline, carries values that would
    /// show if it were counted. Distinct non-0, non-1 values separate an accessor from a constant
    /// and from its neighbours. Found by mutation testing.
    #[test]
    fn each_total_is_its_own_counter_summed_over_online_cpus_only() {
        let mut w = prepared();
        w[word::header::TOTAL_FRAMES] = 11;
        w[word::header::FREE_FRAMES] = 5;
        for (id, base) in [(0, 10u64), (2, 100)] {
            let at = word::cpu(id);
            w[at + word::line::ONLINE] = 1;
            w[at + word::line::BUSY_TICKS] = base + 1;
            w[at + word::line::IDLE_TICKS] = base + 2;
            w[at + word::line::CONTEXT_SWITCHES] = base + 3;
            w[at + word::line::INTERRUPTS] = base + 4;
            w[at + word::line::RUNNABLE] = base + 5;
        }
        let off = word::cpu(1);
        for k in 1..=5 {
            w[off + k] = 1_000_000;
        }
        let s = Snapshot::from_words(&w).unwrap();
        assert_eq!(s.total_bytes(), 11 * 4096);
        assert_eq!(s.free_capacity_bytes(), 5 * 4096);
        assert_eq!(s.online_cpus(), 2);
        assert_eq!(s.busy_ticks(), 11 + 101);
        assert_eq!(s.idle_ticks(), 12 + 102);
        assert_eq!(s.context_switches(), 13 + 103);
        assert_eq!(s.interrupts(), 14 + 104);
        assert_eq!(s.runnable(), 15 + 105);
    }

    /// **No accessor panics, and each saturates, on a page the reader accepted.** Every counter at
    /// `u64::MAX` under a valid header is a page a foreign or corrupted writer could leave.
    #[test]
    fn a_page_of_maximal_counters_saturates_every_reading() {
        let mut w = prepared();
        w[word::header::TOTAL_FRAMES] = u64::MAX;
        w[word::header::FREE_FRAMES] = u64::MAX;
        for id in 0..PROCESSOR_LINES {
            for offset in 0..=word::line::RUNNABLE {
                w[word::cpu(id) + offset] = u64::MAX;
            }
        }
        let s = Snapshot::from_words(&w).unwrap();
        assert_eq!(s.online_cpus(), PROCESSOR_LINES);
        assert_eq!(s.total_bytes(), u64::MAX);
        assert_eq!(s.free_capacity_bytes(), u64::MAX);
        assert_eq!(s.busy_ticks(), u64::MAX);
        assert_eq!(s.idle_ticks(), u64::MAX);
        assert_eq!(s.context_switches(), u64::MAX);
        assert_eq!(s.interrupts(), u64::MAX);
        assert_eq!(s.runnable(), u64::MAX);
    }

    /// A page frame, aligned as a mapping is, for the tests that go through the `unsafe` reader.
    #[repr(align(4096))]
    struct Frame([u64; PAGE_WORDS]);

    /// **The `unsafe` reader over a real buffer.** A header and one cpu line are written through
    /// the same atomic view the kernel's writer uses, and `read` returns exactly them. The frame is
    /// reached through `as_mut_ptr` so the pointer carries provenance over the whole buffer.
    #[test]
    fn read_returns_what_the_writer_stored_through_atomic_word() {
        let mut frame = Frame([0; PAGE_WORDS]);
        // Through `&raw mut`, so the stores below have write provenance over the whole buffer.
        let page: *const [AtomicU64; PAGE_WORDS] = (&raw mut frame.0).cast_const().cast();
        for (i, word) in build_header(4096, 100).iter().enumerate() {
            // SAFETY: `frame` is aligned, `PAGE_WORDS` long and lives past every use below.
            unsafe { atomic_word(page, i) }.store(*word, Ordering::Relaxed);
        }
        let line = word::cpu(2);
        for (offset, value) in [
            (word::line::ONLINE, 1),
            (word::line::BUSY_TICKS, 9),
            (word::line::RUNNABLE, 3),
        ] {
            // SAFETY: as above; `line + offset < PAGE_WORDS`.
            unsafe { atomic_word(page, line + offset) }.store(value, Ordering::Relaxed);
        }
        // SAFETY: the same buffer, still live.
        let s = unsafe { Snapshot::read(page) }.expect("a prepared frame");
        assert_eq!((s.frame_size_bytes, s.tick_hertz), (4096, 100));
        assert_eq!(s.online_cpus(), 1);
        assert_eq!((s.busy_ticks(), s.runnable()), (9, 3));
    }

    /// A frame nobody prepared reads as no page through the `unsafe` reader.
    #[test]
    fn read_of_an_unprepared_frame_is_refused() {
        let frame = Frame([0; PAGE_WORDS]);
        // SAFETY: an aligned, live frame of `PAGE_WORDS` words.
        let read = unsafe { Snapshot::read((&raw const frame.0).cast()) };
        assert_eq!(read, Err(ReadError::Unknown));
    }
}
