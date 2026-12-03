//! **The control requests the probe may send.** A transfer takes a [`Permitted`], and the only
//! ways to make one are [`permit`], which refuses every request not on its list, and
//! [`set_line_coding_back`], which returns to a serial adapter the coding it reported.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.

use universal_serial_bus_host::boot_keyboard::{BOOT_PROTOCOL, SET_IDLE, SET_PROTOCOL};
use universal_serial_bus_host::communications_device::{
    GET_LINE_CODING, LINE_CODING_BYTES, LineCoding, set_line_coding,
};
use universal_serial_bus_host::hub::{CLEAR_FEATURE, GET_STATUS, SET_FEATURE};
use universal_serial_bus_host::mass_storage::GET_MAXIMUM_LOGICAL_UNIT;
use universal_serial_bus_host::request::{
    Direction, GET_DESCRIPTOR, Recipient, RequestKind, SET_CONFIGURATION, SetupPacket,
};

/// The bit rate that puts an Arduino-style board into its bootloader when it is set and dropped.
const BOOTLOADER_BITS_PER_SECOND: u32 = 1200;

/// **A control transfer the probe may make**: its setup packet, and the data it sends, which only
/// a returned line coding has.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
#[derive(Debug, Clone, Copy)]
pub struct Permitted {
    setup: SetupPacket,
    data: Option<[u8; LINE_CODING_BYTES]>,
}

impl Permitted {
    /// The setup packet.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
    #[must_use]
    pub const fn setup(&self) -> SetupPacket {
        self.setup
    }

    /// The bytes of a host-to-device data stage; `None` when there is none.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
    #[must_use]
    pub const fn data(&self) -> Option<&[u8; LINE_CODING_BYTES]> {
        self.data.as_ref()
    }
}

/// `setup`, if the probe may send it. Refused: everything not listed here, which is every request
/// that carries data to a device, `SET_CONTROL_LINE_STATE`, `SEND_BREAK` and a storage reset.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
#[must_use]
pub fn permit(setup: SetupPacket) -> Option<Permitted> {
    use Direction::{DeviceToHost, HostToDevice};
    use Recipient::{Device, Interface, Other};
    use RequestKind::{Class, Standard};
    let kind = setup.request_type;
    let listed = match (
        kind.direction(),
        kind.kind(),
        kind.recipient(),
        setup.request,
    ) {
        (DeviceToHost, Standard, Device | Interface, GET_DESCRIPTOR)
        | (DeviceToHost, Class, Device, GET_DESCRIPTOR)
        | (DeviceToHost, Class, Other, GET_STATUS)
        | (DeviceToHost, Class, Interface, GET_MAXIMUM_LOGICAL_UNIT | GET_LINE_CODING) => true,
        (HostToDevice, Standard, Device, SET_CONFIGURATION)
        | (HostToDevice, Class, Other, SET_FEATURE | CLEAR_FEATURE)
        | (HostToDevice, Class, Interface, SET_IDLE) => setup.length == 0,
        (HostToDevice, Class, Interface, SET_PROTOCOL) => {
            setup.length == 0 && setup.value == BOOT_PROTOCOL
        }
        _ => false,
    };
    listed.then_some(Permitted { setup, data: None })
}

/// Why a line coding is not sent back.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineCodingKept {
    /// The reply is not a line coding the host crate accepts.
    NotALineCoding,
    /// The device is at 1200 bits per second, which is never sent.
    BootloaderBitRate,
}

/// **Send a serial adapter the coding it just reported**: `reply` is `GET_LINE_CODING`'s answer on
/// control interface `interface`.
///
/// # Errors
///
/// [`LineCodingKept`] when the reply is not a coding or is at 1200 bits per second.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
pub fn set_line_coding_back(interface: u8, reply: &[u8]) -> Result<Permitted, LineCodingKept> {
    let coding = LineCoding::from_le_bytes(reply).map_err(|_| LineCodingKept::NotALineCoding)?;
    if coding.bits_per_second() == BOOTLOADER_BITS_PER_SECOND {
        return Err(LineCodingKept::BootloaderBitRate);
    }
    Ok(Permitted {
        setup: set_line_coding(interface),
        data: Some(coding.to_le_bytes()),
    })
}

#[cfg(all(test, not(target_os = "none")))]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use universal_serial_bus_host::request::{RequestType, SetupPacket};

    use super::{LineCodingKept, permit, set_line_coding_back};

    /// Every request type, request and length there is, against the list written out by hand, so
    /// a request added to `permit` shows here and has to be argued for. Request 0x22 of type 0x21
    /// (`SET_CONTROL_LINE_STATE`), 0x20 (`SET_LINE_CODING`), 0x23 (`SEND_BREAK`), 0x09
    /// (`SET_REPORT`) and 0xff (a storage reset) are absent.
    #[test]
    fn only_these_requests_are_permitted() {
        let mut permitted = Vec::new();
        for (request_type, request) in (0..=255u8).flat_map(|t| (0..=255u8).map(move |r| (t, r))) {
            let Some(parsed) = RequestType::parse(request_type) else {
                continue;
            };
            for length in [0, 7] {
                let setup = SetupPacket {
                    request_type: parsed,
                    request,
                    value: 0,
                    index: 0,
                    length,
                };
                if permit(setup).is_some() {
                    permitted.push((request_type, request, length));
                }
            }
        }
        assert_eq!(
            permitted,
            [
                (0x00, 0x09, 0), // SET_CONFIGURATION
                (0x21, 0x0a, 0), // SET_IDLE
                (0x21, 0x0b, 0), // SET_PROTOCOL
                (0x23, 0x01, 0), // CLEAR_FEATURE on a hub port
                (0x23, 0x03, 0), // SET_FEATURE on a hub port
                (0x80, 0x06, 0), // GET_DESCRIPTOR
                (0x80, 0x06, 7),
                (0x81, 0x06, 0), // GET_DESCRIPTOR, of an interface's report descriptor
                (0x81, 0x06, 7),
                (0xa0, 0x06, 0), // GET_DESCRIPTOR, of a hub
                (0xa0, 0x06, 7),
                (0xa1, 0x21, 0), // GET_LINE_CODING
                (0xa1, 0x21, 7),
                (0xa1, 0xfe, 0), // GET_MAX_LUN
                (0xa1, 0xfe, 7),
                (0xa3, 0x00, 0), // GET_STATUS of a hub port
                (0xa3, 0x00, 7),
            ]
        );
    }

    /// The report protocol is the device's other mode, and the probe leaves it alone.
    #[test]
    fn a_boot_device_is_only_put_in_boot_protocol() {
        let mut setup = universal_serial_bus_host::boot_keyboard::set_boot_protocol(0);
        assert!(permit(setup).is_some());
        setup.value = 1;
        assert!(permit(setup).is_none());
    }

    /// 1200 baud in each framing the crate accepts, and a neighbor of it, which is sent back byte
    /// for byte.
    #[test]
    fn a_line_coding_goes_back_as_it_came_and_never_at_1200_baud() {
        for framing in [[0, 0, 8], [2, 2, 7], [1, 1, 5]] {
            let mut coding = [0u8; 7];
            coding[4..].copy_from_slice(&framing);
            coding[..4].copy_from_slice(&1200u32.to_le_bytes());
            assert_eq!(
                set_line_coding_back(0, &coding).map(|_| ()),
                Err(LineCodingKept::BootloaderBitRate)
            );
            coding[..4].copy_from_slice(&115_200u32.to_le_bytes());
            let sent = set_line_coding_back(3, &coding).map(|p| (p.data().copied(), p.setup()));
            let Ok((Some(data), setup)) = sent else {
                panic!("115200 baud is sent back");
            };
            assert_eq!(data, coding);
            assert_eq!((setup.request, setup.index, setup.length), (0x20, 3, 7));
        }
        assert_eq!(
            set_line_coding_back(0, &[0; 3]).map(|_| ()),
            Err(LineCodingKept::NotALineCoding)
        );
    }
}
