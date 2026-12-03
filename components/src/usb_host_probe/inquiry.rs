//! **The one command the probe sends a storage device**: an `INQUIRY` for the 36 standard bytes
//! (SCSI Primary Commands-4 section 6.6.1). Those bytes end before the vendor specific field,
//! where some devices keep their serial number.
//!
//! [`CommandBytes`] is what a bulk `OUT` transfer takes, and only [`Inquiry::next`] makes one, so
//! no other command block can be sent. Anything but a passed status ends the exchange.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.

use universal_serial_bus_host::mass_storage::{
    COMMAND_BLOCK_WRAPPER_BYTES, COMMAND_STATUS_WRAPPER_BYTES, CommandBlockWrapper, CommandStatus,
    LogicalUnit,
};
use universal_serial_bus_host::request::Direction;

/// The `INQUIRY` operation code (SPC-4 section 6.6).
const INQUIRY_OPERATION_CODE: u8 = 0x12;

/// How many bytes the `INQUIRY` asks for.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
pub const INQUIRY_BYTES: usize = 36;

/// The wrapper's tag, which the status repeats. One command, so one tag.
const TAG: u32 = 0x1209;

/// **An `INQUIRY`'s command block wrapper**, ready for the bulk `OUT` endpoint.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
#[derive(Debug, Clone, Copy)]
pub struct CommandBytes([u8; COMMAND_BLOCK_WRAPPER_BYTES]);

impl CommandBytes {
    /// The wrapper's bytes.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; COMMAND_BLOCK_WRAPPER_BYTES] {
        &self.0
    }
}

/// What to do next.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
#[derive(Debug, Clone, Copy)]
pub enum Action {
    /// Send this on the bulk `OUT` endpoint.
    Send(CommandBytes),
    /// Read this many bytes from the bulk `IN` endpoint: the inquiry data.
    ReceiveData(usize),
    /// Read this many bytes from the bulk `IN` endpoint: the status.
    ReceiveStatus(usize),
}

/// How an exchange ended.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The command passed.
    Passed,
    /// The command failed.
    Failed,
    /// The device says it lost step with the host.
    PhaseError,
    /// The status is not one for this command.
    NotAStatus,
    /// A transfer failed or stalled.
    TransferFailed,
}

/// What an exchange does after a transfer.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
#[derive(Debug, Clone, Copy)]
pub enum Progress {
    /// Carry out the returned exchange's next action.
    Continue(Inquiry),
    /// Nothing more is sent to the device.
    Ended(End),
}

#[derive(Debug, Clone, Copy)]
enum Stage {
    Command,
    Data,
    Status,
}

/// **One `INQUIRY`, transfer by transfer.**
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
#[derive(Debug, Clone, Copy)]
pub struct Inquiry {
    wrapper: CommandBlockWrapper,
    stage: Stage,
}

impl Inquiry {
    /// An exchange with logical unit 0. `None` never happens: the block is six bytes, which the
    /// host crate accepts.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
    #[must_use]
    pub fn new() -> Option<Inquiry> {
        let block = [INQUIRY_OPERATION_CODE, 0, 0, 0, INQUIRY_BYTES as u8, 0];
        let wrapper = CommandBlockWrapper::new(
            TAG,
            INQUIRY_BYTES as u32,
            Direction::DeviceToHost,
            LogicalUnit::FIRST,
            &block,
        )
        .ok()?;
        Some(Inquiry {
            wrapper,
            stage: Stage::Command,
        })
    }

    /// The next transfer.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
    #[must_use]
    pub fn next(&self) -> Action {
        match self.stage {
            Stage::Command => Action::Send(CommandBytes(self.wrapper.to_le_bytes())),
            Stage::Data => Action::ReceiveData(INQUIRY_BYTES),
            Stage::Status => Action::ReceiveStatus(COMMAND_STATUS_WRAPPER_BYTES),
        }
    }

    /// Move on past the transfer [`Inquiry::next`] named: the bytes it received, or `None` when it
    /// failed.
    ///
    /// Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.
    #[must_use]
    pub fn consume(self, received: Option<&[u8]>) -> Progress {
        let Some(received) = received else {
            return Progress::Ended(End::TransferFailed);
        };
        let stage = match self.stage {
            Stage::Command => Stage::Data,
            Stage::Data => Stage::Status,
            Stage::Status => {
                return Progress::Ended(match self.wrapper.check_status(received) {
                    Ok(CommandStatus::Passed { .. }) => End::Passed,
                    Ok(CommandStatus::Failed { .. }) => End::Failed,
                    Ok(CommandStatus::PhaseError) => End::PhaseError,
                    Err(_) => End::NotAStatus,
                });
            }
        };
        Progress::Continue(Inquiry { stage, ..self })
    }
}

#[cfg(all(test, not(target_os = "none")))]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::{Action, End, INQUIRY_BYTES, Inquiry, Progress};

    /// A device that answers the data stage with `data` (`None` stalls it) and the status stage
    /// with status byte `status`. What it was sent, and how the exchange ended.
    fn run(send: bool, data: Option<usize>, status: Option<u8>) -> (Vec<[u8; 31]>, End) {
        let mut sent = Vec::new();
        let mut exchange = Inquiry::new().expect("a six byte block");
        loop {
            let mut answer = [0u8; 64];
            let received = match exchange.next() {
                Action::Send(command) => {
                    sent.push(*command.as_bytes());
                    send.then_some(0)
                }
                Action::ReceiveData(bytes) => data.map(|n| n.min(bytes)),
                Action::ReceiveStatus(bytes) => status.map(|status| {
                    answer[..4].copy_from_slice(b"USBS");
                    answer[4..8].copy_from_slice(&0x1209u32.to_le_bytes());
                    answer[12] = status;
                    bytes
                }),
            };
            match exchange.consume(received.map(|n| &answer[..n])) {
                Progress::Continue(next) => exchange = next,
                Progress::Ended(end) => return (sent, end),
            }
        }
    }

    /// Every way a device can answer: nothing, a stall at each stage, short and whole data, and
    /// each status byte, reserved ones included. It is sent at most one command, the same
    /// `INQUIRY` every time, so a failed status is followed by nothing.
    #[test]
    fn a_storage_device_is_only_ever_sent_one_inquiry() {
        let mut ends = Vec::new();
        for send in [false, true] {
            for data in [None, Some(0), Some(5), Some(INQUIRY_BYTES)] {
                for status in [None, Some(0), Some(1), Some(2), Some(3), Some(0xff)] {
                    let (sent, end) = run(send, data, status);
                    assert_eq!(sent.len(), 1, "{send} {data:?} {status:?}");
                    let command = sent[0];
                    assert_eq!(&command[..4], b"USBC");
                    assert_eq!(command[8..12], 36u32.to_le_bytes(), "bytes asked for");
                    assert_eq!(command[12], 0x80, "data comes from the device");
                    assert_eq!(command[13..15], [0, 6], "unit 0, a six byte block");
                    assert_eq!(command[15..21], [0x12, 0, 0, 0, 36, 0], "INQUIRY");
                    if !ends.contains(&end) {
                        ends.push(end);
                    }
                }
            }
        }
        assert_eq!(
            ends,
            [
                End::TransferFailed,
                End::Passed,
                End::Failed,
                End::PhaseError,
                End::NotAStatus
            ]
        );
    }
}
