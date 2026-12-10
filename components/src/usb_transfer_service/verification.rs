//! **Proofs of the host server's checks on what a class driver writes**: for any slot table and any
//! request entries, every submission is on an endpoint of the caller's and inside its slot's range
//! and the data pages; a slot is never submitted twice while in flight; a completion consumer index
//! out of range retires nothing; and a stall cancels exactly the other slots in flight on its
//! endpoint. See nifeos/record:notes/verification.md.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.

use moho_abi::universal_serial_bus_transfer::{
    DATA_BYTES, ENTRY_BYTES, EndpointSet, REQUEST_RING_OFFSET_BYTES,
};

use super::*;

/// The request entries the proofs write, and the completion entries they read back.
const ENTRIES: usize = 4;

/// A window of a few entries: the indices, the first [`ENTRIES`] of each ring, and a slot table of
/// [`ENTRIES`] declarations. Every other value reads as zero.
struct ProofWindow {
    indices: [u32; 4],
    requests: [[u8; ENTRY_BYTES]; ENTRIES],
    completions: [[u8; ENTRY_BYTES]; ENTRIES],
    declarations: [[u8; SLOT_DECLARATION_BYTES]; ENTRIES],
}

impl ProofWindow {
    fn new(declarations: [[u8; SLOT_DECLARATION_BYTES]; ENTRIES]) -> Self {
        Self {
            indices: [0; 4],
            requests: [[0; ENTRY_BYTES]; ENTRIES],
            completions: [[0; ENTRY_BYTES]; ENTRIES],
            declarations,
        }
    }

    fn request(&mut self, entry: [u8; ENTRY_BYTES]) {
        let producer = self.indices[0];
        self.requests[producer as usize % ENTRIES] = entry;
        self.indices[0] = producer + 1;
    }
}

impl Window for ProofWindow {
    fn load_index(&self, offset_bytes: usize) -> u32 {
        self.indices[offset_bytes / 4]
    }

    fn store_index(&mut self, offset_bytes: usize, value: u32) {
        self.indices[offset_bytes / 4] = value;
    }

    fn read_entry(&self, offset_bytes: usize) -> [u8; ENTRY_BYTES] {
        self.requests[(offset_bytes - REQUEST_RING_OFFSET_BYTES) / ENTRY_BYTES % ENTRIES]
    }

    fn write_entry(&mut self, offset_bytes: usize, entry: [u8; ENTRY_BYTES]) {
        let index = (offset_bytes - transfer::COMPLETION_RING_OFFSET_BYTES) / ENTRY_BYTES;
        self.completions[index % ENTRIES] = entry;
    }

    fn read_declaration(&self, data_offset_bytes: u32) -> [u8; SLOT_DECLARATION_BYTES] {
        self.declarations[data_offset_bytes as usize / SLOT_DECLARATION_BYTES % ENTRIES]
    }
}

fn endpoint(address: u8) -> EndpointAddress {
    EndpointAddress::new(address).unwrap()
}

/// Falsification: replayable `components/falsifications/usb_transfer_service.verification.a_submission_is_the_callers_and_inside_its_slot.patch`
/// **Every submission is on an endpoint the caller holds, within its slot's maximum and inside the
/// data pages**, for any holding, any two slot declarations and any two request entries.
#[kani::proof]
#[kani::unwind(66)]
fn a_submission_is_the_callers_and_inside_its_slot() {
    let holding = Holding::new(
        0,
        EndpointSet::new().with(endpoint(kani::any_where(|a: &u8| {
            EndpointAddress::new(*a).is_some()
        }))),
        false,
    );
    let mut window = ProofWindow::new([kani::any(), kani::any(), [0; 16], [0; 16]]);
    let mut service = TransferService::new(holding);
    if service.set_up(2, &window).is_err() {
        return;
    }
    window.request(kani::any());
    window.request(kani::any());
    let declarations = window.declarations;
    let _ = service.doorbell(&mut window, |submission| {
        assert!(submission.slot < 2);
        assert!(holding.endpoints().contains(submission.endpoint));
        let declared =
            SlotDeclaration::decode(declarations[usize::from(submission.slot)], &holding).unwrap();
        assert_eq!(submission.endpoint, declared.endpoint());
        assert_eq!(submission.data_offset, declared.data_offset());
        assert!(submission.length <= declared.maximum_length());
        assert!(
            u64::from(submission.data_offset) + u64::from(submission.length)
                <= u64::from(DATA_BYTES)
        );
    });
}

/// A service with slots 0 to 2 set up on the endpoints `addresses` names, each 8 bytes long.
fn three_slots(addresses: [u8; 3]) -> (TransferService, ProofWindow) {
    let mut endpoints = EndpointSet::new();
    let mut declarations = [[0; SLOT_DECLARATION_BYTES]; ENTRIES];
    for (slot, address) in addresses.into_iter().enumerate() {
        endpoints = endpoints.with(endpoint(address));
        declarations[slot] = SlotDeclaration::new(endpoint(address), 64 * slot as u32, 8).encode();
    }
    let window = ProofWindow::new(declarations);
    let mut service = TransferService::new(Holding::new(0, endpoints, false));
    service.set_up(3, &window).unwrap();
    (service, window)
}

/// Falsification: replayable `components/falsifications/usb_transfer_service.verification.a_slot_in_flight_is_never_submitted_again.patch`
/// **No slot is submitted while it is in flight or done**: for any three request entries across
/// two doorbells, with any completion between them, a slot submitted once is not submitted
/// again unless its completion was written and consumed in between.
#[kani::proof]
#[kani::unwind(66)]
fn a_slot_in_flight_is_never_submitted_again() {
    let (mut service, mut window) = three_slots([0x81, 0x82, 0x01]);
    window.request(kani::any());
    window.request(kani::any());
    let mut first = [false; 3];
    let _ = service.doorbell(&mut window, |submission| {
        assert!(!first[usize::from(submission.slot)]);
        first[usize::from(submission.slot)] = true;
    });
    let completed: u8 = kani::any_where(|s: &u8| *s < 3);
    let finished = service
        .complete(&mut window, completed, Status::Completed, 0, |_| {})
        .is_ok();
    let consumed: bool = kani::any();
    if consumed {
        window.indices[3] = window.indices[2];
    }
    window.request(kani::any());
    let _ = service.doorbell(&mut window, |submission| {
        let slot = submission.slot;
        assert!(!first[usize::from(slot)] || (finished && consumed && slot == completed));
    });
}

/// Falsification: replayable `components/falsifications/usb_transfer_service.verification.a_consumer_index_out_of_range_retires_nothing.patch`
/// **A completion consumer index behind the last one read or past the producer is refused, and
/// retires nothing**: the slot whose completion it would have passed still refuses a request.
#[kani::proof]
#[kani::unwind(66)]
fn a_consumer_index_out_of_range_retires_nothing() {
    let (mut service, mut window) = three_slots([0x81, 0x82, 0x01]);
    window.request(TransferRequest::new(0, 8).unwrap().encode());
    service.doorbell(&mut window, |_| {}).unwrap();
    service
        .complete(&mut window, 0, Status::Completed, 8, |_| {})
        .unwrap();
    let consumer: u32 = kani::any();
    window.indices[3] = consumer;
    let answer = service.doorbell(&mut window, |_| {});
    assert_eq!(answer.is_ok(), consumer <= 1);
    window.request(TransferRequest::new(0, 8).unwrap().encode());
    let mut submitted = false;
    let answer = service.doorbell(&mut window, |_| submitted = true);
    assert_eq!(submitted, consumer == 1);
    assert_eq!(answer.is_ok(), consumer == 1);
}

/// Falsification: replayable `components/falsifications/usb_transfer_service.verification.a_stall_cancels_exactly_the_others_on_its_endpoint.patch`
/// **A stall cancels exactly the other slots in flight on its endpoint, oldest first**, for any
/// three slots on any of two endpoints, submitted in any order, and halts that endpoint alone.
#[kani::proof]
#[kani::unwind(66)]
fn a_stall_cancels_exactly_the_others_on_its_endpoint() {
    let pick = |choice: bool| if choice { 0x81 } else { 0x02 };
    let addresses = [pick(kani::any()), pick(kani::any()), pick(kani::any())];
    let (mut service, mut window) = three_slots(addresses);
    let order: u8 = kani::any_where(|o: &u8| *o < 6);
    let submitted = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ][usize::from(order)];
    for slot in submitted {
        window.request(TransferRequest::new(slot, 8).unwrap().encode());
    }
    service.doorbell(&mut window, |_| {}).unwrap();
    let stalled: u8 = kani::any_where(|s: &u8| *s < 3);
    let mut cancelled = [u8::MAX; 3];
    let mut count = 0;
    service
        .complete(&mut window, stalled, Status::Stalled, 0, |slot| {
            cancelled[count] = slot;
            count += 1;
        })
        .unwrap();
    let mut expected = [u8::MAX; 3];
    let mut expected_count = 0;
    for slot in submitted {
        if slot != stalled && addresses[usize::from(slot)] == addresses[usize::from(stalled)] {
            expected[expected_count] = slot;
            expected_count += 1;
        }
    }
    assert_eq!((cancelled, count), (expected, expected_count));
    let stalled_endpoint = endpoint(addresses[usize::from(stalled)]);
    assert!(service.is_halted(stalled_endpoint));
    for address in addresses {
        assert_eq!(
            service.is_halted(endpoint(address)),
            endpoint(address) == stalled_endpoint
        );
    }
    assert_eq!(service.clear_halt(stalled_endpoint), Ok(()));
}
