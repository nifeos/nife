//! **The boot information page**: one read-only page on which a kernel names every device it hands
//! its first process, by kind, with the slots of the capabilities it granted for it, and the boot
//! facts that are not objects, such as whether the CPU has a seed instruction. The kernel writes the
//! page once, before the first process exists, and grants it at a fixed slot; the first process
//! reads its devices from it instead of knowing a slot number per device. This crate is the page's
//! one definition for the writer and the reader.
//!
//! The page is a [header](HEADER_BYTES) and then up to [`MAXIMUM_RECORDS`] [`Record`]s, each a
//! [`Kind`], an instance number, a value word and up to three capability references by [`Role`]. An
//! absent device has no record. A fact is a record with no references. A reader takes the kinds it
//! knows and skips the rest, so a later kernel may add kinds without breaking an earlier reader.
//!
//! The page is part of nife's binary interface under §323 (the binary interface): its layout, its
//! [`MAGIC`] and every [`Kind`] number are a wire format between the kernel and the progenitor, two
//! binaries built apart. A kind number is never reused.
//!
//! A [`Kind`] here is not a `startup_page_contract::WindowKind`. The startup page lists the windows
//! a spawner mapped into a process, by address; this page lists the capabilities the kernel granted
//! the first process, by slot. The two pages are separate stages, and their numbers are separate
//! spaces. See `nifeos/record:design/roadmap/1190-the-progenitor-reads-its-devices-from-a-boot-information-page.md`.

//! # BUGS
//!
//! - One page bounds the records at [`MAXIMUM_RECORDS`]. A machine with more devices than that is a
//!   new layout with a continuation, and a new [`VERSION`].
//! - A reference carries a page count but nothing checks it against the capability in its slot: the
//!   reader trusts its one writer, the kernel, for both.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page. `boot_information`
//! is seL4's word for the same page (`seL4_BootInfo`), and the page describes the machine's boot;
//! `_contract` is the family suffix.

#![no_std]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeExample;

/// The page's first eight bytes: ASCII, unpadded, the shape the sibling pages' magics use. The last
/// byte is the layout's [`VERSION`] as a digit, so [`read_page`] can tell another layout of this
/// page from a page that is not this one.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page. Its value
/// `BOOTINF1` is a wire value.
pub const MAGIC: [u8; 8] = *b"BOOTINF1";

/// The page layout's version, the digit [`MAGIC`] carries. A layout break bumps this and re-mints
/// the magic in one change; a new [`Kind`] is not a layout break.
///
/// Name: provisional. The name every contract crate uses for its layout version.
pub const VERSION: u32 = 1;

/// This interface's identity in a program's `INTERFACES` note: 26, naming the boot information
/// page. The number is this interface's for good: no other interface takes it, and a format change
/// is a new version, never a new number.
///
/// Name: provisional. The name every contract crate uses for its interface identity.
pub const INTERFACE_ID: u64 = 26;

/// The page's size in bytes: one frame.
///
/// Name: provisional.
pub const PAGE_BYTES: usize = 4096;

/// The header's size in bytes: [`MAGIC`], then the record count as a little-endian `u32`, then four
/// reserved bytes the writer leaves zero and the reader ignores.
///
/// Name: provisional.
pub const HEADER_BYTES: usize = 16;

/// One record's size in bytes: the kind and the instance as little-endian `u32`s, the value as a
/// little-endian `u64`, then [`ROLES`] references of a slot and a page count, each a little-endian
/// `u32`.
///
/// Name: provisional.
pub const RECORD_BYTES: usize = 16 + ROLES * 8;

/// How many records one page holds: 102.
///
/// Name: provisional.
pub const MAXIMUM_RECORDS: usize = (PAGE_BYTES - HEADER_BYTES) / RECORD_BYTES;

/// How many capability references a record holds, one per [`Role`].
///
/// Name: provisional.
pub const ROLES: usize = 3;

const COUNT_OFFSET: usize = MAGIC.len();
/// The slot word of a reference the record does not hold. No capability table has this many slots.
const NO_SLOT: u32 = u32::MAX;

/// **What a record describes**: a device by its model, or a boot fact. A number in this crate,
/// never reused; 0 is no kind, so a zeroed record names nothing.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kind(pub u32);

impl Kind {
    /// A fact: the CPU has a seed instruction. The value is one of [`seed_instruction`]'s. Absent
    /// on a CPU without one.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const SEED_INSTRUCTION: Kind = Kind(1);
    /// The console's serial port, a universal asynchronous receiver-transmitter (UART): its
    /// registers (a register page, or on `x86_64` a `PortRange`) and its receive interrupt.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const CONSOLE_SERIAL_PORT: Kind = Kind(2);
    /// A virtio entropy device: its transport, interrupt and one direct memory access (DMA) page.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const VIRTUAL_IO_ENTROPY: Kind = Kind(3);
    /// A virtio network card: its transport, interrupt and one DMA page.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const VIRTUAL_IO_NETWORK: Kind = Kind(4);
    /// A virtio graphics device: its transport, interrupt and whole DMA run.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const VIRTUAL_IO_GRAPHICS: Kind = Kind(5);
    /// A virtio graphics device's scanout surface, the tail of its DMA run, as its own DMA
    /// reference.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const GRAPHICS_SURFACE: Kind = Kind(6);
    /// A virtio keyboard: its transport, interrupt and one DMA page.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const VIRTUAL_IO_KEYBOARD: Kind = Kind(7);
    /// A virtio disk: its transport, interrupt and DMA run. The instance is the disk's index on the
    /// bus, so instance 0 is the boot self-test's disk and instance 1 the file system's.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const VIRTUAL_IO_BLOCK: Kind = Kind(8);
    /// A Non-Volatile Memory Express controller: its first base address register's page and its
    /// DMA run.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const NON_VOLATILE_MEMORY_EXPRESS_CONTROLLER: Kind = Kind(9);
    /// The same controller's doorbell page, as its own register reference.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const NON_VOLATILE_MEMORY_EXPRESS_DOORBELLS: Kind = Kind(10);
    /// Arm's PrimeCell real-time clock: its register page.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const PRIME_CELL_REAL_TIME_CLOCK: Kind = Kind(11);
    /// A Goldfish real-time clock's register page.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const GOLDFISH_REAL_TIME_CLOCK: Kind = Kind(12);
    /// An x86 machine's real-time clock, in its complementary metal-oxide semiconductor (CMOS)
    /// memory: a `PortRange` over its two ports.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const COMPLEMENTARY_METAL_OXIDE_SEMICONDUCTOR_REAL_TIME_CLOCK: Kind = Kind(13);
    /// **A device the kernel granted direct**: a virtio function whose register window the holder
    /// maps itself. One record per such device, `instance` counting them; the value is
    /// [`hand_off_value`] of the device's own kind and instance. The register reference is the
    /// `DeviceFrame` run over the whole window, its pages the run's length; the direct memory
    /// access reference is the page frame over the device handoff record; the interrupt reference
    /// is absent. The device's own record carries its interrupt and its DMA run, with its register
    /// reference absent: a reader that does not know this kind sees no complete device, never a
    /// `DeviceFrame` where it expects a `VirtualIo` capability. A virtio device with no record of
    /// this kind is mediated.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
    pub const DEVICE_HAND_OFF: Kind = Kind(14);
}

/// The value of the [`Kind::DEVICE_HAND_OFF`] record for the device of `kind` and `instance`: the
/// kind in the high 32 bits, the instance in the low 32.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
pub const fn hand_off_value(kind: Kind, instance: u32) -> u64 {
    (kind.0 as u64) << 32 | instance as u64
}

/// The values of a [`Kind::SEED_INSTRUCTION`] record: which instruction the CPU has.
///
/// Name: provisional.
pub mod seed_instruction {
    /// `x86_64`'s `RDSEED`, read random seed.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const READ_RANDOM_SEED: u64 = 1;
    /// aarch64's `RNDRRS`, a random number from a freshly reseeded generator (`FEAT_RNG`).
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const FRESHLY_SEEDED_RANDOM_NUMBER: u64 = 2;

    /// The one seed instruction this architecture's `entropy` program can execute, or `None` on an
    /// architecture with neither. The kernel writes this value when the CPU has the instruction,
    /// and the progenitor builds `entropy` in instruction mode only on this value: any other value
    /// names an instruction the program would trap on here.
    ///
    /// Name: provisional, minted 2026-11-30 (UTC) by lane/811-progenitor-entropy.
    pub const NATIVE: Option<u64> = if cfg!(target_arch = "x86_64") {
        Some(READ_RANDOM_SEED)
    } else if cfg!(target_arch = "aarch64") {
        Some(FRESHLY_SEEDED_RANDOM_NUMBER)
    } else {
        None
    };
}

/// **Which of a record's three references a capability is.** The order is the layout's.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The device's registers: a register page or run, a virtio transport or a `PortRange`.
    Registers = 0,
    /// The device's `Interrupt` capability. The slot names the interrupt; there is no hardware
    /// number on the page.
    Interrupt = 1,
    /// The device's DMA page or run.
    DirectMemoryAccess = 2,
}

/// **One capability a record names**: the slot it sits in, and how many pages it covers (0 for a
/// capability that is not a run of pages).
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reference {
    /// The slot in the first process's capability table.
    pub slot: u32,
    /// The pages it names, or 0.
    pub pages: u32,
}

/// **One device or fact**, as the page carries it.
///
/// # Examples
///
/// ```
/// use boot_information_contract::{Kind, Record, Role};
///
/// let serial_port = Record::new(Kind::CONSOLE_SERIAL_PORT, 0, 0)
///     .with(Role::Registers, 7, 1)
///     .with(Role::Interrupt, 8, 0);
/// assert_eq!(serial_port.slot(Role::Interrupt), Some(8));
/// assert_eq!(serial_port.slot(Role::DirectMemoryAccess), None);
/// ```
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record {
    /// What the record describes.
    pub kind: Kind,
    /// Which of several devices of one kind, from 0.
    pub instance: u32,
    /// The kind's one word of data, or 0.
    pub value: u64,
    /// The capabilities, indexed by [`Role`].
    pub references: [Option<Reference>; ROLES],
}

impl Record {
    /// A record of `kind` with no references.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const fn new(kind: Kind, instance: u32, value: u64) -> Record {
        Record {
            kind,
            instance,
            value,
            references: [None; ROLES],
        }
    }

    /// This record with `role` naming `slot`, covering `pages`.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    #[must_use]
    pub const fn with(mut self, role: Role, slot: u32, pages: u32) -> Record {
        self.references[role as usize] = Some(Reference { slot, pages });
        self
    }

    /// The reference in `role`, if the record holds one.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const fn reference(&self, role: Role) -> Option<Reference> {
        self.references[role as usize]
    }

    /// The slot in `role` as a capability address, if the record holds one.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub const fn slot(&self, role: Role) -> Option<u64> {
        match self.references[role as usize] {
            Some(r) => Some(r.slot as u64),
            None => None,
        }
    }

    fn encode(&self, out: &mut [u8; RECORD_BYTES]) {
        out[0..4].copy_from_slice(&self.kind.0.to_le_bytes());
        out[4..8].copy_from_slice(&self.instance.to_le_bytes());
        out[8..16].copy_from_slice(&self.value.to_le_bytes());
        for (role, reference) in self.references.iter().enumerate() {
            let (slot, pages) = reference.map_or((NO_SLOT, 0), |r| (r.slot, r.pages));
            let at = 16 + role * 8;
            out[at..at + 4].copy_from_slice(&slot.to_le_bytes());
            out[at + 4..at + 8].copy_from_slice(&pages.to_le_bytes());
        }
    }

    fn decode(bytes: &[u8; RECORD_BYTES]) -> Record {
        let mut references = [None; ROLES];
        for (role, reference) in references.iter_mut().enumerate() {
            let at = 16 + role * 8;
            let slot = word(bytes, at);
            if slot != NO_SLOT {
                *reference = Some(Reference {
                    slot,
                    pages: word(bytes, at + 4),
                });
            }
        }
        Record {
            kind: Kind(word(bytes, 0)),
            instance: word(bytes, 4),
            value: u64::from_le_bytes([
                bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14],
                bytes[15],
            ]),
            references,
        }
    }
}

/// The little-endian `u32` at `at`; `at + 4` is inside the record for every caller.
fn word(bytes: &[u8; RECORD_BYTES], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// **Why a [`Writer`] could not write.**
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteRefused {
    /// The buffer is shorter than [`HEADER_BYTES`].
    ShortPage,
    /// The buffer holds no more records, or [`MAXIMUM_RECORDS`] are written.
    Full,
    /// A reference names slot `u32::MAX`, the word that means no reference.
    NoSuchSlot,
}

/// **Writes a page**: the header when made, then one record per [`push`](Writer::push), keeping the
/// count in the header current, so the page reads correctly after every push.
///
/// # Examples
///
/// ```
/// use boot_information_contract::{Kind, Record, Writer, read_page, seed_instruction};
///
/// let mut page = [0u8; 4096];
/// let mut writer = Writer::new(&mut page).unwrap();
/// let seed = seed_instruction::READ_RANDOM_SEED;
/// writer.push(&Record::new(Kind::SEED_INSTRUCTION, 0, seed)).unwrap();
/// let read = read_page(&page).unwrap();
/// assert_eq!(read.find(Kind::SEED_INSTRUCTION, 0).unwrap().value, seed);
/// ```
///
/// Name: provisional.
pub struct Writer<'a> {
    page: &'a mut [u8],
    count: usize,
}

impl<'a> Writer<'a> {
    /// Write an empty page's header into `page`, which the writer zeroed. Refuses a buffer shorter
    /// than [`HEADER_BYTES`].
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub fn new(page: &'a mut [u8]) -> Result<Writer<'a>, WriteRefused> {
        let Some(header) = page.get_mut(..HEADER_BYTES) else {
            return Err(WriteRefused::ShortPage);
        };
        header[..COUNT_OFFSET].copy_from_slice(&MAGIC);
        header[COUNT_OFFSET..].fill(0);
        Ok(Writer { page, count: 0 })
    }

    /// Append `record`. Refuses a full page and a reference to slot `u32::MAX`; on a refusal the
    /// page is unchanged.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub fn push(&mut self, record: &Record) -> Result<(), WriteRefused> {
        if record
            .references
            .iter()
            .flatten()
            .any(|r| r.slot == NO_SLOT)
        {
            return Err(WriteRefused::NoSuchSlot);
        }
        let at = HEADER_BYTES + self.count * RECORD_BYTES;
        let Some(out) = self.page.get_mut(at..at + RECORD_BYTES) else {
            return Err(WriteRefused::Full);
        };
        if self.count == MAXIMUM_RECORDS {
            return Err(WriteRefused::Full);
        }
        let mut bytes = [0u8; RECORD_BYTES];
        record.encode(&mut bytes);
        out.copy_from_slice(&bytes);
        self.count += 1;
        let count = self.count as u32;
        self.page[COUNT_OFFSET..COUNT_OFFSET + 4].copy_from_slice(&count.to_le_bytes());
        Ok(())
    }

    /// How many records are written.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub fn count(&self) -> usize {
        self.count
    }
}

/// **Why [`read_page`] refused a page.** Each refusal names a different fault. The progenitor,
/// the only reader, learns its console from this page, so it has no line to print a refusal on and
/// stops; the variants are for tests and a debugger.
///
/// Name: provisional.
#[doc(alias = "Refusal")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Fewer than [`HEADER_BYTES`] bytes: `length_bytes` is how many there were.
    ShortPage {
        /// How many bytes the reader handed over.
        length_bytes: usize,
    },
    /// The first seven bytes are not [`MAGIC`]'s: a zeroed frame, or a page that is not this one.
    NotThisPage,
    /// [`MAGIC`]'s first seven bytes with another version byte: a layout this reader does not know.
    UnsupportedVersion {
        /// The version byte the page carries.
        byte: u8,
    },
    /// The header counts more records than [`MAXIMUM_RECORDS`] or than the buffer holds.
    TooManyRecords {
        /// The count the header carries.
        count: u32,
    },
}

/// **A page [`read_page`] admitted**: its records, in the order the writer pushed them.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy)]
pub struct Page<'a> {
    records: &'a [[u8; RECORD_BYTES]],
}

impl<'a> Page<'a> {
    /// How many records the page carries.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether the page carries no records.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Every record, known kinds and unknown alike; a reader skips the kinds it does not know.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub fn records(&self) -> impl Iterator<Item = Record> + 'a {
        self.records.iter().map(Record::decode)
    }

    /// The first record of `kind` and `instance`, if the page carries one.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page.
    pub fn find(&self, kind: Kind, instance: u32) -> Option<Record> {
        self.records()
            .find(|r| r.kind == kind && r.instance == instance)
    }
}

/// **Read a boot information page**, or say why not. `bytes` is the page as the reader mapped it;
/// bytes past the last record are ignored. Refuses a short buffer, a page without the magic,
/// another layout version and a count the buffer cannot hold ([`Refused`]), in that order.
///
/// # Examples
///
/// ```
/// use boot_information_contract::{Refused, read_page};
///
/// assert_eq!(read_page(&[0u8; 4096]).unwrap_err(), Refused::NotThisPage);
/// ```
///
/// Name: provisional.
pub fn read_page(bytes: &[u8]) -> Result<Page<'_>, Refused> {
    let Some((header, body)) = bytes.split_at_checked(HEADER_BYTES) else {
        return Err(Refused::ShortPage {
            length_bytes: bytes.len(),
        });
    };
    let version_at = MAGIC.len() - 1;
    if header[..version_at] != MAGIC[..version_at] {
        return Err(Refused::NotThisPage);
    }
    if header[version_at] != MAGIC[version_at] {
        return Err(Refused::UnsupportedVersion {
            byte: header[version_at],
        });
    }
    let count = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
    let (records, _) = body.as_chunks::<RECORD_BYTES>();
    match records.get(..count as usize) {
        Some(records) if count as usize <= MAXIMUM_RECORDS => Ok(Page { records }),
        _ => Err(Refused::TooManyRecords { count }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page_with(records: &[Record]) -> [u8; PAGE_BYTES] {
        let mut page = [0u8; PAGE_BYTES];
        let mut writer = Writer::new(&mut page).unwrap();
        for record in records {
            writer.push(record).unwrap();
        }
        page
    }

    #[test]
    fn the_layout_fits_one_frame() {
        assert_eq!(RECORD_BYTES, 40);
        assert_eq!(MAXIMUM_RECORDS, 102);
        assert_eq!(MAGIC[7], b'0' + VERSION as u8);
    }

    #[test]
    fn a_hand_off_value_is_the_kind_above_the_instance() {
        assert_eq!(
            hand_off_value(Kind::VIRTUAL_IO_BLOCK, 3),
            0x0000_0008_0000_0003
        );
        assert_eq!(
            hand_off_value(Kind::DEVICE_HAND_OFF, u32::MAX),
            0x0000_000e_ffff_ffff
        );
    }

    #[test]
    fn the_bytes_are_the_wire_format() {
        let record = Record::new(Kind::VIRTUAL_IO_BLOCK, 1, 0x0102_0304_0506_0708)
            .with(Role::Registers, 9, 1)
            .with(Role::DirectMemoryAccess, 11, 17);
        let page = page_with(&[record]);
        assert_eq!(&page[..8], b"BOOTINF1");
        assert_eq!(&page[8..16], &[1, 0, 0, 0, 0, 0, 0, 0]);
        let r = &page[16..56];
        assert_eq!(&r[0..4], &[8, 0, 0, 0]);
        assert_eq!(&r[4..8], &[1, 0, 0, 0]);
        assert_eq!(&r[8..16], &[8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(&r[16..24], &[9, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(&r[24..32], &[0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0]);
        assert_eq!(&r[32..40], &[11, 0, 0, 0, 17, 0, 0, 0]);
        assert!(page[56..].iter().all(|&b| b == 0));
    }

    #[test]
    fn an_unknown_kind_still_reads_and_the_known_ones_beside_it() {
        let unknown = Record::new(Kind(0x7fff_0001), 0, 42).with(Role::Registers, 3, 1);
        let serial_port = Record::new(Kind::CONSOLE_SERIAL_PORT, 0, 0)
            .with(Role::Registers, 7, 1)
            .with(Role::Interrupt, 8, 0);
        let page = page_with(&[unknown, serial_port]);
        let read = read_page(&page).unwrap();
        assert_eq!(read.len(), 2);
        assert_eq!(read.records().next(), Some(unknown));
        assert_eq!(read.find(Kind::CONSOLE_SERIAL_PORT, 0), Some(serial_port));
        assert_eq!(read.find(Kind::CONSOLE_SERIAL_PORT, 1), None);
    }

    #[test]
    fn a_fact_has_no_references() {
        let fact = Record::new(
            Kind::SEED_INSTRUCTION,
            0,
            seed_instruction::FRESHLY_SEEDED_RANDOM_NUMBER,
        );
        let page = page_with(&[fact]);
        let read = read_page(&page)
            .unwrap()
            .find(Kind::SEED_INSTRUCTION, 0)
            .unwrap();
        assert_eq!(read.value, seed_instruction::FRESHLY_SEEDED_RANDOM_NUMBER);
        assert_eq!(read.references, [None; ROLES]);
    }

    #[test]
    fn a_value_with_its_high_bits_set_reads_back() {
        let record = Record::new(Kind::VIRTUAL_IO_NETWORK, 0x8000_0001, 0xfedc_ba98_7654_3210)
            .with(Role::Interrupt, 0x8000_0000, 0xffff_ffff);
        let page = page_with(&[record]);
        let read = read_page(&page).unwrap();
        assert_eq!(read.records().next(), Some(record));
        let r = read.find(Kind::VIRTUAL_IO_NETWORK, 0x8000_0001).unwrap();
        assert_eq!(r.value, 0xfedc_ba98_7654_3210);
        assert_eq!(r.reference(Role::Registers), None);
        assert_eq!(
            r.reference(Role::Interrupt),
            Some(Reference {
                slot: 0x8000_0000,
                pages: 0xffff_ffff
            })
        );
        assert_eq!(r.reference(Role::DirectMemoryAccess), None);
    }

    #[test]
    fn a_page_is_empty_only_without_records() {
        assert!(read_page(&page_with(&[])).unwrap().is_empty());
        let fact = Record::new(Kind::SEED_INSTRUCTION, 0, 1);
        assert!(!read_page(&page_with(&[fact])).unwrap().is_empty());
        assert!(
            !read_page(&page_with(&[fact; MAXIMUM_RECORDS]))
                .unwrap()
                .is_empty()
        );
    }

    /// A reader may hand over more than one frame (bytes past the records are ignored), so the
    /// buffer's length alone does not bound the count.
    #[test]
    fn a_count_past_one_frame_is_refused_in_a_longer_buffer() {
        let mut buffer = [0u8; 2 * PAGE_BYTES];
        buffer[..PAGE_BYTES].copy_from_slice(&page_with(&[]));
        let count = MAXIMUM_RECORDS as u32 + 1;
        buffer[8..12].copy_from_slice(&count.to_le_bytes());
        assert_eq!(
            read_page(&buffer).unwrap_err(),
            Refused::TooManyRecords { count }
        );
        buffer[8..12].copy_from_slice(&(MAXIMUM_RECORDS as u32).to_le_bytes());
        assert_eq!(read_page(&buffer).unwrap().len(), MAXIMUM_RECORDS);
    }

    #[test]
    fn each_refusal_names_its_fault() {
        assert_eq!(
            read_page(&[0u8; 15]).unwrap_err(),
            Refused::ShortPage { length_bytes: 15 }
        );
        assert_eq!(
            read_page(&[0u8; PAGE_BYTES]).unwrap_err(),
            Refused::NotThisPage
        );
        let mut page = page_with(&[]);
        page[7] = b'2';
        assert_eq!(
            read_page(&page).unwrap_err(),
            Refused::UnsupportedVersion { byte: b'2' }
        );
        let mut page = page_with(&[]);
        page[8..12].copy_from_slice(&103u32.to_le_bytes());
        assert_eq!(
            read_page(&page).unwrap_err(),
            Refused::TooManyRecords { count: 103 }
        );
        let page = page_with(&[Record::new(Kind::SEED_INSTRUCTION, 0, 1)]);
        assert_eq!(
            read_page(&page[..HEADER_BYTES + RECORD_BYTES - 1]).unwrap_err(),
            Refused::TooManyRecords { count: 1 }
        );
    }

    #[test]
    fn the_writer_refuses_a_full_page_and_the_empty_slot_word() {
        let mut page = [0u8; PAGE_BYTES];
        let mut writer = Writer::new(&mut page).unwrap();
        let fact = Record::new(Kind::SEED_INSTRUCTION, 0, 1);
        for written in 1..=MAXIMUM_RECORDS {
            writer.push(&fact).unwrap();
            assert_eq!(writer.count(), written);
        }
        assert_eq!(writer.push(&fact), Err(WriteRefused::Full));
        let bad = fact.with(Role::Registers, u32::MAX, 1);
        let mut page = [0u8; PAGE_BYTES];
        let mut writer = Writer::new(&mut page).unwrap();
        assert_eq!(writer.push(&bad), Err(WriteRefused::NoSuchSlot));
        assert_eq!(writer.count(), 0);
        assert_eq!(
            Writer::new(&mut [0u8; 8]).err(),
            Some(WriteRefused::ShortPage)
        );
        assert_eq!(
            read_page(&page_with(&[fact; MAXIMUM_RECORDS]))
                .unwrap()
                .len(),
            MAXIMUM_RECORDS
        );
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// The reader is total. For any bytes at all, `read_page` refuses them or yields no more
    /// records than the header counts and the buffer holds, each decoded without an index leaving
    /// the buffer. The first process reads this page before it can report anything but a trap, so
    /// a panic here is a boot that dies without a word.
    /// Falsification: replayable `crates/boot_information_contract/falsifications/proofs.no_page_makes_the_reader_panic.patch`
    #[kani::proof]
    #[kani::unwind(9)]
    fn no_page_makes_the_reader_panic() {
        let bytes: [u8; HEADER_BYTES + 2 * RECORD_BYTES] = kani::any();
        let length: usize = kani::any();
        kani::assume(length <= bytes.len());
        if let Ok(page) = read_page(&bytes[..length]) {
            let count = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
            assert!(page.len() == count);
            assert!(HEADER_BYTES + count * RECORD_BYTES <= length);
            let mut seen = 0;
            for _ in page.records() {
                seen += 1;
            }
            assert!(seen == count);
        }
    }

    /// Any record the writer accepts reads back equal, field for field, so the writer and the
    /// reader agree on every offset of the layout.
    /// Falsification: replayable `crates/boot_information_contract/falsifications/proofs.a_written_record_reads_back_equal.patch`
    #[kani::proof]
    #[kani::unwind(9)]
    fn a_written_record_reads_back_equal() {
        let mut references = [None; ROLES];
        for reference in references.iter_mut() {
            if kani::any() {
                *reference = Some(Reference {
                    slot: kani::any(),
                    pages: kani::any(),
                });
            }
        }
        let record = Record {
            kind: Kind(kani::any()),
            instance: kani::any(),
            value: kani::any(),
            references,
        };
        let mut page = [0u8; HEADER_BYTES + RECORD_BYTES];
        let mut writer = Writer::new(&mut page).unwrap();
        if writer.push(&record).is_ok() {
            let read = read_page(&page).unwrap();
            assert!(read.len() == 1);
            assert!(read.records().next() == Some(record));
        }
    }
}
