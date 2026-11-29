//! Host tests of the checks the driver makes before it touches the DMA page or the device, and of
//! the logic it runs on the page's bytes: the accessors' window check, the block server's range
//! check, the descriptor chain's links, the completion wait's bound, the generation-bracketed configuration read, the directory lookup, the
//! write test's pattern, the DHCP DISCOVER and its checksum, and the DHCP OFFER parse.
//!
//! Name: provisional, minted 2026-11-11 (UTC) by maintainer/virtio-block-server-robustness.

extern crate std;

use std::vec;
use std::vec::Vec;

use super::*;

/// The accessors' check admits an aligned access that ends at the last byte of the window, and
/// refuses one byte further, a misaligned one, and an offset whose end would overflow.
#[test]
fn window_access_fits_holds_the_access_inside_the_window_and_aligned() {
    let window = DIRECT_MEMORY_ACCESS_WINDOW_BYTES;
    assert!(window_access_fits(0, 8, 8, window));
    assert!(window_access_fits(window - 8, 8, 8, window));
    assert!(window_access_fits(window - 1, 1, 1, window));
    assert!(!window_access_fits(window - 7, 8, 1, window));
    assert!(!window_access_fits(window, 1, 1, window));
    assert!(!window_access_fits(
        REQUEST_HEADER_OFFSET_BYTES + 2,
        4,
        4,
        window
    ));
    assert!(!window_access_fits(
        USED_RING_OFFSET_BYTES + 1,
        2,
        2,
        window
    ));
    assert!(!window_access_fits(u64::MAX, 1, 1, window));
    assert!(!window_access_fits(u64::MAX - 3, 8, 1, window));
}

/// A transfer is admitted only when every block of it lies on the disk; a block index from a
/// client that would overflow the sector arithmetic is refused, not wrapped.
#[test]
fn transfer_first_sector_refuses_a_request_past_the_end_of_the_disk() {
    let sectors_per_block = SECTORS_PER_BLOCK;
    let capacity = 100 * sectors_per_block; // a disk of 100 filesystem blocks
    assert_eq!(transfer_first_sector(0, 1, capacity), Some(0));
    assert_eq!(
        transfer_first_sector(99, 1, capacity),
        Some(99 * sectors_per_block)
    );
    assert_eq!(
        transfer_first_sector(84, 16, capacity),
        Some(84 * sectors_per_block)
    );
    assert_eq!(transfer_first_sector(100, 1, capacity), None);
    assert_eq!(transfer_first_sector(85, 16, capacity), None);
    assert_eq!(transfer_first_sector(0, 0, capacity), None);
    assert_eq!(transfer_first_sector(u64::MAX, 1, capacity), None);
    assert_eq!(
        transfer_first_sector(u64::MAX / sectors_per_block, 1, u64::MAX),
        None
    );
    assert_eq!(transfer_first_sector(0, 1, 0), None);
    // A disk whose size is not a whole number of blocks: the partial block at the end is refused.
    assert_eq!(transfer_first_sector(1, 1, 2 * sectors_per_block - 1), None);
}

/// `block::GET_SIZE_BYTES` never answers a negative number, which a client would read as an error.
#[test]
fn disk_size_bytes_saturates_rather_than_turn_negative() {
    assert_eq!(disk_size_bytes(0), 0);
    assert_eq!(disk_size_bytes(8), 4096);
    assert_eq!(disk_size_bytes(u64::MAX / 512), i64::MAX);
    assert_eq!(disk_size_bytes(u64::MAX), i64::MAX);
}

/// `block::GET_LOGICAL_BLOCK_BYTES` answers the device's `blk_size`, 512 when the device reports
/// none, and `EINVAL` for a size the contract cannot carry, so a writer never trusts one.
#[test]
fn logical_block_bytes_answers_blk_size_or_512() {
    assert_eq!(logical_block_bytes(None), 512);
    for bytes in [512, 1024, 2048, 4096] {
        assert_eq!(logical_block_bytes(Some(bytes)), i64::from(bytes));
    }
    for bytes in [0, 256, 768, 8192] {
        assert_eq!(
            logical_block_bytes(Some(bytes)),
            file_system_contract::error::word(22)
        );
    }
}

/// A DHCP OFFER for our transaction, as an Ethernet frame: 14 bytes of Ethernet, a 20-byte IPv4
/// header, 8 bytes of UDP and the BOOTP body with its options. `options` follows the magic cookie.
fn offer_frame(options: &[u8]) -> Vec<u8> {
    let bootstrap_bytes = 240 + options.len();
    let transport_bytes = 8 + bootstrap_bytes;
    let packet_bytes = 20 + transport_bytes;
    let mut f = vec![0u8; 14 + packet_bytes];
    f[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
    let packet = 14;
    f[packet] = 0x45;
    f[packet + 2..packet + 4].copy_from_slice(&(packet_bytes as u16).to_be_bytes());
    f[packet + 9] = 17;
    let transport = packet + 20;
    f[transport..transport + 2].copy_from_slice(&67u16.to_be_bytes());
    f[transport + 2..transport + 4].copy_from_slice(&68u16.to_be_bytes());
    f[transport + 4..transport + 6].copy_from_slice(&(transport_bytes as u16).to_be_bytes());
    let reply_body = transport + 8;
    f[reply_body] = 2; // BOOTREPLY
    f[reply_body + 4..reply_body + 8].copy_from_slice(&NET_TRANSACTION_ID.to_be_bytes());
    f[reply_body + 16..reply_body + 20].copy_from_slice(&[10, 0, 2, 15]);
    f[reply_body + 236..reply_body + 240].copy_from_slice(&0x6382_5363u32.to_be_bytes());
    f[reply_body + 240..].copy_from_slice(options);
    f
}

/// Parse `bytes`, of which the device reported writing `len`.
fn parse(bytes: &[u8], len: usize) -> Option<u32> {
    parse_offer_in_frame(Frame {
        length_bytes: len as u64,
        byte: |at| bytes[at as usize],
    })
}

const OFFERED: u32 = u32::from_be_bytes([10, 0, 2, 15]);

#[test]
fn an_offer_for_our_transaction_parses() {
    let f = offer_frame(&[53, 1, 2, 255]);
    assert_eq!(parse(&f, f.len()), Some(OFFERED));
    // Padding before the message type is skipped.
    let f = offer_frame(&[0, 0, 53, 1, 2, 255]);
    assert_eq!(parse(&f, f.len()), Some(OFFERED));
}

#[test]
fn a_reply_that_is_not_an_offer_or_not_ours_is_skipped() {
    let f = offer_frame(&[53, 1, 5, 255]); // an ACK, not an OFFER
    assert_eq!(parse(&f, f.len()), None);
    let mut f = offer_frame(&[53, 1, 2, 255]);
    f[14 + 20 + 8 + 4] ^= 1; // another transaction id
    assert_eq!(parse(&f, f.len()), None);
}

/// The bytes past what the device wrote are a previous frame's, and are never read: an OFFER whose
/// message-type option lies past the reported length is not an OFFER.
#[test]
fn bytes_past_the_device_length_are_never_read() {
    let f = offer_frame(&[53, 1, 2, 255]);
    for len in 0..f.len() - 1 {
        // The closure panics on a read at or past `len`, so a read past the device length fails
        // the test rather than going unseen.
        let got = parse_offer_in_frame(Frame {
            length_bytes: len as u64,
            byte: |at| {
                assert!((at as usize) < len, "read at {at} past device length {len}");
                f[at as usize]
            },
        });
        assert_eq!(got, None, "a frame cut to {len} bytes parsed");
    }
}

/// The IPv4 total length and the UDP length bound the parse as well: an option past either is
/// trailing garbage, not part of the reply.
#[test]
fn the_packet_and_transport_lengths_bound_the_option_scan() {
    let mut f = offer_frame(&[53, 1, 2, 255]);
    let packet_bytes = u16::from_be_bytes([f[16], f[17]]);
    f[16..18].copy_from_slice(&(packet_bytes - 4).to_be_bytes());
    assert_eq!(parse(&f, f.len()), None);

    let mut f = offer_frame(&[53, 1, 2, 255]);
    let transport_bytes = u16::from_be_bytes([f[38], f[39]]);
    f[38..40].copy_from_slice(&(transport_bytes - 4).to_be_bytes());
    assert_eq!(parse(&f, f.len()), None);
}

/// An option whose length runs past the end of the frame ends the scan instead of reading on: here
/// the frame ends one byte after an option tag and its length byte, the case the old guard let
/// through.
#[test]
fn an_option_running_past_the_frame_ends_the_scan() {
    let f = offer_frame(&[53, 1]);
    assert_eq!(parse(&f, f.len()), None);
    let f = offer_frame(&[53, 4, 2]);
    assert_eq!(parse(&f, f.len()), None);
}

/// A header length that points the UDP header past the frame is refused, not read through.
#[test]
fn a_header_length_past_the_frame_is_refused() {
    let mut f = offer_frame(&[53, 1, 2, 255]);
    f[14] = 0x4f; // a header length of 15 words, 60 bytes, which runs the UDP header into the BOOTP body
    assert_eq!(parse(&f, f.len()), None);
    let f = offer_frame(&[53, 1, 2, 255]);
    assert_eq!(parse(&f[..30], 30), None);
}

/// A reset is complete when `Status` reads back as 0, and not when the write returns. A device that
/// takes a few reads to answer is waited for, one that answers at once is not read more than once,
/// and one that never answers is given up on after the bound rather than waited for forever.
#[test]
fn a_reset_waits_for_status_to_read_back_as_zero() {
    use core::cell::Cell;

    // Answers 0 only on the fourth read.
    let reads = Cell::new(0u32);
    let written = Cell::new(None);
    let slow = reset_until_zero(
        |value| written.set(Some(value)),
        || {
            reads.set(reads.get() + 1);
            if reads.get() >= 4 { 0 } else { 0x3 }
        },
    );
    assert!(slow);
    assert_eq!(written.get(), Some(0), "the reset is a write of 0");
    assert_eq!(reads.get(), 4, "it stops at the first 0 it reads");

    // Already 0: one read.
    let reads = Cell::new(0u32);
    assert!(reset_until_zero(
        |_| {},
        || {
            reads.set(reads.get() + 1);
            0
        }
    ));
    assert_eq!(reads.get(), 1);

    // Never 0: the bound, and a false answer.
    let reads = Cell::new(0u32);
    assert!(!reset_until_zero(
        |_| {},
        || {
            reads.set(reads.get() + 1);
            0x3
        }
    ));
    assert_eq!(reads.get(), RESET_POLLS);
}

/// A nifefs image of `files`, written by `nifefs` itself, so the lookup is tested against the format
/// and not against this file's idea of it.
fn image(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = vec![0u8; nifefs::image_size(files)];
    nifefs::write_image(files, &mut out).expect("the test image fits");
    out
}

/// The start block `nifefs` itself records for `name` in `image`.
fn start_block_of(image: &[u8], name: &str) -> u32 {
    nifefs::Fs::parse(image)
        .expect("the test image parses")
        .entries()
        .find(|entry| entry.name_eq(name))
        .expect("the file is in the image")
        .start_block
}

/// The lookup finds every file in the first block at the start block `nifefs` recorded, and a
/// name that is only a prefix of an entry, or that an entry is a prefix of, finds nothing.
#[test]
fn find_file_returns_the_start_block_nifefs_recorded() {
    let longest = "the-thirty-two-byte-name-is-full";
    assert_eq!(longest.len(), nifefs::NAME_LEN);
    let disk = image(&[
        ("motd", b"hello"),
        ("scratch", &[0u8; 512]),
        (longest, b"x"),
    ]);
    let directory = &disk[..DATA_BUFFER_BYTES];
    for name in ["motd", "scratch", longest] {
        assert_eq!(
            find_file(directory, name.as_bytes()),
            Some(start_block_of(&disk, name)),
            "{name}"
        );
    }
    assert_eq!(find_file(directory, b"mot"), None);
    assert_eq!(find_file(directory, b"motdx"), None);
    assert_eq!(find_file(directory, b"absent"), None);
}

/// A name longer than the field names no entry, even when its first `NAME_LEN` bytes are an
/// entry's whole name: the lookup answers `None` rather than reading past the field.
#[test]
fn find_file_refuses_a_name_longer_than_the_field() {
    let longest = "the-thirty-two-byte-name-is-full";
    let disk = image(&[(longest, b"x")]);
    let longer = [longest.as_bytes(), b"!"].concat();
    assert_eq!(find_file(&disk[..DATA_BUFFER_BYTES], &longer), None);
}

/// A directory that claims more entries than the block holds, or a buffer shorter than the
/// header, answers `None` rather than reading past the slice.
#[test]
fn find_file_reads_nothing_past_its_slice() {
    let mut disk = image(&[("motd", b"hello")]);
    disk[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    let block = &disk[..DATA_BUFFER_BYTES];
    assert_eq!(
        find_file(block, b"motd"),
        Some(start_block_of(&image(&[("motd", b"hello")]), "motd"))
    );
    assert_eq!(find_file(block, b"absent"), None);
    // Cut inside the first entry's start block: the entry is not visible.
    let cut = nifefs::HEADER_LEN + nifefs::NAME_LEN + 2;
    assert_eq!(find_file(&block[..cut], b"motd"), None);
    assert_eq!(find_file(&block[..4], b"motd"), None);
}

/// The write test's pattern: the literal the kernel test asserts, then a position-dependent byte, so
/// a block that came back shifted by one byte matches nowhere past the head.
#[test]
fn the_write_pattern_opens_with_the_literal_and_moves_with_position() {
    let pattern: Vec<u8> = (0..DATA_BUFFER_BYTES).map(pattern_byte).collect();
    assert_eq!(&pattern[..8], b"CRKWRIT1");
    assert_eq!(pattern[8], 8u8.wrapping_mul(31) ^ 0x5A);
    assert!((8..DATA_BUFFER_BYTES - 1).all(|i| pattern[i] != pattern[i + 1]));
}

/// The checksum of `RFC 1071`'s own example words, and of a header with its checksum written in,
/// which sums to zero; an odd trailing byte is summed as the high byte of a padded word.
#[test]
fn ip_checksum_matches_rfc_1071() {
    // RFC 1071 section 3: the words 0001 f203 f4f5 f6f7 sum to ddf2 with the carries folded.
    assert_eq!(
        ip_checksum(&[0x00, 0x01, 0xf2, 0x03, 0xf4, 0xf5, 0xf6, 0xf7]),
        !0xddf2
    );
    // A worked IPv4 header, UDP from 192.168.0.1 to 192.168.0.199: checksum b861.
    let mut header = [
        0x45, 0x00, 0x00, 0x73, 0x00, 0x00, 0x40, 0x00, 0x40, 0x11, 0x00, 0x00, 0xc0, 0xa8, 0x00,
        0x01, 0xc0, 0xa8, 0x00, 0xc7,
    ];
    assert_eq!(ip_checksum(&header), 0xb861);
    header[10..12].copy_from_slice(&0xb861u16.to_be_bytes());
    assert_eq!(ip_checksum(&header), 0);
    assert_eq!(ip_checksum(&[0x12]), !0x1200);
    assert_eq!(ip_checksum(&[]), 0xffff);
}

/// The DISCOVER is a broadcast `BOOTREQUEST` for our transaction from our MAC, with a valid IPv4
/// checksum and lengths that agree with the frame, and asks for DISCOVER in option 53.
#[test]
fn the_dhcp_discover_is_a_well_formed_broadcast_request() {
    let f = dhcp_discover();
    assert_eq!(f.len(), 291);
    assert_eq!(&f[0..6], &[0xff; 6]);
    assert_eq!(&f[6..12], &NET_MAC);
    assert_eq!(&f[12..14], &[0x08, 0x00]);
    let ip = &f[14..34];
    assert_eq!(ip[0], 0x45);
    assert_eq!(
        usize::from(u16::from_be_bytes([ip[2], ip[3]])),
        f.len() - 14
    );
    assert_eq!((ip[8], ip[9]), (64, 17));
    assert_eq!(&ip[12..16], &[0; 4]);
    assert_eq!(&ip[16..20], &[0xff; 4]);
    assert_eq!(ip_checksum(ip), 0, "the header checksum is valid");
    let udp = &f[34..42];
    assert_eq!(u16::from_be_bytes([udp[0], udp[1]]), 68);
    assert_eq!(u16::from_be_bytes([udp[2], udp[3]]), 67);
    assert_eq!(
        usize::from(u16::from_be_bytes([udp[4], udp[5]])),
        f.len() - 34
    );
    assert_eq!(&udp[6..8], &[0, 0]);
    let dhcp = &f[42..];
    assert_eq!(&dhcp[0..4], &[1, 1, 6, 0]);
    assert_eq!(&dhcp[4..8], &NET_TRANSACTION_ID.to_be_bytes());
    assert_eq!(&dhcp[8..12], &[0, 0, 0x80, 0]);
    assert!(dhcp[12..28].iter().all(|&b| b == 0));
    assert_eq!(&dhcp[28..34], &NET_MAC);
    assert!(dhcp[34..236].iter().all(|&b| b == 0));
    assert_eq!(&dhcp[236..240], &[0x63, 0x82, 0x53, 0x63]);
    assert_eq!(&dhcp[240..], &[53, 1, 1, 55, 3, 1, 3, 6, 255]);
}

/// Every descriptor of a chain but the last carries `DESCRIPTOR_FLAG_NEXT` and links to the one after it; the last
/// keeps only its own flags and links nowhere, and a one-descriptor chain is its own last.
#[test]
fn a_chain_links_each_descriptor_to_the_next_and_ends_at_the_last() {
    assert_eq!(chained(0, 3, 0), (DESCRIPTOR_FLAG_NEXT, 1));
    assert_eq!(
        chained(1, 3, DESCRIPTOR_FLAG_DEVICE_WRITES),
        (DESCRIPTOR_FLAG_NEXT | DESCRIPTOR_FLAG_DEVICE_WRITES, 2)
    );
    assert_eq!(
        chained(2, 3, DESCRIPTOR_FLAG_DEVICE_WRITES),
        (DESCRIPTOR_FLAG_DEVICE_WRITES, 0)
    );
    assert_eq!(
        chained(0, 1, DESCRIPTOR_FLAG_INDIRECT),
        (DESCRIPTOR_FLAG_INDIRECT, 0)
    );
    assert_eq!(chained(0, 2, 0), (DESCRIPTOR_FLAG_NEXT, 1));
    assert_eq!(
        chained(1, 2, DESCRIPTOR_FLAG_DEVICE_WRITES),
        (DESCRIPTOR_FLAG_DEVICE_WRITES, 0)
    );
}

/// The completion wait skips wakeups that leave the used index where it was, returns on the first
/// that moves it, and with a bound gives up after exactly that many wakeups.
#[test]
fn the_completion_wait_counts_wakeups_and_stops_at_the_bound() {
    // Moves on the third wakeup: found within a bound of three, and the wait stops there.
    let mut wakeups = 0;
    let moved = used_ring_moved(Some(COMPLETION_WAKEUPS), 7, || {
        wakeups += 1;
        if wakeups >= 3 { 8 } else { 7 }
    });
    assert!(moved);
    assert_eq!(wakeups, 3);

    // Never moves: gives up after exactly the bound.
    let mut wakeups = 0;
    let moved = used_ring_moved(Some(COMPLETION_WAKEUPS), 7, || {
        wakeups += 1;
        7
    });
    assert!(!moved);
    assert_eq!(wakeups, COMPLETION_WAKEUPS);

    // Unbounded: waits past any bound, and a wrap from u16::MAX to 0 is a move.
    let mut wakeups = 0u32;
    let moved = used_ring_moved(None, u16::MAX, || {
        wakeups += 1;
        if wakeups > 1000 { 0 } else { u16::MAX }
    });
    assert!(moved);
    assert_eq!(wakeups, 1001);
}

/// The bracketed read returns the first value read inside one generation, retries while the
/// generation moves across the read, and gives up after the bound on a generation that never
/// holds still.
#[test]
fn a_configuration_read_holds_only_inside_one_generation() {
    // A steady generation: the first read stands.
    assert_eq!(consistent_read(|| 3, || 0x1_0000_0002), Some(0x1_0000_0002));

    // A resize lands during the first read: the generation reads 0 before it and 1 after, so the
    // torn value is dropped and the second attempt, wholly inside generation 1, stands.
    let generations = [0u32, 1, 1, 1];
    let values = [0xdead_u64, 0x2000];
    let (mut g, mut v) = (0, 0);
    let read = consistent_read(
        || {
            g += 1;
            generations[g - 1]
        },
        || {
            v += 1;
            values[v - 1]
        },
    );
    assert_eq!(read, Some(0x2000));
    assert_eq!((g, v), (4, 2));

    // A generation that moves on every read: no value, after exactly the bound.
    let mut counter = 0u32;
    let mut reads = 0;
    let read = consistent_read(
        || {
            counter += 1;
            counter
        },
        || {
            reads += 1;
            7
        },
    );
    assert_eq!(read, None);
    assert_eq!(reads, CONFIGURATION_READ_ATTEMPTS);
}

#[test]
fn a_device_without_version_1_is_refused_and_only_offered_features_are_accepted() {
    // No VERSION_1 offered: refused, whatever else is offered.
    assert_eq!(acknowledged_high_features(0), None);
    assert_eq!(
        acknowledged_high_features(FEATURE_ACCESS_PLATFORM_HIGH_WORD),
        None
    );

    // Offered: acknowledged, with ACCESS_PLATFORM only when it was offered too.
    assert_eq!(
        acknowledged_high_features(FEATURE_VERSION_1_HIGH_WORD),
        Some(FEATURE_VERSION_1_HIGH_WORD)
    );
    assert_eq!(
        acknowledged_high_features(FEATURE_VERSION_1_HIGH_WORD | FEATURE_ACCESS_PLATFORM_HIGH_WORD),
        Some(FEATURE_VERSION_1_HIGH_WORD | FEATURE_ACCESS_PLATFORM_HIGH_WORD)
    );

    // A bit the device did not offer is never acknowledged.
    let offered = FEATURE_VERSION_1_HIGH_WORD | (1 << 5);
    let acknowledged = acknowledged_high_features(offered).unwrap();
    assert_eq!(acknowledged & !offered, 0);
}

// ---------------------------------------------------------------------------------------------
// The register map and the initialization sequence, against the virtio 1.2 tables
// (`crate::virtual_io_specification`), which are written from the OASIS specification text. The
// recorder logs each access, in the way virtio-drivers' `src/transport/fake.rs` does, so the tests
// assert on the sequence and not only on the values.
// ---------------------------------------------------------------------------------------------

use crate::virtual_io_specification::{
    Access, RecordingDevice, check_initialization, common_configuration as pci, feature, mmio,
    split_virtqueue, status,
};

/// A modern disk offering what QEMU's does: `VERSION_1`, `ACCESS_PLATFORM`, flush, block size and
/// indirect descriptors.
fn block_offer() -> u64 {
    (1 << feature::VERSION_1_BIT)
        | (1 << feature::ACCESS_PLATFORM_BIT)
        | (1 << feature::BLOCK_FLUSH_BIT)
        | (1 << feature::BLOCK_BLK_SIZE_BIT)
        | (1 << feature::INDIRECT_DESC_BIT)
}

/// Every mmio register offset the driver uses is the one in Table 4.1 (virtio 1.2 section 4.2.2).
#[test]
fn the_mmio_register_offsets_are_the_ones_in_the_specification() {
    assert_eq!(MAGIC_VALUE_REGISTER, mmio::MAGIC_VALUE);
    assert_eq!(DEVICE_FEATURES_REGISTER, mmio::DEVICE_FEATURES);
    assert_eq!(DEVICE_FEATURES_SELECT_REGISTER, mmio::DEVICE_FEATURES_SEL);
    assert_eq!(DRIVER_FEATURES_REGISTER, mmio::DRIVER_FEATURES);
    assert_eq!(DRIVER_FEATURES_SELECT_REGISTER, mmio::DRIVER_FEATURES_SEL);
    assert_eq!(INTERRUPT_STATUS_REGISTER, mmio::INTERRUPT_STATUS);
    assert_eq!(INTERRUPT_ACKNOWLEDGE_REGISTER, mmio::INTERRUPT_ACK);
    assert_eq!(STATUS_REGISTER, mmio::STATUS);
    assert_eq!(CONFIGURATION_GENERATION_REGISTER, mmio::CONFIG_GENERATION);
    assert_eq!(DEVICE_CONFIGURATION_REGISTER, mmio::CONFIG);
}

/// The status bits are section 2.1's, and the magic is section 4.2.2's.
#[test]
fn the_status_bits_are_the_ones_in_the_specification() {
    assert_eq!(DEVICE_STATUS_ACKNOWLEDGE, status::ACKNOWLEDGE);
    assert_eq!(DEVICE_STATUS_DRIVER, status::DRIVER);
    assert_eq!(DEVICE_STATUS_DRIVER_OK, status::DRIVER_OK);
    assert_eq!(DEVICE_STATUS_FEATURES_OK, status::FEATURES_OK);
    // The handshake's magic check, as a literal in `handshake_with_features`.
    let mut device = RecordingDevice::new(block_offer());
    assert_eq!(device.read(MAGIC_VALUE_REGISTER), mmio::MAGIC_VALUE_CONTENT);
}

/// Each feature the driver names is the specification's bit, in the word the registers carry it in
/// (sections 6 and 5.2.3).
#[test]
fn the_feature_bits_are_the_ones_in_the_specification() {
    assert_eq!(feature::word(feature::VERSION_1_BIT), 1);
    assert_eq!(
        FEATURE_VERSION_1_HIGH_WORD,
        feature::mask(feature::VERSION_1_BIT)
    );
    assert_eq!(feature::word(feature::ACCESS_PLATFORM_BIT), 1);
    assert_eq!(
        FEATURE_ACCESS_PLATFORM_HIGH_WORD,
        feature::mask(feature::ACCESS_PLATFORM_BIT)
    );
    assert_eq!(feature::word(feature::INDIRECT_DESC_BIT), 0);
    assert_eq!(
        FEATURE_INDIRECT_DESCRIPTORS_LOW_WORD,
        feature::mask(feature::INDIRECT_DESC_BIT)
    );
    assert_eq!(feature::word(feature::BLOCK_FLUSH_BIT), 0);
    assert_eq!(
        FEATURE_BLOCK_FLUSH_LOW_WORD,
        feature::mask(feature::BLOCK_FLUSH_BIT)
    );
    assert_eq!(feature::word(feature::BLOCK_BLK_SIZE_BIT), 0);
    assert_eq!(
        FEATURE_BLOCK_SIZE_LOW_WORD,
        feature::mask(feature::BLOCK_BLK_SIZE_BIT)
    );
}

/// The descriptor flags (section 2.7.5), the request types and header (section 5.2.6), the
/// configuration offset (section 5.2.4), and the sector size.
#[test]
fn the_descriptor_and_block_request_values_are_the_ones_in_the_specification() {
    assert_eq!(DESCRIPTOR_FLAG_NEXT, split_virtqueue::DESCRIPTOR_FLAG_NEXT);
    assert_eq!(
        DESCRIPTOR_FLAG_DEVICE_WRITES,
        split_virtqueue::DESCRIPTOR_FLAG_WRITE
    );
    assert_eq!(
        DESCRIPTOR_FLAG_INDIRECT,
        split_virtqueue::DESCRIPTOR_FLAG_INDIRECT
    );
    assert_eq!(
        BLOCK_REQUEST_READ,
        crate::virtual_io_specification::block::REQUEST_TYPE_IN
    );
    assert_eq!(
        BLOCK_REQUEST_WRITE,
        crate::virtual_io_specification::block::REQUEST_TYPE_OUT
    );
    assert_eq!(
        BLOCK_REQUEST_FLUSH,
        crate::virtual_io_specification::block::REQUEST_TYPE_FLUSH
    );
    assert_eq!(
        BLOCK_SIZE_CONFIGURATION_OFFSET_BYTES,
        crate::virtual_io_specification::block::CONFIGURATION_BLK_SIZE_OFFSET
    );
    assert_eq!(
        SECTOR_BYTES,
        crate::virtual_io_specification::block::SECTOR_BYTES
    );
    // The request header sits at 0x200 and its 16 bytes end before the data buffer at 0x400; the
    // one-byte status sits after the data (section 5.2.6).
    let header_bytes = crate::virtual_io_specification::block::REQUEST_HEADER_BYTES;
    assert!(REQUEST_HEADER_OFFSET_BYTES + header_bytes <= DATA_OFFSET_BYTES);
    assert!(DATA_OFFSET_BYTES + DATA_BUFFER_BYTES as u64 <= STATUS_OFFSET_BYTES);
    assert!(
        STATUS_OFFSET_BYTES + crate::virtual_io_specification::block::REQUEST_STATUS_BYTES
            <= DIRECT_MEMORY_ACCESS_WINDOW_BYTES
    );
}

/// The ring layout the kernel builds (`moho_abi::virtual_io`) holds the split virtqueue's sizes and
/// alignments for the queue size the driver uses (section 2.7).
#[test]
fn the_ring_layout_fits_and_aligns_as_a_split_virtqueue_requires() {
    use moho_abi::virtual_io::{
        AVAILABLE_RING_OFFSET_BYTES, DESCRIPTOR_TABLE_OFFSET_BYTES, QUEUE_ENTRIES,
        RING_BLOCK_BYTES, RINGS_END_OFFSET_BYTES, USED_RING_OFFSET_BYTES,
    };
    let n = u64::from(QUEUE_ENTRIES);
    // Section 2.7: the queue size is a power of two, at most 32768.
    assert!(n.is_power_of_two() && n <= 32768);
    assert_eq!(
        DESCRIPTOR_TABLE_OFFSET_BYTES % split_virtqueue::DESCRIPTOR_TABLE_ALIGNMENT,
        0
    );
    assert_eq!(
        AVAILABLE_RING_OFFSET_BYTES % split_virtqueue::AVAILABLE_RING_ALIGNMENT,
        0
    );
    assert_eq!(
        USED_RING_OFFSET_BYTES % split_virtqueue::USED_RING_ALIGNMENT,
        0
    );
    // No part overlaps the next, and the whole block ends where the layout says.
    assert!(
        DESCRIPTOR_TABLE_OFFSET_BYTES + split_virtqueue::descriptor_table_bytes(n)
            <= AVAILABLE_RING_OFFSET_BYTES
    );
    assert!(
        AVAILABLE_RING_OFFSET_BYTES + split_virtqueue::available_ring_bytes(n)
            <= USED_RING_OFFSET_BYTES
    );
    assert_eq!(
        RINGS_END_OFFSET_BYTES,
        USED_RING_OFFSET_BYTES + split_virtqueue::used_ring_bytes(n)
    );
    assert!(RINGS_END_OFFSET_BYTES <= RING_BLOCK_BYTES);
    assert_eq!(QUEUE_ENTRIES as usize, QUEUE_ENTRIES.into());
    // The descriptor the driver writes is 16 bytes (section 2.7.5).
    assert_eq!(split_virtqueue::DESCRIPTOR_BYTES, 16);
}

/// The common configuration offsets of the direct (virtio-pci) grant, with the width each field has
/// in section 4.1.4.3, which fixes the access size the driver must use.
#[test]
fn the_pci_common_configuration_offsets_are_the_ones_in_the_specification() {
    use direct::*;
    assert_eq!(COMMON_DEVICE_FEATURE_SELECT, pci::DEVICE_FEATURE_SELECT.0);
    assert_eq!(COMMON_DEVICE_FEATURE, pci::DEVICE_FEATURE.0);
    assert_eq!(COMMON_DRIVER_FEATURE_SELECT, pci::DRIVER_FEATURE_SELECT.0);
    assert_eq!(COMMON_DRIVER_FEATURE, pci::DRIVER_FEATURE.0);
    assert_eq!(
        COMMON_CONFIGURATION_INTERRUPT_VECTOR,
        pci::CONFIG_MSIX_VECTOR.0
    );
    assert_eq!(COMMON_DEVICE_STATUS, pci::DEVICE_STATUS.0);
    assert_eq!(COMMON_CONFIGURATION_GENERATION, pci::CONFIG_GENERATION.0);
    assert_eq!(COMMON_QUEUE_SELECT, pci::QUEUE_SELECT.0);
    assert_eq!(COMMON_QUEUE_ENTRIES_REGISTER, pci::QUEUE_SIZE.0);
    assert_eq!(COMMON_QUEUE_INTERRUPT_VECTOR, pci::QUEUE_MSIX_VECTOR.0);
    assert_eq!(COMMON_QUEUE_ENABLE, pci::QUEUE_ENABLE.0);
    assert_eq!(COMMON_QUEUE_NOTIFY_OFF, pci::QUEUE_NOTIFY_OFF.0);
    assert_eq!(COMMON_QUEUE_DESCRIPTOR, pci::QUEUE_DESC.0);
    assert_eq!(COMMON_QUEUE_DRIVER, pci::QUEUE_DRIVER.0);
    assert_eq!(COMMON_QUEUE_DEVICE, pci::QUEUE_DEVICE.0);
    // Each field sits at its natural alignment, which the widths make a check of the offsets.
    for (offset, width) in [
        pci::DEVICE_FEATURE_SELECT,
        pci::DEVICE_FEATURE,
        pci::DRIVER_FEATURE_SELECT,
        pci::DRIVER_FEATURE,
        pci::CONFIG_MSIX_VECTOR,
        pci::DEVICE_STATUS,
        pci::CONFIG_GENERATION,
        pci::QUEUE_SELECT,
        pci::QUEUE_SIZE,
        pci::QUEUE_MSIX_VECTOR,
        pci::QUEUE_ENABLE,
        pci::QUEUE_NOTIFY_OFF,
        pci::QUEUE_DESC,
        pci::QUEUE_DRIVER,
        pci::QUEUE_DEVICE,
    ] {
        assert_eq!(offset % width, 0);
    }
}

/// The disk's handshake, access by access: the exact sequence section 3.1.1 and section 4.2.2
/// give, with the features a flush-capable disk offers accepted and nothing else.
#[test]
fn the_block_handshake_makes_the_accesses_the_specification_orders() {
    let mut device = RecordingDevice::new(block_offer());
    let negotiated = handshake_with_features(&mut device, 0, true);
    assert!(negotiated.flush && negotiated.block_size);

    let both_low = FEATURE_BLOCK_FLUSH_LOW_WORD | FEATURE_BLOCK_SIZE_LOW_WORD;
    let (a, d, f, k) = (
        status::ACKNOWLEDGE,
        status::DRIVER,
        status::FEATURES_OK,
        status::DRIVER_OK,
    );
    assert_eq!(
        device.log,
        [
            Access::Read(mmio::MAGIC_VALUE),
            // Section 3.1.1 step 1 with section 2.4.2: reset, then read Status back.
            Access::Write(mmio::STATUS, 0),
            Access::Read(mmio::STATUS),
            // Steps 2 and 3.
            Access::Write(mmio::STATUS, a),
            Access::Write(mmio::STATUS, a | d),
            // Step 4: the low word, then the high word.
            Access::Write(mmio::DEVICE_FEATURES_SEL, 0),
            Access::Read(mmio::DEVICE_FEATURES),
            Access::Write(mmio::DRIVER_FEATURES_SEL, 0),
            Access::Write(mmio::DRIVER_FEATURES, both_low),
            Access::Write(mmio::DEVICE_FEATURES_SEL, 1),
            Access::Read(mmio::DEVICE_FEATURES),
            Access::Write(mmio::DRIVER_FEATURES_SEL, 1),
            Access::Write(
                mmio::DRIVER_FEATURES,
                feature::mask(feature::VERSION_1_BIT) | feature::mask(feature::ACCESS_PLATFORM_BIT)
            ),
            // Steps 5 and 6.
            Access::Write(mmio::STATUS, a | d | f),
            Access::Read(mmio::STATUS),
            // Step 7: queue 0 (section 5.2.2), the size the kernel drives.
            Access::SetupQueue {
                entries: u64::from(moho_abi::virtual_io::QUEUE_ENTRIES),
                queue: crate::virtual_io_specification::block::REQUEST_QUEUE,
            },
            // Step 8.
            Access::Write(mmio::STATUS, a | d | f | k),
        ]
    );
    // The indirect-descriptor bit was offered and not accepted: the kernel's ring validator does
    // not follow indirect tables.
    assert_eq!(
        device.accepted_features & (1 << feature::INDIRECT_DESC_BIT),
        0
    );
    check_initialization(
        &device,
        &[crate::virtual_io_specification::block::REQUEST_QUEUE],
    );
}

/// A device that does not offer flush or block size is not asked for them, and a device without
/// `ACCESS_PLATFORM` is not offered it back (a driver accepting a feature the device did not offer
/// fails negotiation, section 3.1.1 step 5).
#[test]
fn the_block_handshake_accepts_only_what_the_device_offered() {
    let mut device = RecordingDevice::new(1 << feature::VERSION_1_BIT);
    let negotiated = handshake_with_features(&mut device, 0, true);
    assert!(!negotiated.flush && !negotiated.block_size);
    assert_eq!(device.accepted_features, 1 << feature::VERSION_1_BIT);
    check_initialization(&device, &[0]);
}

/// A reset the device takes time over is waited out: the next write comes only after `Status` reads
/// 0 (section 2.4.2), however many reads that takes.
#[test]
fn the_block_handshake_waits_out_a_slow_reset() {
    let mut device = RecordingDevice::new(block_offer());
    device.reset_delay_reads = 3;
    handshake_with_features(&mut device, 0, false);
    let reads_before_acknowledge = device
        .log
        .iter()
        .skip_while(|access| **access != Access::Write(mmio::STATUS, 0))
        .take_while(|access| **access != Access::Write(mmio::STATUS, status::ACKNOWLEDGE))
        .filter(|access| **access == Access::Read(mmio::STATUS))
        .count();
    assert_eq!(reads_before_acknowledge, 4);
    check_initialization(&device, &[0]);
}

/// A device without `VIRTIO_F_VERSION_1` is refused before `FEATURES_OK` (section 6: a driver that
/// needs a modern device must not proceed without it).
#[test]
#[should_panic(expected = "VIRTIO_F_VERSION_1")]
fn the_block_handshake_refuses_a_device_without_version_1() {
    let mut device = RecordingDevice::new(0);
    handshake_with_features(&mut device, 0, false);
}

/// The net handshake, which `initialize_net` shares with the disk's feature rules, brings up both
/// queues of section 5.1.2 and accepts no low-word feature.
#[test]
fn the_net_handshake_sets_up_both_queues_in_the_specified_order() {
    let net = crate::virtual_io_specification::net::RECEIVE_QUEUE;
    let mut device = RecordingDevice::new(
        (1 << feature::VERSION_1_BIT) | (1 << feature::ACCESS_PLATFORM_BIT) | (1 << 5),
    );
    handshake_net(&mut device);
    assert_eq!(
        device.accepted_features & 0xffff_ffff,
        0,
        "no low-word net feature"
    );
    assert_eq!(NET_RECEIVE_QUEUE_NUMBER, net);
    assert_eq!(
        NET_TRANSMIT_QUEUE_NUMBER,
        crate::virtual_io_specification::net::TRANSMIT_QUEUE
    );
    assert_eq!(
        NET_HEADER_BYTES,
        crate::virtual_io_specification::net::HEADER_BYTES
    );
    check_initialization(
        &device,
        &[
            crate::virtual_io_specification::net::RECEIVE_QUEUE,
            crate::virtual_io_specification::net::TRANSMIT_QUEUE,
        ],
    );
}
