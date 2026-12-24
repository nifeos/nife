//! **What `usb_keyboard_driver` puts on the ring for one control transfer**, kept here so a host
//! test reads the blocks the driver places and not a copy of the choice behind them.
//!
//! `clippy.toml` disallows the three stage builders everywhere else, so lint refuses a stage built
//! outside this module. It does not see one made with `TransferRequestBlock::from_double_words`.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by lane/xhci-status-stage-direction.

use extensible_host_controller_interface::{
    Direction, ProducerRing, TransferByteCount, TransferRequestBlock,
    TransferRequestBlockPlacement, TransferType,
};
use memory_address_kinds::VirtualDeviceAddress;
use universal_serial_bus_host::request::SetupPacket;

/// Where a placed control transfer's later stages are, as the physical addresses their completion
/// events name.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/xhci-status-stage-direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacedControlTransfer {
    /// The data stage, if the transfer has one.
    pub data_at: Option<u64>,
    /// The status stage, whose completion ends the transfer.
    pub status_at: u64,
}

/// **Place every stage of one control transfer on `ring`, or none**, handing each placement to
/// `put` in ring order. `length` bytes of data go through `buffer` (physical); `None` is a ring
/// without room for all the stages, or a `length` one block cannot carry, and nothing was placed.
///
/// The status stage flows opposite to the data stage, and [`Direction::In`] when there is none
/// (xHCI 1.2 section 4.11.2.2, USB 2.0 section 8.5.3). QEMU completes a status stage sent the
/// wrong way, so no emulated boot checks this.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/xhci-status-stage-direction.
#[expect(
    clippy::disallowed_methods,
    reason = "the one place the stage builders are called"
)]
#[must_use]
pub fn place_control_transfer(
    ring: &mut ProducerRing,
    setup: SetupPacket,
    buffer: u64,
    length: u16,
    mut put: impl FnMut(TransferRequestBlockPlacement),
) -> Option<PlacedControlTransfer> {
    let (transfer_type, data, status) = match (length > 0, setup.is_device_to_host()) {
        (false, _) => (TransferType::NoDataStage, None, Direction::In),
        (true, true) => (
            TransferType::DeviceToHost,
            Some(Direction::In),
            Direction::Out,
        ),
        (true, false) => (
            TransferType::HostToDevice,
            Some(Direction::Out),
            Direction::In,
        ),
    };
    let count = TransferByteCount::new(u32::from(length))?;
    let setup = TransferRequestBlock::setup(setup.to_u64(), transfer_type);
    let data = data.map(|direction| {
        TransferRequestBlock::data(VirtualDeviceAddress::new(buffer), count, direction)
    });
    let status = TransferRequestBlock::status(status);

    // The ring is `Copy`, so the trial places on a copy: the controller never sees a setup stage
    // with no status stage.
    let mut trial = *ring;
    for block in [Some(setup), data, Some(status)].into_iter().flatten() {
        let _ = trial.try_enqueue(block)?;
    }

    let mut place = |block| {
        let placement = ring.try_enqueue(block)?;
        put(placement);
        Some(
            ring.entry_direct_memory_access_bus_address(placement.index)
                .get(),
        )
    };
    place(setup)?;
    let data_at = match data {
        Some(data) => Some(place(data)?),
        None => None,
    };
    Some(PlacedControlTransfer {
        data_at,
        status_at: place(status)?,
    })
}

#[cfg(all(test, not(target_os = "none")))]
mod tests {
    use extensible_host_controller_interface::ProducerRing;
    use extensible_host_controller_interface::transfer_request_block_type::{DATA, SETUP, STATUS};
    use memory_address_kinds::VirtualDeviceAddress;
    use universal_serial_bus_host::request::SetupPacket;

    use super::place_control_transfer;

    /// The blocks after the setup stage, in ring order: each one's type, and bit 16 of its fourth
    /// double word, which is the direction of a data or a status stage and 1 for device to host
    /// (xHCI 1.2 sections 6.4.1.2.2 and 6.4.1.2.3).
    fn after_setup(setup: SetupPacket, length: u16) -> [Option<(u8, u32)>; 2] {
        let mut ring = ProducerRing::new(VirtualDeviceAddress::new(0x1000), 16);
        let mut blocks = [None; 3];
        let mut next = blocks.iter_mut();
        place_control_transfer(&mut ring, setup, 0x8000, length, |p| {
            let block = p.transfer_request_block;
            *next.next().expect("three stages at most") =
                Some((block.kind(), (block.double_words()[3] >> 16) & 1));
        })
        .expect("an empty ring has room");
        let [first, second, third] = blocks;
        assert_eq!(first.map(|(kind, _)| kind), Some(SETUP));
        [second, third]
    }

    /// The three kinds in one array, so a direction inverted for any of them shows beside the rest.
    #[test]
    fn the_status_stage_flows_against_the_data_stage_and_in_when_there_is_none() {
        let mut data_out = SetupPacket::set_configuration(1);
        data_out.length_bytes = 8;
        assert_eq!(
            [
                after_setup(SetupPacket::get_descriptor(1, 0, 8), 8),
                after_setup(data_out, 8),
                after_setup(SetupPacket::set_configuration(1), 0),
            ],
            [
                [Some((DATA, 1)), Some((STATUS, 0))],
                [Some((DATA, 0)), Some((STATUS, 1))],
                [Some((STATUS, 1)), None],
            ],
            "data in, data out, no data",
        );
    }

    /// A ring with room for two of three stages gets none of them.
    #[test]
    fn a_ring_without_room_for_every_stage_is_left_alone() {
        let mut ring = ProducerRing::new(VirtualDeviceAddress::new(0x1000), 4);
        assert_eq!(ring.capacity(), 2);
        let mut puts = 0;
        let setup = SetupPacket::get_descriptor(1, 0, 8);
        assert_eq!(
            place_control_transfer(&mut ring, setup, 0x8000, 8, |_| puts += 1),
            None
        );
        assert_eq!(puts, 0);
        assert_eq!(
            ring.dequeue_pointer(),
            ProducerRing::new(VirtualDeviceAddress::new(0x1000), 4).dequeue_pointer()
        );
    }
}
