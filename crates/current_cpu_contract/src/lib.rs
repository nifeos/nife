//! **The current-CPU page**: where a thread is running, read from memory rather than asked of the
//! kernel. The kernel maps one read-only page into every process, at [`PAGE_VIRTUAL_ADDRESS`], and
//! writes the id of the core into it at every switch-in, on the destination core. A reader in the
//! process loads the word with no system call. The page also carries two words the kernel writes
//! once when it builds the page: the thread's **allowance** (how many cores its process may use)
//! and the scheduler's tick rate. This crate is the page's one definition, for its one writer and
//! every reader.
//!
//! The writer's store and the reader's load are both `Relaxed`: an aligned 64-bit access does not
//! tear, and the scheduler's release/acquire handoff of a thread to a core orders everything about
//! a migration, so the page needs no fence of its own. A reader may be stale one instruction after
//! it reads, so a per-core cache built on the answer must stay correct when the thread has already
//! moved. Each reader refuses with a [`ReadError`] when its word holds no answer, never a
//! fabricated zero: for a frame without the [`MAGIC`], for a thread that was never switched in
//! (the CPU), and for a zero the kernel never wrote (the allowance and the tick). The CPU word is
//! an id, not an index into `0..count`: size per-core arrays by [`CPU_ID_BOUND`].
//!
//! The page has no safe reader over its bytes: the kernel writes the CPU word while the thread
//! reads it, so [`CurrentCpuPage::new`] and [`publish`] take a pointer to the page's [`WORDS`]
//! atomic words, never an integer address.
//!
//! Any change a reader can see, an added word included, raises [`VERSION`]'s breaking part and
//! re-mints the magic.
//!
//! # BUGS
//!
//! - The reader forms an `&AtomicU64` over a read-only mapping, a shape the Rust memory model has
//!   not settled; the fallback is a raw atomic load that forms no reference.
//! - A process has at most [`THREAD_PAGE_SLOTS`] threads, one page each.
//! - An address space never bound to a thread has no page, so a reader there faults.
//! - [`CPU_ID_BOUND`] sizes per-core arrays and does not enumerate the cores that exist.
//! - A consumer may copy this crate's single source file into a standard library: keep the crate to
//!   one file with fully qualified paths.
//!
//! Name: ratified 2026-10-18. `current_cpu` is the field's own word for this quantity; the suffix
//! follows its sibling `moho_abi::counter_frequency`.

#![no_std]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeExample;

use core::num::{NonZeroU64, NonZeroUsize};
use core::sync::atomic::{AtomicU64, Ordering};

/// The page's first eight bytes: what tells a prepared page from a frame nobody has written. ASCII,
/// unpadded, the same shape every sibling page contract uses.
///
/// A published program's standard library carries its own copy of this value and compares it
/// before reading the CPU or the allowance: a program built against `CURRCPU1` reads a page under
/// any other magic as having no allowance and walks on one thread. Any change a
/// reader can see re-mints the magic: an added word, a change to [`CPU_ID_BOUND`] or a layout
/// break.
///
/// Name: ratified 2026-11-19 (UTC).
pub const MAGIC: [u8; 8] = *b"CURRCPU1";

/// This interface's version, 1.0: the breaking part in bits 31 to 16, the additions part in bits 15
/// to 0, held at zero, so any change a peer can see raises the breaking part. It covers every
/// number a second party compiles in: the page's [`PAGE_CONTENT_BYTES`] and [`WORDS`], [`MAGIC`],
/// the CPU word's offset ([`CPU_OFFSET_BYTES`]) and the order of the words after it,
/// [`UNSCHEDULED`], [`CPU_ID_BOUND`], [`PAGE_VIRTUAL_ADDRESS`] and the [`THREAD_PAGE_SLOTS`] below
/// it. `VERSION` rides on no page, only in the pair a program declares. The magic's last digit is
/// the breaking part, and a reader's check is the magic itself: a break raises both in one change.
///
/// Name: ratified 2026-11-19 (UTC).
pub const VERSION: u32 = 1 << 16;

// The magic's digit is the breaking part.
const _: () = assert!((MAGIC[7] - b'0') as u32 == VERSION >> 16);

/// This interface's identity in a program's interface note: 10, naming the current-CPU page. The
/// number is this interface's for good: no other interface takes it, and a format change is a new
/// version, never a new number. A program declares the pair of this id and [`VERSION`].
///
/// Name: ratified 2026-11-19 (UTC).
pub const INTERFACE_ID: u64 = 10;

/// What the CPU word holds before the kernel has ever switched this thread in. Not zero, because
/// zero is a valid CPU id, so the unset state cannot be a zeroed word.
///
/// Name: ratified 2026-11-19 (UTC).
///
/// # Examples
///
/// Neither a zeroed frame nor a thread that has never run fabricates an answer:
///
/// ```
/// use current_cpu_contract::{CurrentCpuPage, PAGE_CONTENT_BYTES, ReadError, build_page};
///
/// # #[repr(align(8))]
/// # struct Aligned([u8; PAGE_CONTENT_BYTES]);
/// let mut zeroed = Aligned([0u8; PAGE_CONTENT_BYTES]);
/// // SAFETY: a live, aligned buffer of exactly `PAGE_CONTENT_BYTES` for this block.
/// let page = unsafe { CurrentCpuPage::new(zeroed.0.as_mut_ptr().cast()) };
/// assert_eq!(page.cpu(), Err(ReadError::Unknown));
///
/// let mut fresh = Aligned(build_page());
/// // SAFETY: as above.
/// let page = unsafe { CurrentCpuPage::new(fresh.0.as_mut_ptr().cast()) };
/// assert_eq!(page.cpu(), Err(ReadError::Unset));
/// ```
pub const UNSCHEDULED: u64 = u64::MAX;

/// One past the highest CPU id a kernel will ever hand out: the size of a per-core array in
/// userspace. A kernel sizes its own per-core tables with this same constant. Not the online
/// count; see the crate's `BUGS` section.
///
/// **The bound is part of this page's identity.** The page's layout does not change when the bound
/// does, so a reader built with one bound would otherwise accept a page from a writer built with
/// another. Any change to this value therefore re-mints [`MAGIC`] and raises [`VERSION`] in the
/// same change. The reader backs this up: [`CurrentCpuPage::cpu`] refuses an id at or past the
/// bound as [`ReadError::OutOfRange`].
///
/// Name: ratified 2026-11-19 (UTC). Kept over `MAXIMUM_CPUS`: it bounds ids, and is not a count.
///
/// # Examples
///
/// Sizing a per-core array, which is the consumer this page exists for:
///
/// ```
/// # use current_cpu_contract::{CurrentCpuPage, build_page, publish, CPU_ID_BOUND};
/// let mut caches = [0u64; CPU_ID_BOUND]; // never `[0; cores_i_have_seen]`
/// # #[repr(align(8))]
/// # struct Aligned([u8; current_cpu_contract::PAGE_CONTENT_BYTES]);
/// # let mut bytes = Aligned(build_page());
/// # let frame = bytes.0.as_mut_ptr().cast();
/// # // SAFETY: as in `CurrentCpuPage`'s example.
/// # unsafe { publish(frame, 3) };
/// # // SAFETY: as in `CurrentCpuPage`'s example.
/// # let page = unsafe { CurrentCpuPage::new(frame) };
/// if let Ok(cpu) = page.cpu() {
///     caches[cpu] += 1;
/// }
/// ```
pub const CPU_ID_BOUND: usize = 8;

const MAGIC_OFFSET_BYTES: usize = 0;

/// The CPU word's offset in the page, for a reader that cannot call [`CurrentCpuPage::cpu`]:
/// hand-assembled machine code loading the word by absolute address. A `u64`, so it adds to an
/// address without a cast.
///
/// Name: ratified 2026-11-19 (UTC). The page-contract family's `<FIELD>_OFFSET_BYTES` form.
pub const CPU_OFFSET_BYTES: u64 = MAGIC_OFFSET_BYTES as u64 + 8;

const CPU_OFFSET: usize = CPU_OFFSET_BYTES as usize;
const MAGIC_WORD_INDEX: usize = 0;
const _: () = assert!(MAGIC_WORD_INDEX * 8 == MAGIC_OFFSET_BYTES);
const CPU_WORD_INDEX: usize = CPU_OFFSET / 8;
const ALLOWANCE_OFFSET_BYTES: usize = CPU_OFFSET + 8;
const TICK_HERTZ_OFFSET_BYTES: usize = ALLOWANCE_OFFSET_BYTES + 8;

/// The whole page's size in bytes: the magic, then three little-endian `u64`s, the CPU, the
/// allowance and the scheduler tick. Under one frame, the unit it is mapped as, and inside one
/// cache line, so the reader is a single load on a line nobody else writes.
///
/// Name: ratified 2026-11-19 (UTC). The bytes are the page's content, not the whole page it is mapped as.
pub const PAGE_CONTENT_BYTES: usize = TICK_HERTZ_OFFSET_BYTES + 8;

/// The page's words: four, the magic, the CPU, the allowance and the tick, each eight bytes. The
/// pointer [`CurrentCpuPage::new`] and [`publish`] take is to this many atomic words.
///
/// Name: provisional, the spelling `moho_abi::clock::WORDS` has.
pub const WORDS: usize = PAGE_CONTENT_BYTES / 8;

/// How many threads of one process can each have a page: the slots below
/// [`PAGE_VIRTUAL_ADDRESS`] in `moho_abi::layout::PROCESS_PAGES`. Slot `k` is at
/// [`thread_page_virtual_address`]`(k)`; slot 0 is [`PAGE_VIRTUAL_ADDRESS`] itself, so a process's
/// first thread reads where every thread read before slots existed.
///
/// Name: ratified 2026-11-19 (UTC).
pub const THREAD_PAGE_SLOTS: usize =
    (moho_abi::layout::PROCESS_PAGES.size_bytes() / moho_abi::layout::PAGE_BYTES) as usize;

/// Where thread page slot `k` is mapped: [`PAGE_VIRTUAL_ADDRESS`] for slot 0, and one page lower
/// for each slot after it, inside `PROCESS_PAGES` and so inside the stack's last-level table.
/// `None` past [`THREAD_PAGE_SLOTS`].
///
/// Name: ratified 2026-11-19 (UTC). `virtual_address` spelled out, as everywhere.
pub const fn thread_page_virtual_address(k: usize) -> Option<u64> {
    if k < THREAD_PAGE_SLOTS {
        Some(PAGE_VIRTUAL_ADDRESS - k as u64 * moho_abi::layout::PAGE_BYTES)
    } else {
        None
    }
}

/// The fixed virtual address the kernel maps this page at in every process, the same on all three
/// architectures: `moho_abi::layout::CURRENT_CPU_PAGE_VIRTUAL_ADDRESS`, the last page of `PROCESS_PAGES`. One
/// page above the stack's top page, it shares the stack's three upper-level page tables, so the
/// mapping costs only its leaf entry; a page alone in its tables costs a table frame at each level
/// on every spawn.
///
/// Name: ratified 2026-11-19 (UTC). The page-contract family's name for the page's fixed address.
pub const PAGE_VIRTUAL_ADDRESS: u64 = moho_abi::layout::CURRENT_CPU_PAGE_VIRTUAL_ADDRESS;

/// Build a fresh page's bytes: the magic, and [`UNSCHEDULED`] for a thread that has not run yet,
/// with no allowance and no tick. The kernel writes this into a zeroed frame before mapping it
/// read-only into the process.
///
/// There is no `build_page(cpu)`: the CPU is not known at build time and is not the kind of thing
/// a builder should be able to assert. [`publish`] is the only way the word ever changes.
///
/// Name: ratified 2026-11-19 (UTC).
pub fn build_page() -> [u8; PAGE_CONTENT_BYTES] {
    build_page_with(None, None)
}

/// [`build_page`], carrying the thread's **allowance**: how many cores its process may use. Not
/// how many the machine has: it holds the online count today, and a later grant or affinity budget
/// lowers it without changing what it means. `tick_hertz` is the scheduler tick
/// ([`CurrentCpuPage::tick_hertz`]). [`None`] for either is the unknown the readers answer, which
/// is what [`build_page`] writes.
///
/// Name: ratified 2026-11-19 (UTC).
pub fn build_page_with(
    allowance: Option<NonZeroU64>,
    tick_hertz: Option<NonZeroU64>,
) -> [u8; PAGE_CONTENT_BYTES] {
    let mut page = [0u8; PAGE_CONTENT_BYTES];
    page[MAGIC_OFFSET_BYTES..MAGIC_OFFSET_BYTES + 8].copy_from_slice(&MAGIC);
    page[CPU_OFFSET..CPU_OFFSET + 8].copy_from_slice(&UNSCHEDULED.to_le_bytes());
    page[ALLOWANCE_OFFSET_BYTES..ALLOWANCE_OFFSET_BYTES + 8]
        .copy_from_slice(&allowance.map_or(0, NonZeroU64::get).to_le_bytes());
    page[TICK_HERTZ_OFFSET_BYTES..TICK_HERTZ_OFFSET_BYTES + 8]
        .copy_from_slice(&tick_hertz.map_or(0, NonZeroU64::get).to_le_bytes());
    page
}

/// Publish the core a thread is about to run on. The kernel calls it from the context switch with
/// the switching core's id. One `Relaxed` store, with no magic check, on the hottest path this
/// crate touches. It pairs with the scheduler's release/acquire handoff of the thread to the core,
/// which orders everything else about the move, so it needs no fence of its own.
///
/// # Safety
///
/// `page` must point at a mapped, 8-byte-aligned page of [`WORDS`] words that this caller is the
/// only writer of, live for the duration of the call. In a kernel that is its direct-map view of a
/// frame the address space owns and nothing else can reach.
///
/// Name: ratified 2026-11-19 (UTC). The parameter `page` is provisional, the spelling
/// `moho_abi::clock::ClockWriter::new` has.
#[inline]
pub unsafe fn publish(page: *mut [AtomicU64; WORDS], cpu: u64) {
    debug_assert!(page.is_aligned(), "the page is 8-aligned");
    debug_assert!(cpu != UNSCHEDULED, "publishing the sentinel un-publishes");
    debug_assert!(cpu < CPU_ID_BOUND as u64, "the id is inside the bound");
    // SAFETY: the caller's contract gives us a live, aligned, exclusively written page of `WORDS`
    // words, and `CPU_WORD_INDEX` is below `WORDS`.
    let word = unsafe { &(*page)[CPU_WORD_INDEX] };
    word.store(cpu, Ordering::Relaxed);
}

/// The current-CPU page, as seen through one thread's read-only mapping of it at
/// [`PAGE_VIRTUAL_ADDRESS`].
///
/// Name: ratified 2026-11-19 (UTC).
///
/// # Examples
///
/// A built page reads back the core the kernel last published:
///
/// ```
/// use current_cpu_contract::{CurrentCpuPage, build_page, publish};
///
/// # #[repr(align(8))]
/// # struct Aligned([u8; current_cpu_contract::PAGE_CONTENT_BYTES]);
/// // The kernel's page is a frame; a test's must be given the frame's alignment by hand.
/// let mut bytes = Aligned(build_page());
/// let frame = bytes.0.as_mut_ptr().cast();
/// // SAFETY: `bytes` is a live, 8-aligned buffer of exactly `PAGE_CONTENT_BYTES` for this block,
/// // built by `build_page`, and this thread is its only writer.
/// unsafe { publish(frame, 3) };
/// // SAFETY: as above.
/// let page = unsafe { CurrentCpuPage::new(frame) };
/// assert_eq!(page.cpu(), Ok(3));
/// ```
#[derive(Debug, Clone, Copy)]
pub struct CurrentCpuPage {
    base: *const AtomicU64,
}

// Deliberately neither `Send` nor `Sync`, unlike `moho_abi::counter_frequency::CounterFrequencyPage`:
// this is this thread's answer, and carrying it to another thread carries a wrong one. The raw
// pointer makes the type neither by default.

impl CurrentCpuPage {
    /// Name the current-CPU page mapped at `page`. The page has no safe reader over its bytes:
    /// the kernel writes the CPU word while this thread reads it, so every access is one of the
    /// page's atomic loads, through this pointer.
    ///
    /// # Safety
    ///
    /// `page` must point at a mapped, 8-byte-aligned page of [`WORDS`] words (a page
    /// [`build_page`] wrote, or a zeroed frame, which reads as [`ReadError::Unknown`]), and it
    /// must stay mapped for as long as this value is used. A read-only mapping is enough: a
    /// `CurrentCpuPage` only loads. A kernel maps exactly such a page, read-only, at
    /// [`PAGE_VIRTUAL_ADDRESS`]; see the crate's `BUGS` section for the shape that does not get one.
    ///
    /// Name: ratified 2026-11-19 (UTC). The parameter `page` is provisional, the spelling
    /// `moho_abi::clock::ClockPage::new` has.
    pub const unsafe fn new(page: *const [AtomicU64; WORDS]) -> Self {
        CurrentCpuPage { base: page.cast() }
    }

    /// The word at `index`, or why this page is not one this build reads. The magic is checked on
    /// every call rather than once at startup because the page is one cache line, so the check is
    /// in the line the answer is in and costs a compare rather than a miss.
    fn word(&self, index: usize) -> Result<u64, ReadError> {
        // SAFETY: `new`'s contract: `base` names `WORDS` mapped, aligned atomic words, and every
        // index this crate passes is below `WORDS`. The offset keeps the pointer's provenance, so
        // a checker can tie the load to the page it came from.
        let load = |i: usize| unsafe { &*self.base.add(i) }.load(Ordering::Relaxed);
        let magic = load(MAGIC_WORD_INDEX).to_ne_bytes();
        if magic != MAGIC {
            // The first seven bytes name this page; only the version digit differs.
            if magic[..7] == MAGIC[..7] {
                return Err(ReadError::OtherVersion { digit: magic[7] });
            }
            return Err(ReadError::Unknown);
        }
        Ok(load(index))
    }

    /// How many cores this thread's process may use (the answer a standard library gives for
    /// available parallelism). An allowance the target cannot hold is refused, never truncated.
    /// One load, never written after the page is built, so it needs no ordering.
    ///
    /// # Errors
    ///
    /// [`ReadError::Unknown`] or [`ReadError::OtherVersion`] for a page this build does not read,
    /// [`ReadError::Unset`] for a page built without an allowance, and [`ReadError::OutOfRange`]
    /// for one past `usize`.
    ///
    /// Name: ratified 2026-11-19 (UTC).
    pub fn allowance(&self) -> Result<NonZeroUsize, ReadError> {
        let value = self.word(ALLOWANCE_OFFSET_BYTES / 8)?;
        let allowance = usize::try_from(value).map_err(|_| ReadError::OutOfRange { value })?;
        NonZeroUsize::new(allowance).ok_or(ReadError::Unset)
    }

    /// The scheduler tick's rate in hertz, and so the resolution of every timed wait. A kernel
    /// that checks deadlines only from its tick fires a timer at the first tick at or after its
    /// deadline: a wait asked for 1 ms lasts up to `1 / tick_hertz` seconds. The rate is the
    /// kernel's to choose and it publishes it here, the one page every process on every
    /// architecture has. One load, never written after the page is built.
    ///
    /// # Errors
    ///
    /// [`ReadError::Unknown`] or [`ReadError::OtherVersion`] for a page this build does not read,
    /// and [`ReadError::Unset`] for a page built without a tick.
    ///
    /// Name: ratified 2026-11-19 (UTC).
    pub fn tick_hertz(&self) -> Result<NonZeroU64, ReadError> {
        NonZeroU64::new(self.word(TICK_HERTZ_OFFSET_BYTES / 8)?).ok_or(ReadError::Unset)
    }

    /// Which CPU this thread is running on. Never a fabricated 0: the answer always indexes an
    /// array of [`CPU_ID_BOUND`] elements.
    ///
    /// Two aligned loads and three comparisons, no system call.
    ///
    /// # Errors
    ///
    /// [`ReadError::Unknown`] or [`ReadError::OtherVersion`] for a page this build does not read,
    /// [`ReadError::Unset`] when the thread has never been switched in ([`UNSCHEDULED`]), and
    /// [`ReadError::OutOfRange`] for an id at or past [`CPU_ID_BOUND`].
    ///
    /// Name: ratified 2026-11-19 (UTC).
    pub fn cpu(&self) -> Result<usize, ReadError> {
        match self.word(CPU_WORD_INDEX)? {
            UNSCHEDULED => Err(ReadError::Unset),
            value if value >= CPU_ID_BOUND as u64 => Err(ReadError::OutOfRange { value }),
            cpu => Ok(cpu as usize),
        }
    }
}

/// Why a [`CurrentCpuPage`] reader gave no answer. Each refusal points at a different cause, so a
/// reader can tell a frame nobody prepared from a writer of a newer layout, and both from a word
/// the kernel has not written yet.
///
/// Name: provisional, the form `moho_abi::counter_frequency::ReadError` has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ReadError {
    /// The page does not start with [`MAGIC`] or with a current-CPU magic of another version: a
    /// frame nobody prepared, or a page of another kind.
    Unknown,
    /// The page starts with a current-CPU magic whose version digit is `digit`, not the digit of
    /// this build's [`VERSION`]: a page from a writer of another layout, which this build cannot
    /// read.
    #[non_exhaustive]
    OtherVersion {
        /// The digit the page's magic ends with.
        digit: u8,
    },
    /// The word holds the value that means the kernel has not written it: [`UNSCHEDULED`] for the
    /// CPU, zero for the allowance and the tick.
    Unset,
    /// The word holds a value this build cannot use: a CPU id at or past [`CPU_ID_BOUND`], or an
    /// allowance past `usize`.
    #[non_exhaustive]
    OutOfRange {
        /// The word the page holds.
        value: u64,
    },
}

impl core::fmt::Display for ReadError {
    fn fmt(&self, output: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ReadError::Unknown => output.write_str("the page is not a current-CPU page"),
            ReadError::OtherVersion { digit } => write!(
                output,
                "the page is a current-CPU page of version digit {}, not {}",
                *digit as char, MAGIC[7] as char
            ),
            ReadError::Unset => output.write_str("the kernel has not written the word"),
            ReadError::OutOfRange { value } => {
                write!(
                    output,
                    "the page holds {value}, which this build cannot use"
                )
            }
        }
    }
}

impl core::error::Error for ReadError {}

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
            "the page is not a current-CPU page"
        );
        assert_eq!(
            ReadError::OtherVersion { digit: b'2' }.to_string(),
            "the page is a current-CPU page of version digit 2, not 1"
        );
        assert_eq!(
            ReadError::Unset.to_string(),
            "the kernel has not written the word"
        );
        assert_eq!(
            ReadError::OutOfRange { value: 9 }.to_string(),
            "the page holds 9, which this build cannot use"
        );
        is_an_error(&ReadError::Unknown);
    }

    /// `build_page`'s bytes at the alignment `publish` and `new` require; a bare
    /// `[u8; PAGE_CONTENT_BYTES]` is 1-aligned, and Miri reports the unaligned `&AtomicU64`.
    /// Buffers are reached through `as_mut_ptr`, read-only tests included, because Miri refuses an
    /// `&AtomicU64` over an immutable binding (the crate's BUGS). Every call is a
    /// method that borrows the buffer for exactly that call, the one place the tests argue safety.
    #[repr(C, align(8))]
    struct Aligned([u8; PAGE_CONTENT_BYTES]);

    impl Aligned {
        fn frame(&mut self) -> *mut [AtomicU64; WORDS] {
            self.0.as_mut_ptr().cast()
        }

        /// Store `word` in the CPU word the way a writer built with another bound or an older
        /// layout could, which `publish` refuses in a debug build.
        fn write_cpu_word(&mut self, word: u64) {
            let at = CPU_OFFSET;
            self.0[at..at + 8].copy_from_slice(&word.to_le_bytes());
        }

        fn publish(&mut self, cpu: u64) {
            // SAFETY: `self` is a live, 8-aligned buffer of exactly `PAGE_CONTENT_BYTES`, borrowed
            // mutably for the call, so this thread is its only writer.
            unsafe { publish(self.frame(), cpu) }
        }

        /// [`CurrentCpuPage::cpu`] over this buffer. The page value never leaves the call, so it
        /// cannot outlive the buffer it names.
        fn cpu(&mut self) -> Result<usize, ReadError> {
            // SAFETY: as `publish`; the page is read and dropped while `self` is borrowed.
            unsafe { CurrentCpuPage::new(self.frame()) }.cpu()
        }

        /// [`CurrentCpuPage::allowance`] over this buffer, under `cpu`'s argument.
        fn allowance(&mut self) -> Result<NonZeroUsize, ReadError> {
            // SAFETY: as `cpu`.
            unsafe { CurrentCpuPage::new(self.frame()) }.allowance()
        }

        /// [`CurrentCpuPage::tick_hertz`] over this buffer, under `cpu`'s argument.
        fn tick_hertz(&mut self) -> Result<NonZeroU64, ReadError> {
            // SAFETY: as `cpu`.
            unsafe { CurrentCpuPage::new(self.frame()) }.tick_hertz()
        }
    }

    fn aligned_page() -> Aligned {
        Aligned(build_page())
    }

    /// The round trip: a fresh page, a published core, the id read back the way a mapped frame
    /// would be named.
    #[test]
    fn a_published_cpu_reads_back() {
        let mut bytes = aligned_page();
        bytes.publish(2);
        assert_eq!(bytes.cpu(), Ok(2));
    }

    /// **Zero is an answer, not an absence**, which is the whole reason the unset state is a magic
    /// and a sentinel rather than a zeroed word.
    #[test]
    fn cpu_zero_is_a_real_answer() {
        let mut bytes = aligned_page();
        bytes.publish(0);
        assert_eq!(bytes.cpu(), Ok(0));
    }

    /// A frame nobody prepared reads as unknown, not as CPU 0.
    #[test]
    fn a_zeroed_frame_reads_as_unknown() {
        let mut zeroed = Aligned([0u8; PAGE_CONTENT_BYTES]);
        assert_eq!(zeroed.cpu(), Err(ReadError::Unknown));
    }

    /// A prepared page whose thread has never been switched in reads as unknown, and the sentinel
    /// that makes that true is written by `build_page` rather than left to a zeroed frame.
    #[test]
    fn a_thread_that_never_ran_reads_as_unknown() {
        let mut bytes = aligned_page();
        assert_eq!(
            &bytes.0[CPU_OFFSET..CPU_OFFSET + 8],
            &UNSCHEDULED.to_le_bytes()
        );
        assert_eq!(bytes.cpu(), Err(ReadError::Unset));
    }

    /// An unrecognized magic refuses the answer even when the word after it is a plausible core
    /// id: the magic check runs first, the discipline `moho_abi::counter_frequency`'s equivalent
    /// test pins.
    #[test]
    fn an_unrecognized_magic_reads_as_unknown() {
        let mut bytes = aligned_page();
        bytes.0[MAGIC_OFFSET_BYTES] ^= 0xff;
        bytes.publish(1);
        assert_eq!(bytes.cpu(), Err(ReadError::Unknown));
        assert_eq!(bytes.allowance(), Err(ReadError::Unknown));
        assert_eq!(bytes.tick_hertz(), Err(ReadError::Unknown));
    }

    /// A magic that matches in all but its version digit is a refusal of its own, naming the
    /// digit, so a reader can tell a newer kernel's page from a frame nobody prepared.
    #[test]
    fn a_magic_of_another_version_is_its_own_refusal() {
        let mut bytes = Aligned(build_page_with(NonZeroU64::new(4), NonZeroU64::new(100)));
        bytes.publish(1);
        bytes.0[MAGIC_OFFSET_BYTES + 7] = b'2';
        let refused = ReadError::OtherVersion { digit: b'2' };
        assert_eq!(bytes.cpu(), Err(refused));
        assert_eq!(bytes.allowance(), Err(refused));
        assert_eq!(bytes.tick_hertz(), Err(refused));
    }

    /// Publishing twice is what a migration looks like from this page's side: the second write
    /// wins and nothing carries over from the first.
    #[test]
    fn a_migration_overwrites_rather_than_accumulates() {
        let mut bytes = aligned_page();
        bytes.publish(3);
        bytes.publish(1);
        assert_eq!(bytes.cpu(), Ok(1));
    }

    /// Every CPU id this kernel can hand out survives the round trip, including the top of the
    /// range, so a sentinel chosen badly (say `CPU_ID_BOUND`) would fail here.
    #[test]
    fn every_id_in_the_bound_round_trips() {
        let mut bytes = aligned_page();
        for id in 0..CPU_ID_BOUND {
            bytes.publish(id as u64);
            assert_eq!(bytes.cpu(), Ok(id));
        }
    }

    /// An id one below the bound is accepted and an id at the bound is refused, so a writer built
    /// with a larger bound degrades to "unknown" instead of handing out an index past the array.
    #[test]
    fn an_id_past_the_bound_reads_as_unknown() {
        let mut bytes = aligned_page();
        bytes.publish(CPU_ID_BOUND as u64 - 1);
        assert_eq!(bytes.cpu(), Ok(CPU_ID_BOUND - 1));
        for value in [CPU_ID_BOUND as u64, CPU_ID_BOUND as u64 + 1] {
            bytes.write_cpu_word(value);
            assert_eq!(bytes.cpu(), Err(ReadError::OutOfRange { value }));
        }
        bytes.write_cpu_word(UNSCHEDULED);
        assert_eq!(bytes.cpu(), Err(ReadError::Unset));
    }

    /// **The allowance reads back, and a page built without one has no answer**, which is what keeps
    /// a standard library's available parallelism from fabricating a count on a page nobody gave one.
    #[test]
    fn the_allowance_reads_back_and_none_is_unknown() {
        let mut with = Aligned(build_page_with(NonZeroU64::new(4), NonZeroU64::new(100)));
        let mut without = aligned_page();
        assert_eq!(with.allowance().map(|n| n.get()), Ok(4));
        assert_eq!(without.allowance(), Err(ReadError::Unset));
        assert_eq!(
            with.cpu(),
            Err(ReadError::Unset),
            "an allowance is not a CPU"
        );
    }

    /// **The tick reads back from its own word, and a page built without one has no answer**, so
    /// a reader never divides a counter by a fabricated zero, and never takes the allowance for it.
    #[test]
    fn the_tick_reads_back_and_none_is_unknown() {
        let mut with = Aligned(build_page_with(NonZeroU64::new(4), NonZeroU64::new(100)));
        let mut without = Aligned(build_page_with(NonZeroU64::new(4), None));
        assert_eq!(with.tick_hertz().map(|n| n.get()), Ok(100));
        assert_eq!(without.tick_hertz(), Err(ReadError::Unset));
        let mut zeroed = aligned_page();
        assert_eq!(zeroed.tick_hertz(), Err(ReadError::Unset));
    }

    /// Every thread page slot is inside `PROCESS_PAGES`, slot 0 is the page every thread read
    /// before 812, and there is no slot past the band.
    #[test]
    fn the_thread_page_slots_fill_the_process_pages_band() {
        assert_eq!(thread_page_virtual_address(0), Some(PAGE_VIRTUAL_ADDRESS));
        for k in 0..THREAD_PAGE_SLOTS {
            let virtual_address = thread_page_virtual_address(k).unwrap();
            assert!(moho_abi::layout::PROCESS_PAGES.contains(virtual_address));
        }
        assert_eq!(thread_page_virtual_address(THREAD_PAGE_SLOTS), None);
        assert_eq!(THREAD_PAGE_SLOTS, 16);
        // One page apart, so no two threads share a slot's page.
        assert_eq!(
            thread_page_virtual_address(1),
            Some(PAGE_VIRTUAL_ADDRESS - moho_abi::layout::PAGE_BYTES)
        );
    }

    /// The magic is the one every published program's standard library compares, so a change to it
    /// is a break that no reader built from this crate would notice, since each takes its copy from
    /// here: only a program built earlier does.
    #[test]
    fn the_magic_is_the_one_published_programs_compare() {
        assert_eq!(&MAGIC, b"CURRCPU1");
        assert_eq!(VERSION, 1 << 16);
    }

    /// The layout constants do not overlap and the page fits in one frame and one cache line,
    /// pinned so a mutant swapping an offset is caught here rather than by a wrong core id on real
    /// hardware. The shape `moho_abi::counter_frequency`'s `the_layout_offsets_do_not_overlap` uses.
    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn the_layout_offsets_do_not_overlap() {
        assert_eq!(CPU_OFFSET_BYTES, 8);
        assert_eq!(ALLOWANCE_OFFSET_BYTES, 16);
        assert_eq!(TICK_HERTZ_OFFSET_BYTES, 24);
        assert_eq!(PAGE_CONTENT_BYTES, 32);
        assert_eq!(WORDS, 4);
        assert!(
            PAGE_CONTENT_BYTES <= 64,
            "the page must fit in one cache line"
        );
        assert!(PAGE_CONTENT_BYTES < 4096, "the page must fit in one frame");
    }

    /// **The page shares the stack's last-level table**, which is what makes the mapping cost only
    /// its leaf. A 4 KiB-granule L3 covers 2 MiB on all three architectures, so two addresses share
    /// one when they agree above bit 21.
    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn the_page_shares_the_stacks_last_level_table() {
        assert_eq!(PAGE_VIRTUAL_ADDRESS % 4096, 0);
        assert!(moho_abi::layout::PROCESS_PAGES.contains(PAGE_VIRTUAL_ADDRESS));
        assert_eq!(
            PAGE_VIRTUAL_ADDRESS >> 21,
            moho_abi::layout::STACK_TOP_PAGE_VIRTUAL_ADDRESS >> 21,
            "not in the stack's 2 MiB, so the mapping buys an L3 of its own"
        );
    }
}

/// Machine-checked proofs, run with `cargo kani`. The reader's decisions are the magic compare, the
/// sentinel and the bound; the writer's one promise is that the reader gets its words back. No proof
/// covers the caller's promise that the address names a mapped page, which Kani cannot see.
#[cfg(kani)]
mod verification {
    use super::*;

    /// A frame at the alignment the reader requires.
    #[repr(C, align(8))]
    struct Aligned([u8; PAGE_CONTENT_BYTES]);

    fn word(bytes: &[u8; PAGE_CONTENT_BYTES], at: usize) -> u64 {
        let mut raw = [0u8; 8];
        raw.copy_from_slice(&bytes[at..at + 8]);
        u64::from_le_bytes(raw)
    }

    /// Falsification: replayable `crates/current_cpu_contract/falsifications/verification.the_readers_answer_only_what_the_page_holds.patch`
    /// **Each reader answers `Ok` exactly when the magic matches and its word is a real answer**,
    /// over every 32-byte frame: the CPU when it is neither the sentinel nor at or past the bound,
    /// the allowance and the tick when they are nonzero.
    #[kani::proof]
    fn the_readers_answer_only_what_the_page_holds() {
        let mut frame = Aligned(kani::any());
        let bytes = frame.0;
        // SAFETY: `frame` is a live, 8-aligned buffer of exactly `PAGE_CONTENT_BYTES`.
        let page = unsafe { CurrentCpuPage::new(frame.0.as_mut_ptr().cast()) };
        let magic_matches = bytes[..8] == MAGIC;
        let cpu = word(&bytes, CPU_OFFSET);
        let allowance = word(&bytes, ALLOWANCE_OFFSET_BYTES);
        let tick = word(&bytes, TICK_HERTZ_OFFSET_BYTES);
        if magic_matches && cpu != UNSCHEDULED && cpu < CPU_ID_BOUND as u64 {
            assert_eq!(page.cpu(), Ok(cpu as usize));
        } else {
            assert!(page.cpu().is_err());
        }
        if magic_matches && allowance != 0 {
            assert_eq!(page.allowance().map(|n| n.get() as u64), Ok(allowance));
        } else {
            assert!(page.allowance().is_err());
        }
        if magic_matches && tick != 0 {
            assert_eq!(page.tick_hertz().map(NonZeroU64::get), Ok(tick));
        } else {
            assert!(page.tick_hertz().is_err());
        }
    }

    /// Falsification: replayable `crates/current_cpu_contract/falsifications/verification.a_built_page_reads_back_its_words.patch`
    /// **A built page reads back its allowance and tick, and reads the CPU as unknown**, for every
    /// pair of values, absent or not.
    #[kani::proof]
    fn a_built_page_reads_back_its_words() {
        let allowance = NonZeroU64::new(kani::any());
        let tick = NonZeroU64::new(kani::any());
        let mut frame = Aligned(build_page_with(allowance, tick));
        // SAFETY: `frame` is a live, 8-aligned buffer of exactly `PAGE_CONTENT_BYTES`.
        let page = unsafe { CurrentCpuPage::new(frame.0.as_mut_ptr().cast()) };
        assert_eq!(
            page.allowance().map(|n| n.get() as u64).ok(),
            allowance.map(NonZeroU64::get)
        );
        assert_eq!(page.tick_hertz().ok(), tick);
        assert_eq!(page.cpu(), Err(ReadError::Unset));
    }
}
