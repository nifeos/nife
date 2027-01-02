//! **The values the kernel, `xtask` and an instrumented EL0 (exception level 0) program agree on
//! for a coverage dump.** The kernel marks a loaded address space by finding [`MARKER`] in its segments and
//! starts a dump thread with start word 0 [`DUMP_MAGIC`]; the program writes its counters to a
//! host path built by [`path_for`] and [`profile_name`]; `xtask` reads the program name back out
//! of that file name with [`program_name_from_profile`].
//!
//! Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
//!
//! # EXAMPLES
//!
//! ```
//! let mut buffer = [0u8; 128];
//! assert_eq!(
//!     coverage_wire::profile_name("clock", 12, &mut buffer),
//!     Some("clock-12.profraw")
//! );
//! ```
//!
//! # BUGS
//!
//! - The marker is a fixed byte string, so it is the only way the kernel tells an instrumented
//!   program from any other loaded image.
//! - A profile name carries the program's id in decimal and no directory, so two profiles with
//!   the same program and id in one directory overwrite each other.

#![cfg_attr(not(test), no_std)]

/// The start word that asks an instrumented program to dump its coverage instead of running.
///
/// Used only in builds with the `coverage` feature, which measure and are never shipped or
/// packaged, so the value may change at any commit; a released package built with the feature would
/// make it an interface. Ruling: <https://github.com/nifeos/nife/pull/5448#issuecomment-8114580373>.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
pub const DUMP_MAGIC: u64 = 0x4e49_4645_434f_5631;

/// The byte string an instrumented program carries in its `.rodata` segment, which the kernel
/// looks for when it loads the image.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
pub const MARKER: [u8; 32] = *b"nife-program-coverage-marker-001";

/// Whether `bytes` contains [`MARKER`] anywhere.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
pub fn contains_marker(bytes: &[u8]) -> bool {
    bytes.windows(MARKER.len()).any(|window| window == MARKER)
}

/// Join `directory` and `name` with exactly one `/`, null (NUL)-terminated in `buffer`, and
/// return the path without its terminator.
///
/// Refuses an empty `directory` or `name`, and returns `None` when the path and its terminator do
/// not fit. The byte after the returned slice is 0.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
pub fn path_for<'a>(directory: &str, name: &str, buffer: &'a mut [u8; 512]) -> Option<&'a str> {
    if directory.is_empty() || name.is_empty() {
        return None;
    }
    let directory = directory.as_bytes();
    let name = name.as_bytes();
    let slash = usize::from(!directory.ends_with(b"/"));
    let len = directory.len() + slash + name.len();
    if len >= buffer.len() {
        return None;
    }
    buffer[..directory.len()].copy_from_slice(directory);
    let mut at = directory.len();
    if slash == 1 {
        buffer[at] = b'/';
        at += 1;
    }
    buffer[at..at + name.len()].copy_from_slice(name);
    buffer[len] = 0;
    core::str::from_utf8(&buffer[..len]).ok()
}

/// Format `<name>-<id>.profraw` into `buffer` and return it, or `None` when it does not fit or
/// `name` is empty.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
pub fn profile_name<'a>(name: &str, id: u64, buffer: &'a mut [u8; 128]) -> Option<&'a str> {
    if name.is_empty() {
        return None;
    }
    let mut digits = [0u8; 20];
    let mut digits_len = 0usize;
    let mut value = id;
    loop {
        digits[digits_len] = b'0' + (value % 10) as u8;
        digits_len += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    let suffix = b".profraw";
    let name = name.as_bytes();
    let len = name.len() + 1 + digits_len + suffix.len();
    if len > buffer.len() {
        return None;
    }
    let mut at = 0usize;
    buffer[..name.len()].copy_from_slice(name);
    at += name.len();
    buffer[at] = b'-';
    at += 1;
    for index in (0..digits_len).rev() {
        buffer[at] = digits[index];
        at += 1;
    }
    buffer[at..at + suffix.len()].copy_from_slice(suffix);
    core::str::from_utf8(&buffer[..len]).ok()
}

/// The program name in a `.profraw` file name of the form `<name>-<id>.profraw`, or `None` when
/// the file name has another shape.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
pub fn program_name_from_profile(file_name: &str) -> Option<&str> {
    let stem = file_name.strip_suffix(".profraw")?;
    let (name, id) = stem.rsplit_once('-')?;
    if name.is_empty() || id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(name)
}

/// The x86_64 debug console port the guest writes its framed profile stream to, which
/// `helpers/qemu-runner-x86_64.sh` attaches as `isa-debugcon,iobase=0xe9` under coverage. The
/// guest writer is `kernel/src/arch/x86_64/semihosting.rs`.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5361-riscv64-x86_64-coverage.
pub const X86_64_COVERAGE_PORT: u16 = 0xe9;

/// The longest record name a framed profile stream may carry, in bytes.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5361-riscv64-x86_64-coverage.
pub const MAXIMUM_RECORD_NAME: usize = 128;

/// Whether `name` is a file name a record may carry: nonempty, at most [`MAXIMUM_RECORD_NAME`] bytes,
/// no `/` or NUL, and neither `.` nor `..`.
fn record_name_is_valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAXIMUM_RECORD_NAME
        && !name.contains(['/', '\0'])
        && name != "."
        && name != ".."
}

/// Write `name`'s record header into `buffer` and return its bytes: the name's length as a `u32`
/// little-endian, then the name. `None` for a name [`record_name_is_valid`] refuses.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5361-riscv64-x86_64-coverage.
pub fn encode_record_header<'a>(name: &str, buffer: &'a mut [u8; 132]) -> Option<&'a [u8]> {
    if !record_name_is_valid(name) {
        return None;
    }
    buffer[..4].copy_from_slice(&(name.len() as u32).to_le_bytes());
    buffer[4..4 + name.len()].copy_from_slice(name.as_bytes());
    Some(&buffer[..4 + name.len()])
}

/// The four-byte header of a chunk of `length` bytes: `length` as a `u32` little-endian. `None`
/// for zero (the terminator is written by the caller) or a length above `u32::MAX`.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5361-riscv64-x86_64-coverage.
pub fn chunk_header(length: usize) -> Option<[u8; 4]> {
    if length == 0 {
        return None;
    }
    u32::try_from(length).ok().map(u32::to_le_bytes)
}

/// Read a record header from the start of `stream`, returning the name and the bytes after it.
/// `None` for a truncated or over-long header, a zero length, invalid UTF-8, or a name
/// [`record_name_is_valid`] refuses.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5361-riscv64-x86_64-coverage.
pub fn decode_record_header(stream: &[u8]) -> Option<(&str, &[u8])> {
    let length = u32::from_le_bytes(stream.get(..4)?.try_into().ok()?) as usize;
    if length == 0 || length > MAXIMUM_RECORD_NAME || stream.len() < 4 + length {
        return None;
    }
    let name = core::str::from_utf8(&stream[4..4 + length]).ok()?;
    if !record_name_is_valid(name) {
        return None;
    }
    Some((name, &stream[4 + length..]))
}

/// Read one chunk from the start of `stream`, returning its bytes and the rest of the stream. A
/// zero-length chunk is the record terminator: it returns an empty slice and the stream after
/// its four bytes. `None` for a stream too short to hold a header or the chunk it names.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5361-riscv64-x86_64-coverage.
pub fn decode_chunk(stream: &[u8]) -> Option<(&[u8], &[u8])> {
    let length = u32::from_le_bytes(stream.get(..4)?.try_into().ok()?) as usize;
    if length == 0 {
        return Some((&[], &stream[4..]));
    }
    if stream.len() < 4 + length {
        return None;
    }
    Some((&stream[4..4 + length], &stream[4 + length..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_marker_finds_it_at_zero_inside_a_larger_slice_and_not_when_absent() {
        assert!(contains_marker(&MARKER));
        let mut larger = [0u8; 40];
        larger[3..35].copy_from_slice(&MARKER);
        assert!(contains_marker(&larger));
        assert!(!contains_marker(b"nife-program-coverage-marker-002"));
        assert!(!contains_marker(b""));
        assert!(!contains_marker(&MARKER[..31]));
    }

    #[test]
    fn path_for_joins_with_one_slash_and_terminates() {
        let mut buffer = [0xAAu8; 512];
        let path = path_for("/host/programs/current", "clock-1.profraw", &mut buffer);
        assert_eq!(path, Some("/host/programs/current/clock-1.profraw"));
        let len = path.unwrap().len();
        assert_eq!(buffer[len], 0);

        let path = path_for("/host/programs/current/", "clock-1.profraw", &mut buffer);
        assert_eq!(path, Some("/host/programs/current/clock-1.profraw"));
    }

    #[test]
    fn path_for_refuses_empty_parts_and_overflow() {
        let mut buffer = [0u8; 512];
        assert_eq!(path_for("", "clock-1.profraw", &mut buffer), None);
        assert_eq!(path_for("/host", "", &mut buffer), None);

        let long = "a".repeat(600);
        assert_eq!(path_for("/host", &long, &mut buffer), None);

        let exact_fit = "b".repeat(510);
        let path = path_for("/", &exact_fit, &mut buffer);
        assert!(path.is_some());
        assert_eq!(path.unwrap().len(), 512 - 1);
    }

    #[test]
    fn profile_name_formats_decimal_ids_and_refuses_overflow() {
        let mut buffer = [0u8; 128];
        assert_eq!(
            profile_name("clock", 0, &mut buffer),
            Some("clock-0.profraw")
        );
        assert_eq!(
            profile_name("clock", 18446744073709551615, &mut buffer),
            Some("clock-18446744073709551615.profraw")
        );
        let long = "c".repeat(120);
        assert_eq!(profile_name(&long, 1, &mut buffer), None);
        assert_eq!(profile_name("", 1, &mut buffer), None);

        let exact_fit = "d".repeat(118);
        let name = profile_name(&exact_fit, 1, &mut buffer);
        assert_eq!(name.map(str::len), Some(128));
        let one_over = "d".repeat(119);
        assert_eq!(profile_name(&one_over, 1, &mut buffer), None);
    }

    #[test]
    fn program_name_from_profile_reads_names_and_refuses_other_shapes() {
        assert_eq!(program_name_from_profile("clock-12.profraw"), Some("clock"));
        assert_eq!(
            program_name_from_profile("network_time-client-12.profraw"),
            Some("network_time-client")
        );
        assert_eq!(program_name_from_profile("clock.profraw"), None);
        assert_eq!(program_name_from_profile("clock-12x.profraw"), None);
        assert_eq!(program_name_from_profile("clock-12.bin"), None);
        assert_eq!(program_name_from_profile("clock-.profraw"), None);
    }

    #[test]
    fn record_header_and_chunk_round_trip() {
        let mut buffer = [0u8; 132];
        let name = "kernel-unit.profraw";
        let header = encode_record_header(name, &mut buffer).unwrap();
        assert_eq!(&header[..4], &(name.len() as u32).to_le_bytes());
        let mut stream = header.to_vec();
        stream.extend_from_slice(&chunk_header(5).unwrap());
        stream.extend_from_slice(b"hello");
        stream.extend_from_slice(&[0, 0, 0, 0]);
        let (name, rest) = decode_record_header(&stream).unwrap();
        assert_eq!(name, "kernel-unit.profraw");
        let (chunk, rest) = decode_chunk(rest).unwrap();
        assert_eq!(chunk, b"hello");
        let (terminator, rest) = decode_chunk(rest).unwrap();
        assert!(terminator.is_empty());
        assert!(rest.is_empty());
    }

    #[test]
    fn record_header_refuses_invalid_names() {
        let mut buffer = [0u8; 132];
        assert_eq!(encode_record_header("", &mut buffer), None);
        let long = "a".repeat(MAXIMUM_RECORD_NAME + 1);
        assert_eq!(encode_record_header(&long, &mut buffer), None);
        for name in ["a/b", "a\0b", ".", ".."] {
            assert_eq!(encode_record_header(name, &mut buffer), None);
        }
        let mut stream = [0u8; 132];
        for name in ["", "a/b", "a\0b", ".", ".."] {
            stream[..4].copy_from_slice(&(name.len() as u32).to_le_bytes());
            stream[4..4 + name.len()].copy_from_slice(name.as_bytes());
            assert_eq!(decode_record_header(&stream[..4 + name.len()]), None);
        }
        stream[..4].copy_from_slice(&(MAXIMUM_RECORD_NAME as u32 + 1).to_le_bytes());
        assert_eq!(decode_record_header(&stream), None);
    }

    #[test]
    fn chunk_header_refuses_zero_length() {
        assert_eq!(chunk_header(0), None);
        assert_eq!(chunk_header(5), Some(5u32.to_le_bytes()));
        assert_eq!(chunk_header(usize::MAX), None);
    }

    #[test]
    fn decode_refuses_truncated_headers_and_chunks() {
        assert_eq!(decode_record_header(&[1, 0, 0]), None);
        assert_eq!(decode_record_header(&[5, 0, 0, 0, b'a']), None);
        assert_eq!(decode_chunk(&[1, 0, 0]), None);
        assert_eq!(decode_chunk(&[5, 0, 0, 0, b'a']), None);
    }

    #[test]
    fn decode_accepts_a_maximum_name_and_a_stream_that_ends_at_its_length() {
        let mut buffer = [0u8; 132];
        let name = "a".repeat(MAXIMUM_RECORD_NAME);
        let header = encode_record_header(&name, &mut buffer).unwrap();
        assert_eq!(header.len(), 4 + MAXIMUM_RECORD_NAME);
        assert_eq!(decode_record_header(header), Some((name.as_str(), &[][..])));

        let mut chunk = [0u8; 7];
        chunk[..4].copy_from_slice(&3u32.to_le_bytes());
        chunk[4..].copy_from_slice(b"abc");
        assert_eq!(decode_chunk(&chunk), Some((&b"abc"[..], &[][..])));
    }

    #[test]
    fn decode_chunk_terminator_is_empty() {
        let (chunk, rest) = decode_chunk(&[0, 0, 0, 0, 7, 8]).unwrap();
        assert!(chunk.is_empty());
        assert_eq!(rest, &[7, 8]);
    }

    #[test]
    fn x86_64_coverage_port_is_the_debug_console() {
        assert_eq!(X86_64_COVERAGE_PORT, 0xe9);
    }
}
