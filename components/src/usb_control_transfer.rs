//! **Which way a control transfer's status stage flows**, for `usb_keyboard_driver`, kept here so
//! a host test can pin it.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by lane/xhci-status-stage-direction.

use extensible_host_controller_interface::{Direction, TransferType};

/// The status stage's direction for a transfer of `transfer_type`: opposite to the data stage, and
/// [`Direction::In`] when there is none (xHCI 1.2 section 4.11.2.2, USB 2.0 section 8.5.3). QEMU
/// completes a status stage sent the wrong way, so no emulated boot checks this.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/xhci-status-stage-direction.
#[must_use]
pub const fn status_stage_direction(transfer_type: TransferType) -> Direction {
    match transfer_type {
        TransferType::DeviceToHost => Direction::Out,
        TransferType::HostToDevice | TransferType::NoDataStage => Direction::In,
    }
}

#[cfg(all(test, not(target_os = "none")))]
mod tests {
    use extensible_host_controller_interface::{TransferRequestBlock, TransferType};

    use super::status_stage_direction;

    /// Bit 16 of the status stage's fourth double word (xHCI 1.2 section 6.4.1.2.3), as the
    /// controller reads it: 1 is device to host.
    fn direction_bit(transfer_type: TransferType) -> u32 {
        let status = TransferRequestBlock::status(status_stage_direction(transfer_type));
        (status.double_words()[3] >> 16) & 1
    }

    /// The three kinds in one array, so a direction inverted for any of them shows beside the rest.
    #[test]
    fn the_status_stage_flows_against_the_data_stage_and_in_when_there_is_none() {
        let bits = [
            TransferType::DeviceToHost,
            TransferType::HostToDevice,
            TransferType::NoDataStage,
        ]
        .map(direction_bit);
        assert_eq!(bits, [0, 1, 1], "data in, data out, no data");
    }
}
