//! The lights a guest asked QEMU's USB keyboard for, read from QEMU's capture of that keyboard's
//! transfers (the device's `pcap` property, which every QEMU USB device has). A capture shows the
//! request and that the keyboard accepted it. It shows no lamp.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.

use std::path::{Path, PathBuf};

use super::boot::wait_until;

/// How long one press's request may take to reach the capture.
const REQUEST_SECONDS: u64 = 10;

/// `SET_REPORT` of one byte, the output report, to interface 0.
const SET_LIGHTS: [u8; 8] = [0x21, 0x09, 0x00, 0x02, 0x00, 0x00, 0x01, 0x00];

/// The Caps Lock bit of a keyboard's output report.
const CAPITALS_LOCK_LIT: u8 = 1 << 1;

/// A capture file's own header, a record's header, and the `usbmon` header a record's bytes start
/// with (Linux `Documentation/usb/usbmon.rst`, the 64-byte form).
const FILE_HEADER_BYTES: usize = 24;
const RECORD_HEADER_BYTES: usize = 16;
const USBMON_HEADER_BYTES: usize = 64;

/// The capture format's magic number and the link type of `usbmon` records.
const MAGIC: u32 = 0xa1b2_c3d4;
const LINK_TYPE_USB_LINUX_MMAPPED: u32 = 220;

/// `usbmon`'s transfer type for a control transfer.
const CONTROL: u8 = 2;

/// **One boot's capture of the keyboard's transfers**, in a directory made for that boot, so an
/// earlier boot's capture is never read. The directory goes when this does.
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
pub(super) struct KeyboardCapture {
    directory: PathBuf,
}

impl KeyboardCapture {
    /// Make the boot's directory. In `/tmp`, whose path holds neither the space nor the comma that
    /// a QEMU device option cannot carry.
    pub(super) fn new(boot: &str) -> std::io::Result<Self> {
        let directory = PathBuf::from(format!("/tmp/nife-usb-{boot}-{}", std::process::id()));
        // A killed run whose process number came round again.
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir(&directory)?;
        Ok(Self { directory })
    }

    /// Where QEMU writes the capture.
    pub(super) fn path(&self) -> PathBuf {
        self.directory.join("keyboard.pcap")
    }

    /// Where the capture stands, between two records.
    pub(super) fn position(&self) -> Result<usize, String> {
        let mut position = Err("the capture ended inside a record".to_string());
        wait_until(REQUEST_SECONDS, || {
            let bytes = read(&self.path());
            position = match whole_records(&bytes, 0) {
                Err(e) => Err(e),
                Ok((_, end)) if end == bytes.len() && end > 0 => Ok(end),
                Ok(_) => Err("the capture ended inside a record".to_string()),
            };
            position.is_ok()
        });
        position
    }

    /// Wait for the first lights request after `position` to be accepted with Caps Lock `lit` and
    /// no other light.
    pub(super) fn until_capitals_lock(&self, position: usize, lit: bool) -> Result<(), String> {
        let want = if lit { CAPITALS_LOCK_LIT } else { 0 };
        let mut answer = Ok(Progress::Waiting("no lights request"));
        wait_until(REQUEST_SECONDS, || {
            answer = first_lights_request(&read(&self.path()), position, want);
            !matches!(answer, Ok(Progress::Waiting(_)))
        });
        match answer? {
            Progress::Accepted => Ok(()),
            Progress::Waiting(what) => Err(format!("{what} in {REQUEST_SECONDS} seconds")),
        }
    }
}

impl Drop for KeyboardCapture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// The capture so far. QEMU makes the file when it makes the device, so none is an empty one.
fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_default()
}

/// How far the first lights request has come.
#[derive(Debug, PartialEq)]
enum Progress {
    /// Nothing decides it yet: what is missing.
    Waiting(&'static str),
    /// The keyboard accepted it.
    Accepted,
}

/// Whether the first lights request among the whole records after `position` asked for `want` and
/// was accepted. A refusal, another request or other lights is an error that names it.
fn first_lights_request(bytes: &[u8], position: usize, want: u8) -> Result<Progress, String> {
    let (records, _) = whole_records(bytes, position)?;
    let mut control = records.iter().filter(|r| r.transfer == CONTROL);
    let Some(request) = control.find(|r| r.kind == b'S' && r.setup[..2] == SET_LIGHTS[..2]) else {
        return Ok(Progress::Waiting("no lights request"));
    };
    if request.setup != SET_LIGHTS {
        return Err(format!("a lights request set up as {:02x?}", request.setup));
    }
    if request.data != [want] {
        return Err(format!(
            "a lights request of {:02x?}, not [{want:02x}]",
            request.data
        ));
    }
    // A control pipe has one transfer at a time, so this device's next control record is this
    // request's completion or another request that took its place.
    let Some(next) = control.find(|r| r.device == request.device) else {
        return Ok(Progress::Waiting("no answer to the lights request"));
    };
    if next.kind != b'C' {
        return Err("a lights request given up for another request".to_string());
    }
    if next.status != 0 {
        return Err(format!(
            "a lights request refused with status {}",
            next.status
        ));
    }
    Ok(Progress::Accepted)
}

/// One transfer's start (`S`) or completion (`C`).
struct Record<'a> {
    kind: u8,
    transfer: u8,
    device: u8,
    status: i32,
    setup: &'a [u8],
    data: &'a [u8],
}

/// The whole records from `position`, where a record starts (or zero, the file's header), and
/// where they end. A header or a record that is only partly written yet ends them.
fn whole_records(bytes: &[u8], position: usize) -> Result<(Vec<Record<'_>>, usize), String> {
    let mut records = Vec::new();
    let Some(header) = bytes.get(..FILE_HEADER_BYTES) else {
        return Ok((records, 0));
    };
    if word(header, 0) != MAGIC || word(header, 20) != LINK_TYPE_USB_LINUX_MMAPPED {
        return Err("QEMU's capture of the keyboard is in another format".to_string());
    }
    let mut at = position.max(FILE_HEADER_BYTES);
    while let Some(head) = bytes.get(at..at + RECORD_HEADER_BYTES) {
        let length = word(head, 8) as usize;
        if length < USBMON_HEADER_BYTES {
            return Err(format!("a captured record of {length} bytes"));
        }
        let start = at + RECORD_HEADER_BYTES;
        let Some(record) = bytes.get(start..start + length) else {
            break;
        };
        records.push(Record {
            kind: record[8],
            transfer: record[9],
            device: record[11],
            status: word(record, 28).cast_signed(),
            setup: &record[40..48],
            data: &record[USBMON_HEADER_BYTES..],
        });
        at = start + length;
    }
    Ok((records, at))
}

/// The little-endian word at `at`: QEMU writes the host's order, and the hosts are little-endian.
fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> Vec<u8> {
        let mut bytes = vec![0; FILE_HEADER_BYTES];
        bytes[..4].copy_from_slice(&MAGIC.to_le_bytes());
        bytes[20..].copy_from_slice(&LINK_TYPE_USB_LINUX_MMAPPED.to_le_bytes());
        bytes
    }

    fn record(kind: u8, transfer: u8, status: i32, setup: [u8; 8], data: &[u8]) -> Vec<u8> {
        let mut record = vec![0; USBMON_HEADER_BYTES];
        record[8] = kind;
        record[9] = transfer;
        record[11] = 3;
        record[28..32].copy_from_slice(&status.to_le_bytes());
        record[40..48].copy_from_slice(&setup);
        record.extend(data);
        let mut bytes = vec![0; RECORD_HEADER_BYTES];
        bytes[8..12].copy_from_slice(&u32::try_from(record.len()).unwrap().to_le_bytes());
        bytes.extend(record);
        bytes
    }

    fn lights(data: &[u8]) -> Vec<u8> {
        record(b'S', CONTROL, 0, SET_LIGHTS, data)
    }

    fn done(status: i32) -> Vec<u8> {
        record(b'C', CONTROL, status, [0; 8], &[])
    }

    /// A keystroke's report, which the keyboard answers between a request's two records.
    fn keystroke() -> Vec<u8> {
        record(b'C', 1, 0, [0; 8], &[0; 8])
    }

    /// QEMU writes the file while it is read: every length short of the whole capture is a wait,
    /// and neither a failure nor a pass.
    #[test]
    fn a_capture_cut_anywhere_is_a_wait() {
        let whole = [header(), lights(&[2]), keystroke(), done(0)].concat();
        for length in 0..whole.len() {
            assert!(
                matches!(
                    first_lights_request(&whole[..length], FILE_HEADER_BYTES, 2),
                    Ok(Progress::Waiting(_))
                ),
                "{length}"
            );
        }
        assert_eq!(
            first_lights_request(&whole, FILE_HEADER_BYTES, 2),
            Ok(Progress::Accepted)
        );
    }

    /// A request from before the press satisfies nothing, and its successor is judged by itself.
    #[test]
    fn only_a_request_after_the_position_counts() {
        let before = [header(), lights(&[2]), done(0)].concat();
        let position = whole_records(&before, 0).unwrap().1;
        assert_eq!(position, before.len());
        assert_eq!(
            first_lights_request(&before, position, 2),
            Ok(Progress::Waiting("no lights request"))
        );
        let off = [before.clone(), lights(&[0]), done(0)].concat();
        assert!(first_lights_request(&off, position, 2).is_err());
        assert_eq!(
            first_lights_request(&off, position, 0),
            Ok(Progress::Accepted)
        );
    }

    /// The request, its data and its own completion's status each fail it alone.
    #[test]
    fn a_request_that_is_wrong_in_one_way_fails() {
        let mut other_interface = SET_LIGHTS;
        other_interface[4] = 1;
        for wrong in [
            [lights(&[3]), done(0)].concat(),
            [lights(&[]), done(0)].concat(),
            [lights(&[2]), done(-32)].concat(),
            [record(b'S', CONTROL, 0, other_interface, &[2]), done(0)].concat(),
            // The second request's success is not the first's.
            [lights(&[2]), lights(&[2]), done(0)].concat(),
        ] {
            let capture = [header(), wrong].concat();
            assert!(first_lights_request(&capture, FILE_HEADER_BYTES, 2).is_err());
        }
    }
}
