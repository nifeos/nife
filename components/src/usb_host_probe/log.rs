//! **The probe's log lines**, each starting `usb-probe: ` and naming its device by [`Path`]. A dump
//! repeats its length and each line's offset, so a fixture is cut from the log by name and checked
//! against its length.
//!
//! A string descriptor is logged only by [`plan_reply`], which prints a serial number's index and
//! length and never its text, and [`Dump`] has no string kind.
//!
//! # BUGS
//!
//! - A device that repeats its serial number in its product string or its inquiry data has it
//!   printed. Read a transcript before publishing it.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.

use core::fmt::{self, Debug, Display, Write};

use universal_serial_bus_host::descriptor::StringDescriptor;
use universal_serial_bus_host::enumeration::EnumerationStep;

/// How many bytes of a dump one line holds.
const DUMP_LINE_BYTES: usize = 32;

/// **Where a device is**: its root port, then the hub port at each tier of its route, as `1.3.2`
/// for a device on port 2 of a hub on port 3 of a hub on root port 1.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Path {
    /// The controller's root port number.
    pub root_port: u8,
    /// The xHCI route string: four bits a tier, the first tier lowest.
    pub route: u32,
}

impl Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.root_port)?;
        let mut route = self.route;
        while route & 0xf != 0 {
            write!(f, ".{}", route & 0xf)?;
            route >>= 4;
        }
        Ok(())
    }
}

/// What a dump holds. There is no string.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dump {
    /// The device descriptor's first eight bytes.
    DeviceFirstBytes,
    /// The device descriptor.
    Device,
    /// A configuration's header.
    ConfigurationHeader(u8),
    /// A whole configuration, by index.
    Configuration(u8),
    /// The languages the strings are offered in.
    Languages,
    /// A hub descriptor.
    Hub,
    /// A `SuperSpeed` hub descriptor.
    SuperSpeedHub,
    /// A hub port's status, by port.
    PortStatus(u16),
    /// An interface's report descriptor.
    ReportDescriptor(u8),
    /// A keyboard or mouse report.
    BootReport,
    /// A serial adapter's line coding.
    LineCoding,
    /// The standard inquiry data.
    Inquiry,
}

impl Display for Dump {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Dump::DeviceFirstBytes => f.write_str("device-first-bytes"),
            Dump::Device => f.write_str("device"),
            Dump::ConfigurationHeader(index) => write!(f, "configuration-header {index}"),
            Dump::Configuration(index) => write!(f, "configuration {index}"),
            Dump::Languages => f.write_str("languages"),
            Dump::Hub => f.write_str("hub"),
            Dump::SuperSpeedHub => f.write_str("super-speed-hub"),
            Dump::PortStatus(port) => write!(f, "port-status port {port}"),
            Dump::ReportDescriptor(interface) => {
                write!(f, "report-descriptor interface {interface}")
            }
            Dump::BootReport => f.write_str("boot-report"),
            Dump::LineCoding => f.write_str("line-coding"),
            Dump::Inquiry => f.write_str("inquiry"),
        }
    }
}

/// `bytes <path> <what> at <offset> of <length>: <hex>`, a line for each [`DUMP_LINE_BYTES`].
///
/// # Errors
///
/// As `out` gives.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
pub fn bytes(out: &mut dyn Write, path: Path, what: Dump, bytes: &[u8]) -> fmt::Result {
    if bytes.is_empty() {
        return writeln!(out, "usb-probe: bytes {path} {what} at 0 of 0:");
    }
    for (line, chunk) in bytes.chunks(DUMP_LINE_BYTES).enumerate() {
        write!(
            out,
            "usb-probe: bytes {path} {what} at {} of {}:",
            line * DUMP_LINE_BYTES,
            bytes.len()
        )?;
        for byte in chunk {
            write!(out, " {byte:02x}")?;
        }
        writeln!(out)?;
    }
    Ok(())
}

/// **The device's reply to one step of the enumeration plan.** `index` is the string's index, from
/// the setup packet. A serial number is withheld; a language or a name is printed.
///
/// # Errors
///
/// As `out` gives.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
pub fn plan_reply(
    out: &mut dyn Write,
    path: Path,
    step: EnumerationStep,
    index: u8,
    reply: &[u8],
) -> fmt::Result {
    let dump = match step {
        EnumerationStep::ReadControlPacketSize => Dump::DeviceFirstBytes,
        EnumerationStep::ReadDeviceDescriptor => Dump::Device,
        EnumerationStep::ReadConfigurationHeader => Dump::ConfigurationHeader(0),
        EnumerationStep::ReadConfiguration => Dump::Configuration(0),
        EnumerationStep::ReadLanguages => Dump::Languages,
        EnumerationStep::ReadManufacturerString => {
            return string(out, path, "manufacturer", index, reply);
        }
        EnumerationStep::ReadProductString => return string(out, path, "product", index, reply),
        EnumerationStep::ReadSerialNumberString => {
            return writeln!(
                out,
                "usb-probe: string {path} serial-number index {index} length {} withheld",
                reply.len()
            );
        }
        // A step this build does not know may carry anything, so nothing of it is printed.
        _ => return Ok(()),
    };
    bytes(out, path, dump, reply)
}

fn string(out: &mut dyn Write, path: Path, what: &str, index: u8, reply: &[u8]) -> fmt::Result {
    write!(
        out,
        "usb-probe: string {path} {what} index {index} length {} ",
        reply.len()
    )?;
    let descriptor = match StringDescriptor::parse(reply) {
        Ok(descriptor) => descriptor,
        Err(refusal) => return writeln!(out, "refused {refusal:?}"),
    };
    out.write_char('"')?;
    for c in descriptor.decode_utf16() {
        // Escaped, so a device cannot start a line of its own.
        write!(
            out,
            "{}",
            c.unwrap_or(char::REPLACEMENT_CHARACTER).escape_debug()
        )?;
    }
    out.write_str("\"\n")
}

/// `result <path> configuration <index> <function> ok <answer>`, or `refused <why>`.
///
/// # Errors
///
/// As `out` gives.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
pub fn result(
    out: &mut dyn Write,
    path: Path,
    configuration: u8,
    function: &str,
    answer: Result<&dyn Debug, &dyn Debug>,
) -> fmt::Result {
    let (word, answer) = match answer {
        Ok(answer) => ("ok", answer),
        Err(refusal) => ("refused", refusal),
    };
    writeln!(
        out,
        "usb-probe: result {path} configuration {configuration} {function} {word} {answer:?}"
    )
}

/// The vendor, product and revision of standard inquiry data, with every byte outside printable
/// ASCII as `.`; the peripheral type; and how long the data was if it is too short to hold them.
///
/// # Errors
///
/// As `out` gives.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
pub fn inquiry_data(out: &mut dyn Write, path: Path, data: &[u8]) -> fmt::Result {
    let &[peripheral, _, _, _, _, _, _, _, ref names @ ..] = data else {
        return writeln!(
            out,
            "usb-probe: exchange {path} mass_storage inquiry short length {}",
            data.len()
        );
    };
    write!(
        out,
        "usb-probe: exchange {path} mass_storage inquiry peripheral {peripheral:#04x}"
    )?;
    for (name, from, to) in [("vendor", 0, 8), ("product", 8, 24), ("revision", 24, 28)] {
        write!(out, " {name} \"")?;
        for &byte in names.get(from..to.min(names.len())).unwrap_or_default() {
            let shown = if byte == b' ' || (byte.is_ascii_graphic() && byte != b'"') {
                char::from(byte)
            } else {
                '.'
            };
            out.write_char(shown)?;
        }
        out.write_char('"')?;
    }
    writeln!(out)
}

#[cfg(all(test, not(target_os = "none")))]
mod tests {
    extern crate std;

    use std::string::String;
    use std::vec::Vec;

    use universal_serial_bus_host::descriptor::Speed;
    use universal_serial_bus_host::device_state::BusAddress;
    use universal_serial_bus_host::enumeration::{Enumeration, EnumerationProgress};

    use super::{Dump, Path, bytes, inquiry_data, plan_reply};

    const AT: Path = Path {
        root_port: 3,
        route: 0x12,
    };

    fn string_descriptor(text: &str) -> Vec<u8> {
        let mut bytes = std::vec![(2 + 2 * text.len()) as u8, 3];
        for unit in text.encode_utf16() {
            bytes.extend(unit.to_le_bytes());
        }
        bytes
    }

    /// The whole plan, strings included, against a device whose serial number is a word that
    /// appears nowhere else, logging every reply as the probe does. The manufacturer and product
    /// are there, so the log was reached; the serial number is not, as text, as hex bytes or as a
    /// dump of any kind.
    #[test]
    fn a_serial_number_never_reaches_the_log() {
        let device = [
            18, 1, 0, 2, 0, 0, 0, 64, 0x34, 0x12, 0x78, 0x56, 0, 1, 1, 2, 3, 1,
        ];
        let configuration = [9, 2, 18, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 0, 0xff, 0, 0, 0];
        let mut log = String::new();
        let mut plan = Enumeration::new(Speed::Full, BusAddress::new(1).unwrap()).with_strings();
        let mut withheld = 0;
        loop {
            let setup = plan.transfer().setup_packet;
            let index = setup.value as u8;
            let reply = match (setup.request, setup.value >> 8, index) {
                (6, 1, _) => device[..usize::from(setup.length_bytes).min(18)].to_vec(),
                (6, 2, _) => configuration[..usize::from(setup.length_bytes).min(18)].to_vec(),
                (6, 3, 0) => std::vec![4, 3, 9, 4],
                (6, 3, 1) => string_descriptor("Maker\n"),
                (6, 3, 2) => string_descriptor("Thing"),
                (6, 3, 3) => {
                    withheld += 1;
                    string_descriptor("XYZZY")
                }
                _ => Vec::new(),
            };
            plan_reply(&mut log, AT, plan.step(), index, &reply).unwrap();
            match plan.advance(&reply).unwrap() {
                EnumerationProgress::Continue(next) => plan = next,
                EnumerationProgress::Enumerated(_) => break,
            }
        }
        assert_eq!(withheld, 1, "the device was asked for its serial number");
        assert!(log.contains("string 3.2.1 manufacturer index 1 length 14 \"Maker\\n\"\n"));
        assert!(log.contains("string 3.2.1 product index 2 length 12 \"Thing\"\n"));
        assert!(log.contains("string 3.2.1 serial-number index 3 length 12 withheld\n"));
        assert!(!log.contains("XYZZY"));
        assert!(!log.contains("58 00 59"), "the string's bytes: {log}");
    }

    /// A dump is put back together from its lines: each has its offset and the whole length.
    #[test]
    fn a_dump_says_where_each_line_goes() {
        let mut log = String::new();
        let long: Vec<u8> = (0..33).collect();
        bytes(&mut log, AT, Dump::Configuration(1), &long).unwrap();
        bytes(&mut log, AT, Dump::Hub, &[]).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("usb-probe: bytes 3.2.1 configuration 1 at 0 of 33: 00 01"));
        assert_eq!(
            lines[1],
            "usb-probe: bytes 3.2.1 configuration 1 at 32 of 33: 20"
        );
        assert_eq!(lines[2], "usb-probe: bytes 3.2.1 hub at 0 of 0:");
    }

    /// Inquiry data cut off inside a name prints what came, and quotes and control bytes cannot
    /// end the field or the line.
    #[test]
    fn inquiry_names_are_printed_as_far_as_they_came() {
        let mut data = std::vec![0u8, 0x80, 4, 2, 31, 0, 0, 0];
        data.extend(b"A\"B\nC   PRODUCT");
        let mut log = String::new();
        inquiry_data(&mut log, AT, &data).unwrap();
        inquiry_data(&mut log, AT, &data[..5]).unwrap();
        assert_eq!(
            log,
            "usb-probe: exchange 3.2.1 mass_storage inquiry peripheral 0x00 \
             vendor \"A.B.C   \" product \"PRODUCT\" revision \"\"\n\
             usb-probe: exchange 3.2.1 mass_storage inquiry short length 5\n"
        );
    }
}
