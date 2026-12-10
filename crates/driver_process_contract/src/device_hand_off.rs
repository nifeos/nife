//! **The device handoff record**: everything a starter tells a virtio driver granted direct that a
//! window does not say. The starter writes it on a page of its own, which it maps read-only and
//! lists on the startup page as [`crate::virtual_io::DEVICE_HAND_OFF_KIND`]; the driver only reads
//! it, and its spawn words carry nothing. It names the virtio device type and the role, holds the
//! function's [`HandOff`], and then that role's own block: the network server's port grant, the
//! hostile display driver's target. [`write()`] and [`read`] are the one definition both sides use.
//!
//! The record is not in the DMA region because the device can write that region. Ruled
//! 2026-12-02 (UTC), option A of the handoff channel question in
//! nifeos/record:design/roadmap/1202-direct-transports-for-the-other-four-virtio-drivers.md; the
//! role in the header and the typed block for each role, the same day.
//!
//! # Layout
//!
//! Little-endian, at the page's start:
//!
//! | bytes | field |
//! |---|---|
//! | 0..4 | [`VERSION`] |
//! | 4..8 | the virtio device type (virtio 1.2 section 5: 1 network, 2 block, 4 entropy, 16 graphics processing unit (GPU), 18 input) |
//! | 8..12 | the role, in the driver program's own numbering |
//! | 12..16 | reserved, zero |
//! | 16..40 | the function's handoff, [`HandOff::pack`]'s three words |
//! | 40..48 | reserved, zero |
//! | 48.. | the role's block, then zero to the end of the page |
//!
//! Role numbers are unique only within a device type (0 is the network server, the display driver,
//! the keyboard driver's ring mode and the entropy service), so the device type and the role
//! together name a role and its block. [`NetworkServerBlock`] and [`BackingEscapeBlock`] are the
//! only blocks; every other role has none.
//!
//! A reader refuses a version it does not know, a device type or role it does not run, a handoff
//! that does not unpack, a reserved bit that is set, and any byte past the block that is not zero,
//! so a later format cannot be misread as this one.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.

use crate::virtual_io::HandOff;

/// The record layout's version. A reader refuses every other.
///
/// # What raises it
///
/// The format is provisional and in-image: the kernel and its drivers are built together, so a
/// change updates both sides in one commit, raises the version, and keeps no reader of the old one.
/// Every change of meaning raises it: a field added, moved, widened or removed, a block given to a
/// role or taken from it, and a field whose bytes stay but whose meaning changes (what a
/// [`PortGrant`]'s bits say, or what a role number runs). The format needs a second ruling before
/// the first driver package is built outside this repository.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
pub const VERSION: u32 = 2;

const VERSION_OFFSET_BYTES: usize = 0;
const DEVICE_TYPE_OFFSET_BYTES: usize = 4;
const ROLE_OFFSET_BYTES: usize = 8;
const RESERVED_OFFSET_BYTES: usize = 12;
const HAND_OFF_OFFSET_BYTES: usize = 16;
const SECOND_RESERVED_OFFSET_BYTES: usize = 40;
const BLOCK_OFFSET_BYTES: usize = 48;

/// How long each of [`HandOff::pack`]'s words is.
const HAND_OFF_WORD_BYTES: usize = 8;

/// The longest block a role has. [`write()`] holds every role to it.
const MAXIMUM_BLOCK_BYTES: usize = 8;

/// The shortest page a record is written to or read from: the header, the
/// handoff and the longest block.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
pub const MINIMUM_RECORD_BYTES: usize = BLOCK_OFFSET_BYTES + MAXIMUM_BLOCK_BYTES;

/// The virtio device types the roles drive (virtio 1.2 section 5).
const NETWORK_DEVICE_TYPE: u32 = 1;
const BLOCK_DEVICE_TYPE: u32 = 2;
const ENTROPY_DEVICE_TYPE: u32 = 4;
const DISPLAY_DEVICE_TYPE: u32 = 16;
const INPUT_DEVICE_TYPE: u32 = 18;

/// **Why a driver refused a record.**
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Fewer than [`MINIMUM_RECORD_BYTES`] bytes.
    TooShort,
    /// A version this reader does not know.
    UnknownVersion(u32),
    /// A reserved bit is set.
    ReservedBitsSet,
    /// The function is not a device the driver drives.
    WrongDeviceType(u32),
    /// The record names a role the driver does not run.
    WrongRole(u32),
    /// [`HandOff::unpack`] refuses the record's handoff.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by milestone/1202-device-record-v2.
    BadHandOff,
    /// A byte past the role's block is not zero.
    BytesPastTheBlock,
}

/// **The ports a network server may open**, in `moho_abi::socket`'s grant word: the stream listen
/// range in the low half (`moho_abi::socket::listen_grant`), the datagram bind range in the high half
/// (`moho_abi::socket::udp_bind_grant`).
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortGrant(u64);

impl PortGrant {
    /// The grant `word` packs.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
    pub const fn from_word(word: u64) -> PortGrant {
        PortGrant(word)
    }

    /// The grant as `moho_abi::socket`'s word.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
    pub const fn word(self) -> u64 {
        self.0
    }
}

/// **The physical address of a frame outside the driver's grant**, which the hostile display driver
/// aims its device at.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VictimFrame(u64);

impl VictimFrame {
    /// The frame at `physical_address`.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
    pub const fn at(physical_address: u64) -> VictimFrame {
        VictimFrame(physical_address)
    }

    /// Its physical address.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
    pub const fn physical_address(self) -> u64 {
        self.0
    }
}

/// **The network server's block**, 8 bytes.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkServerBlock {
    /// Bytes 0..8: the ports the server may open.
    pub ports: PortGrant,
}

impl NetworkServerBlock {
    const BYTES: usize = 8;
    const ZERO: Self = NetworkServerBlock {
        ports: PortGrant::from_word(0),
    };

    fn encode(self) -> [u8; Self::BYTES] {
        self.ports.word().to_le_bytes()
    }

    fn decode(bytes: [u8; Self::BYTES]) -> Self {
        NetworkServerBlock {
            ports: PortGrant::from_word(u64::from_le_bytes(bytes)),
        }
    }
}

/// **The hostile display driver's block**, 8 bytes.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackingEscapeBlock {
    /// Bytes 0..8: the frame it aims the device at.
    pub victim: VictimFrame,
}

impl BackingEscapeBlock {
    const BYTES: usize = 8;
    const ZERO: Self = BackingEscapeBlock {
        victim: VictimFrame::at(0),
    };

    fn encode(self) -> [u8; Self::BYTES] {
        self.victim.physical_address().to_le_bytes()
    }

    fn decode(bytes: [u8; Self::BYTES]) -> Self {
        BackingEscapeBlock {
            victim: VictimFrame::at(u64::from_le_bytes(bytes)),
        }
    }
}

mod sealed {
    /// A program's roles, and the block each has.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
    pub trait RoleBlock: Sized + 'static {
        /// Every role the program runs, each once; a block's fields here mean nothing.
        const ROLES: &'static [Self];
        /// The length of the role's block: 0 for a role without arguments.
        fn block_size_bytes(self) -> usize;
        /// Write the role's block over `block`, which is [`Self::block_size_bytes`] long.
        fn write_block(self, block: &mut [u8]);
        /// The same role with the block `block` holds, which is [`Self::block_size_bytes`] long.
        fn with_block(self, block: &[u8]) -> Self;
    }
}

/// **The roles one driver program runs on a direct grant**: each value is one role with its
/// arguments, so a role cannot be started with another role's.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
pub trait DirectRole: sealed::RoleBlock + Copy {
    /// The virtio device type the role drives (virtio 1.2 section 5).
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
    fn device_type(self) -> u32;

    /// The role's number, in the driver program's own numbering.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
    fn number(self) -> u16;
}

fn word<const N: usize>(bytes: &[u8], at: usize) -> [u8; N] {
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes[at..at + N]);
    out
}

/// **Write the record of `role` on the function `hand_off` describes over the whole of `page`**,
/// which the starter then maps read-only.
/// Panics on a page shorter than [`MINIMUM_RECORD_BYTES`], which no starter passes, or on a role
/// whose block is longer than that page holds, which no role has.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
pub fn write<R: DirectRole>(role: R, hand_off: &HandOff, page: &mut [u8]) {
    page.fill(0);
    page[VERSION_OFFSET_BYTES..DEVICE_TYPE_OFFSET_BYTES].copy_from_slice(&VERSION.to_le_bytes());
    page[DEVICE_TYPE_OFFSET_BYTES..ROLE_OFFSET_BYTES]
        .copy_from_slice(&role.device_type().to_le_bytes());
    page[ROLE_OFFSET_BYTES..RESERVED_OFFSET_BYTES]
        .copy_from_slice(&u32::from(role.number()).to_le_bytes());
    let words = &mut page[HAND_OFF_OFFSET_BYTES..SECOND_RESERVED_OFFSET_BYTES];
    let (words, _) = words.as_chunks_mut::<HAND_OFF_WORD_BYTES>();
    for (bytes, word) in words.iter_mut().zip(hand_off.pack()) {
        *bytes = word.to_le_bytes();
    }
    assert!(
        role.block_size_bytes() <= MAXIMUM_BLOCK_BYTES,
        "a role's block is longer than MAXIMUM_BLOCK_BYTES"
    );
    let block = &mut page[BLOCK_OFFSET_BYTES..];
    role.write_block(&mut block[..role.block_size_bytes()]);
}

/// **Read the record on `page`, the whole page**, for a driver that runs `R`'s roles: the role with
/// its arguments, and the function's handoff. Refuses a page too short, another version, a set
/// reserved bit, a device type `R` does not drive, a role `R` does not run, a handoff that does not
/// unpack, and any byte past the role's block that is not zero. A driver calls this before it
/// touches the device, and checks the handoff against its register window with [`HandOff::fits`].
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
pub fn read<R: DirectRole>(page: &[u8]) -> Result<(R, HandOff), Refusal> {
    header(page)?;
    let device_type = u32::from_le_bytes(word(page, DEVICE_TYPE_OFFSET_BYTES));
    let found = u32::from_le_bytes(word(page, ROLE_OFFSET_BYTES));
    let block = &page[BLOCK_OFFSET_BYTES..];
    let mut of_the_type = R::ROLES
        .iter()
        .filter(|r| r.device_type() == device_type)
        .peekable();
    if of_the_type.peek().is_none() {
        return Err(Refusal::WrongDeviceType(device_type));
    }
    let of_the_number = of_the_type.find(|r| u32::from(r.number()) == found);
    let known = match of_the_number {
        Some(known) => *known,
        None => return Err(Refusal::WrongRole(found)),
    };
    let hand_off = hand_off_words(page)?;
    let (block, rest) = block
        .split_at_checked(known.block_size_bytes())
        .ok_or(Refusal::TooShort)?;
    if rest.iter().any(|&byte| byte != 0) {
        return Err(Refusal::BytesPastTheBlock);
    }
    Ok((known.with_block(block), hand_off))
}

/// **The handoff words alone, whatever device and role the record is for**: what a starter that
/// resets a function before it rebuilds the driver needs, and all it may read without knowing the
/// driver's protocol. The length, version and reserved fields are checked as [`read`] checks them.
///
/// # Errors
///
/// [`Refusal::TooShort`], [`Refusal::UnknownVersion`], [`Refusal::ReservedBitsSet`] or
/// [`Refusal::BadHandOff`], as for [`read`].
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
pub fn read_hand_off(page: &[u8]) -> Result<HandOff, Refusal> {
    header(page)?;
    hand_off_words(page)
}

/// The checks every reader makes first: the length, the version and the reserved fields.
fn header(page: &[u8]) -> Result<(), Refusal> {
    if page.len() < MINIMUM_RECORD_BYTES {
        return Err(Refusal::TooShort);
    }
    let version = u32::from_le_bytes(word(page, VERSION_OFFSET_BYTES));
    if version != VERSION {
        return Err(Refusal::UnknownVersion(version));
    }
    if u32::from_le_bytes(word(page, RESERVED_OFFSET_BYTES)) != 0
        || u64::from_le_bytes(word(page, SECOND_RESERVED_OFFSET_BYTES)) != 0
    {
        return Err(Refusal::ReservedBitsSet);
    }
    Ok(())
}

/// The packed handoff words of a page [`header`] accepted.
fn hand_off_words(page: &[u8]) -> Result<HandOff, Refusal> {
    HandOff::unpack(core::array::from_fn(|n| {
        u64::from_le_bytes(word(page, HAND_OFF_OFFSET_BYTES + n * HAND_OFF_WORD_BYTES))
    }))
    .ok_or(Refusal::BadHandOff)
}

/// **The network server's role**, `net_stack`'s virtio entry.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkServerRole {
    /// Role 0: serve sockets.
    Serve(NetworkServerBlock),
}

impl DirectRole for NetworkServerRole {
    fn device_type(self) -> u32 {
        NETWORK_DEVICE_TYPE
    }

    fn number(self) -> u16 {
        match self {
            NetworkServerRole::Serve(_) => 0,
        }
    }
}

impl sealed::RoleBlock for NetworkServerRole {
    const ROLES: &'static [Self] = &[NetworkServerRole::Serve(NetworkServerBlock::ZERO)];

    fn block_size_bytes(self) -> usize {
        match self {
            NetworkServerRole::Serve(_) => NetworkServerBlock::BYTES,
        }
    }

    fn write_block(self, block: &mut [u8]) {
        match self {
            NetworkServerRole::Serve(b) => block.copy_from_slice(&b.encode()),
        }
    }

    fn with_block(self, block: &[u8]) -> Self {
        match self {
            NetworkServerRole::Serve(_) => {
                NetworkServerRole::Serve(NetworkServerBlock::decode(word(block, 0)))
            }
        }
    }
}

/// **The block driver program's direct roles.** Its other roles are only started mediated.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum BlockDriverRole {
    /// Role 3: read a block.
    Read = 3,
    /// Role 14: aim a descriptor outside the region.
    Attack = 14,
    /// Role 15: [`Self::Attack`], first declining `VIRTIO_F_ACCESS_PLATFORM`.
    AttackDeclining = 15,
    /// Role 16: time the doorbell.
    DoorbellBench = 16,
    /// Role 17: aim writes at the interrupt message window.
    AimMessageWindow = 17,
    /// Role 18: [`Self::AimMessageWindow`]'s control, which writes no message.
    AimMessageWindowControl = 18,
    /// Role 30: write a block and read it back.
    Write = 30,
    /// Role 32: serve blocks to a file server, until the process ends.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by milestone/1202-block-server-direct.
    Serve = 32,
    /// Role 40: one round trip with the address server on a network device.
    NetworkRoundTrip = 40,
}

impl DirectRole for BlockDriverRole {
    fn device_type(self) -> u32 {
        match self {
            BlockDriverRole::Read
            | BlockDriverRole::Attack
            | BlockDriverRole::AttackDeclining
            | BlockDriverRole::DoorbellBench
            | BlockDriverRole::AimMessageWindow
            | BlockDriverRole::AimMessageWindowControl
            | BlockDriverRole::Write
            | BlockDriverRole::Serve => BLOCK_DEVICE_TYPE,
            BlockDriverRole::NetworkRoundTrip => NETWORK_DEVICE_TYPE,
        }
    }

    fn number(self) -> u16 {
        self as u16
    }
}

impl sealed::RoleBlock for BlockDriverRole {
    const ROLES: &'static [Self] = &[
        BlockDriverRole::Read,
        BlockDriverRole::Attack,
        BlockDriverRole::AttackDeclining,
        BlockDriverRole::DoorbellBench,
        BlockDriverRole::AimMessageWindow,
        BlockDriverRole::AimMessageWindowControl,
        BlockDriverRole::Write,
        BlockDriverRole::Serve,
        BlockDriverRole::NetworkRoundTrip,
    ];

    fn block_size_bytes(self) -> usize {
        0
    }

    fn write_block(self, _: &mut [u8]) {}

    fn with_block(self, _: &[u8]) -> Self {
        self
    }
}

/// **The entropy service's direct roles.** Its instruction mode, 1, has no device.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum EntropyRole {
    /// Role 0: wait for the completion interrupt.
    Interrupt = 0,
    /// Role 2: poll the used ring.
    Polled = 2,
}

impl DirectRole for EntropyRole {
    fn device_type(self) -> u32 {
        ENTROPY_DEVICE_TYPE
    }

    fn number(self) -> u16 {
        self as u16
    }
}

impl sealed::RoleBlock for EntropyRole {
    const ROLES: &'static [Self] = &[EntropyRole::Interrupt, EntropyRole::Polled];

    fn block_size_bytes(self) -> usize {
        0
    }

    fn write_block(self, _: &mut [u8]) {}

    fn with_block(self, _: &[u8]) -> Self {
        self
    }
}

/// **The display driver program's roles.**
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayRole {
    /// Role 0: serve the display.
    Serve,
    /// Role 1: aim the device at a frame outside the grant.
    BackingEscape(BackingEscapeBlock),
}

impl DirectRole for DisplayRole {
    fn device_type(self) -> u32 {
        DISPLAY_DEVICE_TYPE
    }

    fn number(self) -> u16 {
        match self {
            DisplayRole::Serve => 0,
            DisplayRole::BackingEscape(_) => 1,
        }
    }
}

impl sealed::RoleBlock for DisplayRole {
    const ROLES: &'static [Self] = &[
        DisplayRole::Serve,
        DisplayRole::BackingEscape(BackingEscapeBlock::ZERO),
    ];

    fn block_size_bytes(self) -> usize {
        match self {
            DisplayRole::Serve => 0,
            DisplayRole::BackingEscape(_) => BackingEscapeBlock::BYTES,
        }
    }

    fn write_block(self, block: &mut [u8]) {
        match self {
            DisplayRole::Serve => {}
            DisplayRole::BackingEscape(b) => block.copy_from_slice(&b.encode()),
        }
    }

    fn with_block(self, block: &[u8]) -> Self {
        match self {
            DisplayRole::Serve => DisplayRole::Serve,
            DisplayRole::BackingEscape(_) => {
                DisplayRole::BackingEscape(BackingEscapeBlock::decode(word(block, 0)))
            }
        }
    }
}

/// **The keyboard driver's roles.**
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum KeyboardRole {
    /// Role 0: events go to the shared ring.
    Ring = 0,
    /// Role 1: bytes go to the terminal by `CALL`.
    Direct = 1,
}

impl DirectRole for KeyboardRole {
    fn device_type(self) -> u32 {
        INPUT_DEVICE_TYPE
    }

    fn number(self) -> u16 {
        self as u16
    }
}

impl sealed::RoleBlock for KeyboardRole {
    const ROLES: &'static [Self] = &[KeyboardRole::Ring, KeyboardRole::Direct];

    fn block_size_bytes(self) -> usize {
        0
    }

    fn write_block(self, _: &mut [u8]) {}

    fn with_block(self, _: &[u8]) -> Self {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: usize = 4096;

    const HAND_OFF: HandOff = HandOff {
        common: 0,
        notify: 0x3000,
        interrupt_status: 0x1000,
        device: Some(0x2000),
        notify_off_multiplier: 4,
        interrupt_vector: Some(1),
        data_plane_physical_address: 0x4010_0000,
    };

    fn written<R: DirectRole>(role: R) -> [u8; PAGE] {
        let mut page = [0xa5u8; PAGE];
        write(role, &HAND_OFF, &mut page);
        page
    }

    const SERVER: NetworkServerRole = NetworkServerRole::Serve(NetworkServerBlock {
        ports: PortGrant::from_word(0x14e9_14e9_1e64_1e62),
    });
    const ESCAPE: DisplayRole = DisplayRole::BackingEscape(BackingEscapeBlock {
        victim: VictimFrame::at(0x4321_5000),
    });

    /// **What a starter writes, a driver reads back**, for every role, over any bytes the page held.
    #[test]
    fn every_role_reads_back_whole() {
        fn check<R: DirectRole + PartialEq + core::fmt::Debug>(roles: &[R]) {
            for &role in roles {
                assert_eq!(read::<R>(&written(role)), Ok((role, HAND_OFF)));
            }
        }
        check(&[SERVER]);
        check(&[
            BlockDriverRole::Read,
            BlockDriverRole::Attack,
            BlockDriverRole::AttackDeclining,
            BlockDriverRole::DoorbellBench,
            BlockDriverRole::AimMessageWindow,
            BlockDriverRole::AimMessageWindowControl,
            BlockDriverRole::Write,
            BlockDriverRole::Serve,
            BlockDriverRole::NetworkRoundTrip,
        ]);
        check(&[EntropyRole::Interrupt, EntropyRole::Polled]);
        check(&[DisplayRole::Serve, ESCAPE]);
        check(&[KeyboardRole::Ring, KeyboardRole::Direct]);
    }

    /// **A reader that does not know the role gets the handoff**, and refuses the rest as [`read`]
    /// does.
    #[test]
    fn the_hand_off_reads_back_without_the_role() {
        let page = written(BlockDriverRole::Serve);
        assert_eq!(read_hand_off(&page), Ok(HAND_OFF));
        assert_eq!(
            read_hand_off(&page[..MINIMUM_RECORD_BYTES - 1]),
            Err(Refusal::TooShort)
        );
        let mut other = page;
        other[VERSION_OFFSET_BYTES] = 1;
        assert_eq!(read_hand_off(&other), Err(Refusal::UnknownVersion(1)));
        for reserved in [RESERVED_OFFSET_BYTES, SECOND_RESERVED_OFFSET_BYTES] {
            let mut other = page;
            other[reserved] = 1;
            assert_eq!(read_hand_off(&other), Err(Refusal::ReservedBitsSet));
        }
    }

    /// **The bytes are the documented ones.**
    #[test]
    fn the_layout_is_the_documented_one() {
        let page = written(SERVER);
        assert_eq!(page[..16], [2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        // The offsets, the multiplier and vector, and the base, each a little-endian word.
        assert_eq!(page[16..24], [0, 0, 0, 0x30, 0, 0x10, 0, 0x20]);
        assert_eq!(page[24..32], [4, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(page[32..40], [0, 0, 0x10, 0x40, 0, 0, 0, 0]);
        assert_eq!(page[40..48], [0; 8]);
        assert_eq!(
            page[48..56],
            [0x62, 0x1e, 0x64, 0x1e, 0xe9, 0x14, 0xe9, 0x14]
        );
        assert!(page[56..].iter().all(|&byte| byte == 0));
        assert_eq!(written(ESCAPE)[4..12], [16, 0, 0, 0, 1, 0, 0, 0]);
    }

    /// **The device type and the role name one role**: no two roles share both, though four share
    /// the number 0.
    #[test]
    fn the_device_type_and_the_role_are_unique_together() {
        let pairs = [
            (SERVER.device_type(), SERVER.number()),
            (2, BlockDriverRole::Read.number()),
            (2, BlockDriverRole::Attack.number()),
            (2, BlockDriverRole::AttackDeclining.number()),
            (2, BlockDriverRole::DoorbellBench.number()),
            (2, BlockDriverRole::AimMessageWindow.number()),
            (2, BlockDriverRole::AimMessageWindowControl.number()),
            (2, BlockDriverRole::Write.number()),
            (2, BlockDriverRole::Serve.number()),
            (1, BlockDriverRole::NetworkRoundTrip.number()),
            (4, EntropyRole::Interrupt.number()),
            (4, EntropyRole::Polled.number()),
            (16, DisplayRole::Serve.number()),
            (16, ESCAPE.number()),
            (18, KeyboardRole::Ring.number()),
            (18, KeyboardRole::Direct.number()),
        ];
        for (n, pair) in pairs.iter().enumerate() {
            assert!(!pairs[..n].contains(pair), "{pair:?} names two roles");
        }
    }

    /// **A driver refuses a function of another type** before it touches it, whatever the role.
    #[test]
    fn a_record_of_another_device_type_is_refused() {
        // Role 0 is a role of all three, so only the type tells them apart.
        let page = written(SERVER);
        assert_eq!(read::<EntropyRole>(&page), Err(Refusal::WrongDeviceType(1)));
        assert_eq!(read::<DisplayRole>(&page), Err(Refusal::WrongDeviceType(1)));
        assert_eq!(
            read::<KeyboardRole>(&page),
            Err(Refusal::WrongDeviceType(1))
        );
        assert_eq!(
            read::<NetworkServerRole>(&written(EntropyRole::Interrupt)),
            Err(Refusal::WrongDeviceType(4))
        );
        // The block driver drives two types, and its numbers are not interchangeable.
        assert_eq!(
            read::<BlockDriverRole>(&written(KeyboardRole::Ring)),
            Err(Refusal::WrongDeviceType(18))
        );
    }

    /// **A role the driver does not run is refused.**
    #[test]
    fn a_record_of_another_role_is_refused() {
        assert_eq!(
            read::<NetworkServerRole>(&written(BlockDriverRole::NetworkRoundTrip)),
            Err(Refusal::WrongRole(40))
        );
        assert_eq!(
            read::<BlockDriverRole>(&written(SERVER)),
            Err(Refusal::WrongRole(0))
        );
        let mut page = written(DisplayRole::Serve);
        page[8..12].copy_from_slice(&0x1_0000u32.to_le_bytes());
        assert_eq!(
            read::<DisplayRole>(&page),
            Err(Refusal::WrongRole(0x1_0000))
        );
    }

    /// **A driver accepts its own (device type, role) pairs and no other.**
    #[test]
    fn a_driver_accepts_only_its_own_pairs() {
        fn check<R: DirectRole>(own: &[(u32, u16)]) {
            for device_type in 0..32u32 {
                for role in 0..64u16 {
                    let mut page = written(DisplayRole::Serve);
                    page[4..8].copy_from_slice(&device_type.to_le_bytes());
                    page[8..12].copy_from_slice(&u32::from(role).to_le_bytes());
                    assert_eq!(
                        read::<R>(&page).is_ok(),
                        own.contains(&(device_type, role)),
                        "device type {device_type}, role {role}"
                    );
                }
            }
        }
        check::<NetworkServerRole>(&[(1, 0)]);
        check::<BlockDriverRole>(&[
            (2, 3),
            (2, 14),
            (2, 15),
            (2, 16),
            (2, 17),
            (2, 18),
            (2, 30),
            (2, 32),
            (1, 40),
        ]);
        check::<EntropyRole>(&[(4, 0), (4, 2)]);
        check::<DisplayRole>(&[(16, 0), (16, 1)]);
        check::<KeyboardRole>(&[(18, 0), (18, 1)]);
    }

    /// **Every version but this one is refused**, so a later layout is never misread.
    #[test]
    fn an_unknown_version_is_refused() {
        for version in [0, 1, 3, u32::MAX] {
            let mut page = written(SERVER);
            page[..4].copy_from_slice(&u32::to_le_bytes(version));
            assert_eq!(
                read::<NetworkServerRole>(&page),
                Err(Refusal::UnknownVersion(version))
            );
        }
    }

    /// **Each reserved bit, set alone, is refused.**
    #[test]
    fn a_set_reserved_bit_is_refused() {
        for bit in 0..32 {
            let mut page = written(SERVER);
            page[12..16].copy_from_slice(&(1u32 << bit).to_le_bytes());
            assert_eq!(
                read::<NetworkServerRole>(&page),
                Err(Refusal::ReservedBitsSet)
            );
        }
    }

    /// **Each reserved bit between the handoff and the block, set alone, is refused.**
    #[test]
    fn a_set_bit_before_the_block_is_refused() {
        for bit in 0..64 {
            let mut page = written(SERVER);
            page[40..48].copy_from_slice(&(1u64 << bit).to_le_bytes());
            assert_eq!(
                read::<NetworkServerRole>(&page),
                Err(Refusal::ReservedBitsSet)
            );
        }
    }

    /// **A handoff that does not unpack is refused**, whichever word is wrong.
    #[test]
    fn a_hand_off_that_does_not_unpack_is_refused() {
        // A misaligned common configuration, a multiplier of three, a base off a page.
        for (at, byte) in [(16, 2), (24, 3), (32, 1)] {
            let mut page = written(SERVER);
            page[at] = byte;
            assert_eq!(read::<NetworkServerRole>(&page), Err(Refusal::BadHandOff));
        }
    }

    /// **Any byte past the block is refused**, to the page's last, for every role; for one with no
    /// arguments the block's own place is past it.
    #[test]
    fn a_byte_past_the_block_is_refused() {
        fn check<R: DirectRole + PartialEq + core::fmt::Debug>(role: R, block: usize) {
            // Each read scans the page up to `at`, so every byte for every role takes more than
            // three hours under Miri. Miri samples every 509th byte (prime) plus the last; native
            // runs every byte.
            let stride = if cfg!(miri) { 509 } else { 1 };
            let sites = (48 + block..PAGE).step_by(stride).chain([PAGE - 1]);
            for at in sites {
                let mut page = written(role);
                page[at] = 1;
                assert_eq!(
                    read::<R>(&page),
                    Err(Refusal::BytesPastTheBlock),
                    "{role:?}, byte {at}"
                );
            }
        }
        check(SERVER, 8);
        check(DisplayRole::Serve, 0);
        check(ESCAPE, 8);
        for &role in <BlockDriverRole as sealed::RoleBlock>::ROLES {
            check(role, 0);
        }
        check(EntropyRole::Interrupt, 0);
        check(EntropyRole::Polled, 0);
        check(KeyboardRole::Ring, 0);
        check(KeyboardRole::Direct, 0);
    }

    /// **The longest block among the five enums' roles is the bound**, and the shortest page holds it.
    #[test]
    fn the_shortest_page_holds_the_longest_block() {
        fn longest<R: DirectRole>() -> usize {
            R::ROLES.iter().map(|r| r.block_size_bytes()).max().unwrap()
        }
        let longest = [
            longest::<NetworkServerRole>(),
            longest::<BlockDriverRole>(),
            longest::<EntropyRole>(),
            longest::<DisplayRole>(),
            longest::<KeyboardRole>(),
        ];
        assert_eq!(longest.into_iter().max(), Some(MAXIMUM_BLOCK_BYTES));
        assert_eq!(MINIMUM_RECORD_BYTES, 56);
    }

    /// **A buffer shorter than the record is refused**, not read past.
    #[test]
    fn a_short_buffer_is_refused() {
        let page = written(SERVER);
        assert_eq!(
            read::<NetworkServerRole>(&page[..MINIMUM_RECORD_BYTES - 1]),
            Err(Refusal::TooShort)
        );
        assert!(read::<NetworkServerRole>(&page[..MINIMUM_RECORD_BYTES]).is_ok());
    }
}
