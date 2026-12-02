//! **The device handoff record**: what a starter tells a virtio driver granted direct that neither
//! a window nor the three spawn words carry. The starter writes it on a page of its own, which it
//! maps read-only and lists on the startup page as [`crate::virtual_io::DEVICE_HAND_OFF_KIND`]; the
//! driver only reads it. It names the virtio device type and the role, and then holds that role's
//! own block: the network server's port grant, the hostile display driver's target. [`write`] and
//! [`read`] are the one definition both sides use.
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
//! | 16.. | the role's block, then zero to the end of the page |
//!
//! Role numbers are unique only within a device type (0 is the network server, the display driver,
//! the keyboard driver's ring mode and the entropy service), so the device type and the role
//! together name a role and its block. [`NetworkServerBlock`] and [`BackingEscapeBlock`] are the
//! only blocks; every other role has none.
//!
//! A reader refuses a version it does not know, a device type or role it does not run, a reserved
//! bit that is set, and any byte past the block that is not zero, so a later format cannot be
//! misread as this one.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.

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
pub const VERSION: u32 = 1;

const VERSION_OFFSET_BYTES: usize = 0;
const DEVICE_TYPE_OFFSET_BYTES: usize = 4;
const ROLE_OFFSET_BYTES: usize = 8;
const RESERVED_OFFSET_BYTES: usize = 12;
const BLOCK_OFFSET_BYTES: usize = 16;

/// The longest block a role has.
const MAXIMUM_BLOCK_BYTES: usize = 8;

/// The shortest page a record is written to or read from: the header and the longest block.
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
    /// The record names a role the driver does not run, or not the one its spawn words carry.
    WrongRole(u32),
    /// A byte past the role's block is not zero.
    BytesPastTheBlock,
}

/// **The ports a network server may open**, in `socket_contract`'s grant word: the stream listen
/// range in the low half (`socket_contract::listen_grant`), the datagram bind range in the high half
/// (`socket_contract::udp_bind_grant`).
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

    /// The grant as `socket_contract`'s word.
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

/// **The hostile display driver's block**, 8 bytes.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackingEscapeBlock {
    /// Bytes 0..8: the frame it aims the device at.
    pub victim: VictimFrame,
}

mod sealed {
    use super::Refusal;

    /// A block's bytes, or nothing for a role without arguments.
    ///
    /// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
    pub trait BlockEncoding: Sized {
        /// Write the role's block at the start of `block`, which is zero.
        fn write_block(self, block: &mut [u8]);
        /// The role `device_type` and `role` name together, with its block read from the start of
        /// `block`, and the block's length.
        fn read_block(device_type: u32, role: u32, block: &[u8]) -> Result<(Self, usize), Refusal>;
    }
}

/// **The roles one driver program runs on a direct grant**: each value is one role with its
/// arguments, so a role cannot be started with another role's.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
pub trait DirectRole: sealed::BlockEncoding + Copy {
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

/// **Write `role`'s record over the whole of `page`**, which the starter then maps read-only.
/// Panics on a page shorter than [`MINIMUM_RECORD_BYTES`], which no starter passes.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
pub fn write<R: DirectRole>(role: R, page: &mut [u8]) {
    page.fill(0);
    page[VERSION_OFFSET_BYTES..DEVICE_TYPE_OFFSET_BYTES].copy_from_slice(&VERSION.to_le_bytes());
    page[DEVICE_TYPE_OFFSET_BYTES..ROLE_OFFSET_BYTES]
        .copy_from_slice(&role.device_type().to_le_bytes());
    page[ROLE_OFFSET_BYTES..RESERVED_OFFSET_BYTES]
        .copy_from_slice(&u32::from(role.number()).to_le_bytes());
    role.write_block(&mut page[BLOCK_OFFSET_BYTES..]);
}

/// **Read the record on `page`, the whole page**, for a driver that runs `R`'s roles and whose spawn
/// words carry `role`. Refuses a page too short, another version, a set reserved bit, a device type
/// `R` does not drive, a role `R` does not run or that is not `role`, and any byte past the role's
/// block that is not zero. A driver calls this before it touches the device.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
pub fn read<R: DirectRole>(page: &[u8], role: u16) -> Result<R, Refusal> {
    if page.len() < MINIMUM_RECORD_BYTES {
        return Err(Refusal::TooShort);
    }
    let version = u32::from_le_bytes(word(page, VERSION_OFFSET_BYTES));
    if version != VERSION {
        return Err(Refusal::UnknownVersion(version));
    }
    if u32::from_le_bytes(word(page, RESERVED_OFFSET_BYTES)) != 0 {
        return Err(Refusal::ReservedBitsSet);
    }
    let device_type = u32::from_le_bytes(word(page, DEVICE_TYPE_OFFSET_BYTES));
    let found = u32::from_le_bytes(word(page, ROLE_OFFSET_BYTES));
    let block = &page[BLOCK_OFFSET_BYTES..];
    let (value, length) = R::read_block(device_type, found, block)?;
    if found != u32::from(role) {
        return Err(Refusal::WrongRole(found));
    }
    if block[length..].iter().any(|&byte| byte != 0) {
        return Err(Refusal::BytesPastTheBlock);
    }
    Ok(value)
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

impl sealed::BlockEncoding for NetworkServerRole {
    fn write_block(self, block: &mut [u8]) {
        match self {
            NetworkServerRole::Serve(b) => {
                block[..8].copy_from_slice(&b.ports.word().to_le_bytes());
            }
        }
    }

    fn read_block(device_type: u32, role: u32, block: &[u8]) -> Result<(Self, usize), Refusal> {
        match (device_type, role) {
            (NETWORK_DEVICE_TYPE, 0) => Ok((
                NetworkServerRole::Serve(NetworkServerBlock {
                    ports: PortGrant::from_word(u64::from_le_bytes(word(block, 0))),
                }),
                8,
            )),
            (NETWORK_DEVICE_TYPE, _) => Err(Refusal::WrongRole(role)),
            _ => Err(Refusal::WrongDeviceType(device_type)),
        }
    }
}

/// **The block driver program's direct roles.** Its other roles are only started mediated.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockDriverRole {
    /// Role 3: read a block.
    Read,
    /// Role 14: aim a descriptor outside the region.
    Attack,
    /// Role 15: [`Self::Attack`], first declining `VIRTIO_F_ACCESS_PLATFORM`.
    AttackDeclining,
    /// Role 16: time the doorbell.
    DoorbellBench,
    /// Role 17: aim writes at the interrupt message window.
    AimMessageWindow,
    /// Role 18: [`Self::AimMessageWindow`]'s control, which writes no message.
    AimMessageWindowControl,
    /// Role 30: write a block and read it back.
    Write,
    /// Role 40: one round trip with the address server on a network device.
    NetworkRoundTrip,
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
            | BlockDriverRole::Write => BLOCK_DEVICE_TYPE,
            BlockDriverRole::NetworkRoundTrip => NETWORK_DEVICE_TYPE,
        }
    }

    fn number(self) -> u16 {
        match self {
            BlockDriverRole::Read => 3,
            BlockDriverRole::Attack => 14,
            BlockDriverRole::AttackDeclining => 15,
            BlockDriverRole::DoorbellBench => 16,
            BlockDriverRole::AimMessageWindow => 17,
            BlockDriverRole::AimMessageWindowControl => 18,
            BlockDriverRole::Write => 30,
            BlockDriverRole::NetworkRoundTrip => 40,
        }
    }
}

impl sealed::BlockEncoding for BlockDriverRole {
    fn write_block(self, _: &mut [u8]) {}

    fn read_block(device_type: u32, role: u32, _: &[u8]) -> Result<(Self, usize), Refusal> {
        match (device_type, role) {
            (BLOCK_DEVICE_TYPE, 3) => Ok((BlockDriverRole::Read, 0)),
            (BLOCK_DEVICE_TYPE, 14) => Ok((BlockDriverRole::Attack, 0)),
            (BLOCK_DEVICE_TYPE, 15) => Ok((BlockDriverRole::AttackDeclining, 0)),
            (BLOCK_DEVICE_TYPE, 16) => Ok((BlockDriverRole::DoorbellBench, 0)),
            (BLOCK_DEVICE_TYPE, 17) => Ok((BlockDriverRole::AimMessageWindow, 0)),
            (BLOCK_DEVICE_TYPE, 18) => Ok((BlockDriverRole::AimMessageWindowControl, 0)),
            (BLOCK_DEVICE_TYPE, 30) => Ok((BlockDriverRole::Write, 0)),
            (NETWORK_DEVICE_TYPE, 40) => Ok((BlockDriverRole::NetworkRoundTrip, 0)),
            (BLOCK_DEVICE_TYPE | NETWORK_DEVICE_TYPE, _) => Err(Refusal::WrongRole(role)),
            _ => Err(Refusal::WrongDeviceType(device_type)),
        }
    }
}

/// **The entropy service's direct roles.** Its instruction mode, 1, has no device.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntropyRole {
    /// Role 0: wait for the completion interrupt.
    Interrupt,
    /// Role 2: poll the used ring.
    Polled,
}

impl DirectRole for EntropyRole {
    fn device_type(self) -> u32 {
        ENTROPY_DEVICE_TYPE
    }

    fn number(self) -> u16 {
        match self {
            EntropyRole::Interrupt => 0,
            EntropyRole::Polled => 2,
        }
    }
}

impl sealed::BlockEncoding for EntropyRole {
    fn write_block(self, _: &mut [u8]) {}

    fn read_block(device_type: u32, role: u32, _: &[u8]) -> Result<(Self, usize), Refusal> {
        match (device_type, role) {
            (ENTROPY_DEVICE_TYPE, 0) => Ok((EntropyRole::Interrupt, 0)),
            (ENTROPY_DEVICE_TYPE, 2) => Ok((EntropyRole::Polled, 0)),
            (ENTROPY_DEVICE_TYPE, _) => Err(Refusal::WrongRole(role)),
            _ => Err(Refusal::WrongDeviceType(device_type)),
        }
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

impl sealed::BlockEncoding for DisplayRole {
    fn write_block(self, block: &mut [u8]) {
        match self {
            DisplayRole::Serve => {}
            DisplayRole::BackingEscape(b) => {
                block[..8].copy_from_slice(&b.victim.physical_address().to_le_bytes());
            }
        }
    }

    fn read_block(device_type: u32, role: u32, block: &[u8]) -> Result<(Self, usize), Refusal> {
        match (device_type, role) {
            (DISPLAY_DEVICE_TYPE, 0) => Ok((DisplayRole::Serve, 0)),
            (DISPLAY_DEVICE_TYPE, 1) => Ok((
                DisplayRole::BackingEscape(BackingEscapeBlock {
                    victim: VictimFrame::at(u64::from_le_bytes(word(block, 0))),
                }),
                8,
            )),
            (DISPLAY_DEVICE_TYPE, _) => Err(Refusal::WrongRole(role)),
            _ => Err(Refusal::WrongDeviceType(device_type)),
        }
    }
}

/// **The keyboard driver's roles.**
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-device-hand-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyboardRole {
    /// Role 0: events go to the shared ring.
    Ring,
    /// Role 1: bytes go to the terminal by `CALL`.
    Direct,
}

impl DirectRole for KeyboardRole {
    fn device_type(self) -> u32 {
        INPUT_DEVICE_TYPE
    }

    fn number(self) -> u16 {
        match self {
            KeyboardRole::Ring => 0,
            KeyboardRole::Direct => 1,
        }
    }
}

impl sealed::BlockEncoding for KeyboardRole {
    fn write_block(self, _: &mut [u8]) {}

    fn read_block(device_type: u32, role: u32, _: &[u8]) -> Result<(Self, usize), Refusal> {
        match (device_type, role) {
            (INPUT_DEVICE_TYPE, 0) => Ok((KeyboardRole::Ring, 0)),
            (INPUT_DEVICE_TYPE, 1) => Ok((KeyboardRole::Direct, 0)),
            (INPUT_DEVICE_TYPE, _) => Err(Refusal::WrongRole(role)),
            _ => Err(Refusal::WrongDeviceType(device_type)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: usize = 4096;

    fn written<R: DirectRole>(role: R) -> [u8; PAGE] {
        let mut page = [0xa5u8; PAGE];
        write(role, &mut page);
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
                assert_eq!(read::<R>(&written(role), role.number()), Ok(role));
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
            BlockDriverRole::NetworkRoundTrip,
        ]);
        check(&[EntropyRole::Interrupt, EntropyRole::Polled]);
        check(&[DisplayRole::Serve, ESCAPE]);
        check(&[KeyboardRole::Ring, KeyboardRole::Direct]);
    }

    /// **The bytes are the documented ones.**
    #[test]
    fn the_layout_is_the_documented_one() {
        let page = written(SERVER);
        assert_eq!(page[..16], [1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(
            page[16..24],
            [0x62, 0x1e, 0x64, 0x1e, 0xe9, 0x14, 0xe9, 0x14]
        );
        assert!(page[24..].iter().all(|&byte| byte == 0));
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
        assert_eq!(
            read::<EntropyRole>(&page, 0),
            Err(Refusal::WrongDeviceType(1))
        );
        assert_eq!(
            read::<DisplayRole>(&page, 0),
            Err(Refusal::WrongDeviceType(1))
        );
        assert_eq!(
            read::<KeyboardRole>(&page, 0),
            Err(Refusal::WrongDeviceType(1))
        );
        assert_eq!(
            read::<NetworkServerRole>(&written(EntropyRole::Interrupt), 0),
            Err(Refusal::WrongDeviceType(4))
        );
        // The block driver drives two types, and its numbers are not interchangeable.
        assert_eq!(
            read::<BlockDriverRole>(&written(KeyboardRole::Ring), 0),
            Err(Refusal::WrongDeviceType(18))
        );
    }

    /// **A role the driver does not run is refused**, and so is one its own program runs that its
    /// spawn words do not carry.
    #[test]
    fn a_record_of_another_role_is_refused() {
        assert_eq!(
            read::<NetworkServerRole>(&written(BlockDriverRole::NetworkRoundTrip), 40),
            Err(Refusal::WrongRole(40))
        );
        assert_eq!(
            read::<BlockDriverRole>(&written(SERVER), 0),
            Err(Refusal::WrongRole(0))
        );
        assert_eq!(
            read::<DisplayRole>(&written(ESCAPE), 0),
            Err(Refusal::WrongRole(1))
        );
        let mut page = written(DisplayRole::Serve);
        page[8..12].copy_from_slice(&0x1_0000u32.to_le_bytes());
        assert_eq!(
            read::<DisplayRole>(&page, 0),
            Err(Refusal::WrongRole(0x1_0000))
        );
    }

    /// **A driver accepts its own (device type, role) pairs and no other**, whatever its spawn words
    /// carry.
    #[test]
    fn a_driver_accepts_only_its_own_pairs() {
        fn check<R: DirectRole>(own: &[(u32, u16)]) {
            for device_type in 0..32u32 {
                for role in 0..64u16 {
                    let mut page = [0u8; PAGE];
                    page[..4].copy_from_slice(&VERSION.to_le_bytes());
                    page[4..8].copy_from_slice(&device_type.to_le_bytes());
                    page[8..12].copy_from_slice(&u32::from(role).to_le_bytes());
                    assert_eq!(
                        read::<R>(&page, role).is_ok(),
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
            (1, 40),
        ]);
        check::<EntropyRole>(&[(4, 0), (4, 2)]);
        check::<DisplayRole>(&[(16, 0), (16, 1)]);
        check::<KeyboardRole>(&[(18, 0), (18, 1)]);
    }

    /// **Every version but this one is refused**, so a later layout is never misread.
    #[test]
    fn an_unknown_version_is_refused() {
        for version in [0, 2, u32::MAX] {
            let mut page = written(SERVER);
            page[..4].copy_from_slice(&u32::to_le_bytes(version));
            assert_eq!(
                read::<NetworkServerRole>(&page, 0),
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
                read::<NetworkServerRole>(&page, 0),
                Err(Refusal::ReservedBitsSet)
            );
        }
    }

    /// **Any byte past the block is refused**, to the page's last, and for a role with no arguments
    /// the block's own place is past it.
    #[test]
    fn a_byte_past_the_block_is_refused() {
        for at in 16..PAGE {
            let mut page = written(DisplayRole::Serve);
            page[at] = 1;
            assert_eq!(
                read::<DisplayRole>(&page, 0),
                Err(Refusal::BytesPastTheBlock)
            );
        }
        for at in 24..PAGE {
            let mut page = written(SERVER);
            page[at] = 1;
            assert_eq!(
                read::<NetworkServerRole>(&page, 0),
                Err(Refusal::BytesPastTheBlock)
            );
        }
    }

    /// **A buffer shorter than the record is refused**, not read past.
    #[test]
    fn a_short_buffer_is_refused() {
        let page = written(SERVER);
        assert_eq!(
            read::<NetworkServerRole>(&page[..MINIMUM_RECORD_BYTES - 1], 0),
            Err(Refusal::TooShort)
        );
        assert!(read::<NetworkServerRole>(&page[..MINIMUM_RECORD_BYTES], 0).is_ok());
    }
}
