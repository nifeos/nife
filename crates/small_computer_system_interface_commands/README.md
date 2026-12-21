# small_computer_system_interface_commands

Small computer system interface (SCSI) commands for a block device, without I/O. This crate builds
the command descriptor blocks a host sends to a direct-access device (a universal serial bus (USB)
stick, a disk behind a SCSI or USB Attached SCSI bridge). It parses the replies, from the layouts of
the T10 SCSI Primary Commands (`SPC-4`) and SCSI Block Commands (`SBC-3`) drafts. It moves no bytes:
the caller owns the transport. It is `no_std`, allocates nothing, has no `unsafe` and no dependency.

## The contract

- Each builder in `command` is a `const fn` that returns the command block as a fixed array:
  `TEST UNIT READY`, `INQUIRY`, `REQUEST SENSE`, `READ CAPACITY (10)` and `(16)`, `READ (10)`,
  `READ (16)`, `WRITE (10)`, `WRITE (16)`. The rest are `MODE SENSE (6)` and `(10)`,
  `SYNCHRONIZE CACHE (10)`, `START STOP UNIT` and `PREVENT ALLOW MEDIUM REMOVAL`. Addresses and
  lengths go in big-endian at their table offsets; every reserved bit and the `CONTROL` byte are
  zero.
- Each parser takes the bytes the device returned and answers a decoded value or a `ParseError`
  naming what was wrong. It checks the length before it reads, ignores bytes past the fields it
  reads, and never panics.
  - `StandardInquiryData::parse` needs 36 bytes and reads the peripheral qualifier and device
    type, the removable bit, the version and the vendor, product and revision strings.
  - `ReadCapacity10Data::parse` needs 8 bytes. A last address of `0xFFFF_FFFF` answers
    `NeedsReadCapacity16`; the caller then sends `READ CAPACITY (16)` and parses its reply with
    `Capacity::from_read_capacity_16`, which needs 12 bytes. Both refuse a block length of zero,
    and the (16) parse refuses a last address of `u64::MAX`, so `logical_block_count` never
    overflows.
  - `SenseData::parse` reads fixed format (response codes `0x70`, `0x71`) and descriptor format
    (`0x72`, `0x73`) and answers the sense key, the additional sense code and its qualifier, and
    whether the error is deferred. It refuses every other response code, vendor specific `0x7F`
    included, and refuses fixed-format data whose additional sense length ends before byte 13.
  - `ModeParameterHeader::from_mode_sense_6` and `from_mode_sense_10` read the header and its
    write-protect bit. Each refuses a header whose mode data length ends inside the header.
- Policy belongs to the caller: which `READ CAPACITY` to send first, which block lengths it accepts,
  how often it retries after `UNIT ATTENTION`.

## EXAMPLES

```rust
use small_computer_system_interface_commands::{
    command, AdditionalSense, ReadCapacity10Data, SenseData, SenseKey,
};

// Ask for the capacity; this device needs READ CAPACITY (16).
assert_eq!(command::read_capacity_10()[0], 0x25);
let reply = [0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x10, 0x00];
assert_eq!(ReadCapacity10Data::parse(&reply), Ok(ReadCapacity10Data::NeedsReadCapacity16));

// Read eight blocks from address 2048.
let read = command::read_16(2048, 8);
assert_eq!(read[0], 0x88);

// The device answered CHECK CONDITION; the sense data says there is no medium.
let mut sense = [0u8; 18];
sense[0] = 0x70;
sense[2] = 0x02;
sense[7] = 10;
sense[12] = 0x3A;
let sense = SenseData::parse(&sense).unwrap();
assert_eq!(sense.sense_key(), SenseKey::NOT_READY);
assert_eq!(sense.additional_sense(), AdditionalSense::MEDIUM_NOT_PRESENT);
```

## What is proven

Five Kani harnesses (`src/verification.rs`), each with a falsification patch that turns it red.
Over any reply up to a bound a few bytes past its longest read, each parser never panics, accepts
exactly the replies its layout allows, and reads each field from that field's own offset. The
`READ CAPACITY (10)` harness proves that `0xFFFF_FFFF` and only it asks for (16); the (16) harness
proves the block count cannot overflow. The builders are checked byte for byte by host tests.

## BUGS

- The `READ` and `WRITE` builders set no `FUA`, `DPO` or protection bits, `START STOP UNIT` sets no
  power condition, and `MODE SENSE (10)` cannot set `LLBAA`.
- `READ CAPACITY (16)`'s protection, physical block exponent and provisioning fields are not
  decoded.
- Sense data decodes only the key and the additional sense: descriptors, the `INFORMATION` field and
  the sense-key specific bytes are not read, and vendor-specific sense data is refused.
- `MODE SENSE` decodes only the header: block descriptors and mode pages are not read.
- The `INQUIRY` parse does not check the additional length against the 36 bytes it reads.
- No fuzz target yet.
- The API may still change before the first release; the names are provisional.

## Minimum Rust version

Rust 1.88.

## License

Licensed under either of MIT (`LICENSE-MIT`) or Apache-2.0 (`LICENSE-APACHE`), at your option.
