//! Host tests of every check the host server makes on what a class driver writes: the slot table,
//! the completion consumer index, the request producer index and each request entry, the stall's
//! cancellations, the clear-halt and the alternate setting. A window that counts its reads checks
//! that each value is read once, and a generator of fuzz-shaped inputs drives the doorbell against
//! a model written from the module's documentation.
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.

extern crate std;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::vec;
use std::vec::Vec;

use moho_abi::universal_serial_bus_transfer::{DATA_BYTES, ENTRY_BYTES, EndpointSet, RING_ENTRIES};

use super::*;

/// A window in plain memory that counts every read, so a test can say each value was read once,
/// and can rewrite a value after its first read, as a hostile class driver would.
struct TestWindow {
    control: RefCell<Vec<u8>>,
    data: Vec<u8>,
    reads: RefCell<BTreeMap<(bool, usize), u32>>,
    /// After the read of this control offset, write these bytes there.
    rewrite_after_read: RefCell<Option<(usize, Vec<u8>)>>,
}

impl TestWindow {
    fn new() -> Self {
        Self {
            control: RefCell::new(vec![0; transfer::PAGE_BYTES]),
            data: vec![0; DATA_BYTES as usize],
            reads: RefCell::new(BTreeMap::new()),
            rewrite_after_read: RefCell::new(None),
        }
    }

    fn after_read(&self, data: bool, offset: usize) {
        *self.reads.borrow_mut().entry((data, offset)).or_default() += 1;
        let mut rewrite = self.rewrite_after_read.borrow_mut();
        if !data && rewrite.as_ref().is_some_and(|(at, _)| *at == offset) {
            let (at, bytes) = rewrite.take().unwrap();
            self.control.borrow_mut()[at..at + bytes.len()].copy_from_slice(&bytes);
        }
    }

    fn most_reads(&self) -> u32 {
        self.reads.borrow().values().copied().max().unwrap_or(0)
    }

    fn declare(&mut self, slot: usize, declaration: [u8; SLOT_DECLARATION_BYTES]) {
        let at = SLOT_TABLE_OFFSET_BYTES as usize + slot * SLOT_DECLARATION_BYTES;
        self.data[at..at + SLOT_DECLARATION_BYTES].copy_from_slice(&declaration);
    }

    fn set_index(&mut self, offset: usize, value: u32) {
        self.control.get_mut()[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn index(&self, offset: usize) -> u32 {
        u32::from_le_bytes(
            self.control.borrow()[offset..offset + 4]
                .try_into()
                .unwrap(),
        )
    }

    /// Put `entry` in the request ring at the producer index, and advance it.
    fn request(&mut self, entry: [u8; ENTRY_BYTES]) {
        let producer = self.index(REQUEST_PRODUCER_OFFSET_BYTES);
        let at = transfer::request_entry_offset_bytes(producer);
        self.control.get_mut()[at..at + ENTRY_BYTES].copy_from_slice(&entry);
        self.set_index(REQUEST_PRODUCER_OFFSET_BYTES, producer.wrapping_add(1));
    }

    /// Every completion written so far, in order; the tests that call it write fewer than a ring.
    fn completions(&self) -> Vec<Completion> {
        let producer = self.index(COMPLETION_PRODUCER_OFFSET_BYTES);
        assert!(producer <= RING_ENTRIES);
        let control = self.control.borrow();
        (0..producer)
            .map(|index| {
                let at = transfer::completion_entry_offset_bytes(index);
                Completion::decode(control[at..at + ENTRY_BYTES].try_into().unwrap()).unwrap()
            })
            .collect()
    }

    /// Consume every completion written so far.
    fn consume_all(&mut self) {
        let producer = self.index(COMPLETION_PRODUCER_OFFSET_BYTES);
        self.set_index(COMPLETION_CONSUMER_OFFSET_BYTES, producer);
    }
}

impl Window for TestWindow {
    fn load_index(&self, offset_bytes: usize) -> u32 {
        let value = self.index(offset_bytes);
        self.after_read(false, offset_bytes);
        value
    }

    fn store_index(&mut self, offset_bytes: usize, value: u32) {
        self.set_index(offset_bytes, value);
    }

    fn read_entry(&self, offset_bytes: usize) -> [u8; ENTRY_BYTES] {
        let value = self.control.borrow()[offset_bytes..offset_bytes + ENTRY_BYTES]
            .try_into()
            .unwrap();
        self.after_read(false, offset_bytes);
        value
    }

    fn write_entry(&mut self, offset_bytes: usize, entry: [u8; ENTRY_BYTES]) {
        self.control.get_mut()[offset_bytes..offset_bytes + ENTRY_BYTES].copy_from_slice(&entry);
    }

    fn read_declaration(&self, data_offset_bytes: u32) -> [u8; SLOT_DECLARATION_BYTES] {
        let at = data_offset_bytes as usize;
        let value = self.data[at..at + SLOT_DECLARATION_BYTES]
            .try_into()
            .unwrap();
        self.after_read(true, at);
        value
    }
}

fn endpoint(address: u8) -> EndpointAddress {
    EndpointAddress::new(address).unwrap()
}

/// Interface 0 holding bulk OUT 1, bulk IN 2 and interrupt IN 3.
fn holding() -> Holding {
    Holding::new(
        0,
        EndpointSet::new()
            .with(endpoint(0x01))
            .with(endpoint(0x82))
            .with(endpoint(0x83)),
        false,
    )
}

/// A service set up with slots 0 and 1 on bulk IN 2, slot 2 on bulk OUT 1 and slot 3 on
/// interrupt IN 3, each 512 bytes at its own offset after the slot table.
fn set_up_service() -> (TransferService, TestWindow) {
    let mut window = TestWindow::new();
    let slots = [(0x82, 4096), (0x82, 4608), (0x01, 5120), (0x83, 5632)];
    for (index, (address, offset)) in slots.into_iter().enumerate() {
        window.declare(
            index,
            SlotDeclaration::new(endpoint(address), offset, 512).encode(),
        );
    }
    let mut service = TransferService::new(holding());
    service.set_up(4, &window).unwrap();
    (service, window)
}

fn request(slot: u8, length: u32) -> [u8; ENTRY_BYTES] {
    TransferRequest::new(slot, length).unwrap().encode()
}

fn doorbell(
    service: &mut TransferService,
    window: &mut TestWindow,
) -> (Result<(), Code>, Vec<Submission>) {
    let mut submitted = Vec::new();
    let answer = service.doorbell(window, |submission| submitted.push(submission));
    (answer, submitted)
}

/// **Setup reads each declaration once and keeps them only if every one is the caller's and fits**;
/// a second setup is refused, and a refused one may be tried again.
#[test]
fn setup_checks_every_declaration_once() {
    let (mut service, window) = set_up_service();
    assert_eq!(window.most_reads(), 1);
    assert_eq!(service.set_up(4, &window), Err(Code::BadState));

    let mut window = TestWindow::new();
    window.declare(0, SlotDeclaration::new(endpoint(0x82), 4096, 512).encode());
    // Endpoint 4 IN is not the caller's.
    window.declare(1, SlotDeclaration::new(endpoint(0x84), 4096, 512).encode());
    let mut service = TransferService::new(holding());
    assert_eq!(service.set_up(2, &window), Err(Code::InvalidInput));
    assert_eq!(service.set_up(0, &window), Err(Code::InvalidInput));
    assert_eq!(service.set_up(65, &window), Err(Code::InvalidInput));
    assert_eq!(service.set_up(1, &window), Ok(()));
    // A range past the data pages.
    window.declare(
        0,
        SlotDeclaration::new(endpoint(0x82), DATA_BYTES - 4, 8).encode(),
    );
    assert_eq!(
        TransferService::new(holding()).set_up(1, &window),
        Err(Code::InvalidInput)
    );
}

/// **A doorbell before setup is refused**, and so is a completion.
#[test]
fn nothing_runs_before_setup() {
    let mut service = TransferService::new(holding());
    let mut window = TestWindow::new();
    window.request(request(0, 8));
    assert_eq!(doorbell(&mut service, &mut window).0, Err(Code::BadState));
    assert_eq!(
        service.complete(&mut window, 0, Status::Completed, 0, |_| {}),
        Err(Code::BadState)
    );
}

/// **A request names a slot and a length, and the submission carries the slot's endpoint and
/// range**; the slot's completion comes back tagged with it, and the slot takes a new request
/// only once the class driver has consumed that completion.
#[test]
fn a_slot_runs_once_at_a_time() {
    let (mut service, mut window) = set_up_service();
    window.request(request(1, 100));
    let (answer, submitted) = doorbell(&mut service, &mut window);
    assert_eq!(answer, Ok(()));
    assert_eq!(
        submitted,
        vec![Submission {
            slot: 1,
            endpoint: endpoint(0x82),
            data_offset: 4608,
            length: 100,
        }]
    );
    assert_eq!(window.index(REQUEST_CONSUMER_OFFSET_BYTES), 1);

    // In flight: a second request to the slot is refused and consumed.
    window.request(request(1, 100));
    assert_eq!(
        doorbell(&mut service, &mut window),
        (Err(Code::InvalidInput), vec![])
    );
    assert_eq!(window.index(REQUEST_CONSUMER_OFFSET_BYTES), 2);

    service
        .complete(&mut window, 1, Status::Completed, 64, |_| unreachable!())
        .unwrap();
    assert_eq!(
        window.completions(),
        vec![Completion::new(1, Status::Completed, 64).unwrap()]
    );

    // Done but not consumed: still refused.
    window.request(request(1, 100));
    assert_eq!(
        doorbell(&mut service, &mut window).0,
        Err(Code::InvalidInput)
    );

    window.consume_all();
    window.request(request(1, 100));
    let (answer, submitted) = doorbell(&mut service, &mut window);
    assert_eq!(answer, Ok(()));
    assert_eq!(submitted.len(), 1);
}

/// **Each entry the doorbell checks is refused for its own reason**: a malformed entry, a slot past
/// the declared count, a length past the slot's maximum. The requests before a refused one stand,
/// and the ones after it wait for the next doorbell.
#[test]
fn a_refused_entry_stops_the_doorbell_where_it_is() {
    let (mut service, mut window) = set_up_service();
    let mut malformed = request(0, 8);
    malformed[2] = 1;
    for refused in [malformed, request(4, 8), request(0, 513)] {
        window.request(request(2, 8));
        window.request(refused);
        window.request(request(3, 8));
        let (answer, submitted) = doorbell(&mut service, &mut window);
        assert_eq!(answer, Err(Code::InvalidInput));
        assert_eq!(
            submitted.iter().map(|s| s.slot).collect::<Vec<_>>(),
            vec![2]
        );
        let (answer, submitted) = doorbell(&mut service, &mut window);
        assert_eq!(answer, Ok(()));
        assert_eq!(
            submitted.iter().map(|s| s.slot).collect::<Vec<_>>(),
            vec![3]
        );
        service
            .complete(&mut window, 2, Status::Completed, 8, |_| {})
            .unwrap();
        service
            .complete(&mut window, 3, Status::Completed, 8, |_| {})
            .unwrap();
        window.consume_all();
    }
    // A length of exactly the maximum is admitted, and so is zero.
    window.request(request(0, 512));
    window.request(request(1, 0));
    let (answer, submitted) = doorbell(&mut service, &mut window);
    assert_eq!((answer, submitted.len()), (Ok(()), 2));
}

/// **The indices a class driver writes are checked**: a request producer more than a ring ahead is
/// refused with nothing read past it, and so is a completion consumer behind the last one or past
/// the producer.
#[test]
fn the_class_drivers_indices_are_checked() {
    let (mut service, mut window) = set_up_service();
    window.set_index(REQUEST_PRODUCER_OFFSET_BYTES, RING_ENTRIES + 1);
    assert_eq!(
        doorbell(&mut service, &mut window),
        (Err(Code::InvalidInput), vec![])
    );
    assert_eq!(window.index(REQUEST_CONSUMER_OFFSET_BYTES), 0);

    let (mut service, mut window) = set_up_service();
    window.set_index(COMPLETION_CONSUMER_OFFSET_BYTES, 1);
    assert_eq!(
        doorbell(&mut service, &mut window),
        (Err(Code::InvalidInput), vec![])
    );

    let (mut service, mut window) = set_up_service();
    window.request(request(0, 8));
    doorbell(&mut service, &mut window).0.unwrap();
    service
        .complete(&mut window, 0, Status::Completed, 8, |_| {})
        .unwrap();
    window.consume_all();
    doorbell(&mut service, &mut window).0.unwrap();
    // Behind the last consumer read.
    window.set_index(COMPLETION_CONSUMER_OFFSET_BYTES, 0);
    assert_eq!(
        doorbell(&mut service, &mut window).0,
        Err(Code::InvalidInput)
    );
}

/// **A stall halts the endpoint and cancels the other slots in flight on it, oldest first**; a
/// slot on another endpoint runs on, a request to the halted endpoint completes cancelled, and a
/// clear-halt is refused while a slot is in flight on the endpoint.
#[test]
fn a_stall_cancels_the_endpoints_queue() {
    let (mut service, mut window) = set_up_service();
    window.request(request(0, 8));
    window.request(request(3, 8));
    window.request(request(1, 8));
    doorbell(&mut service, &mut window).0.unwrap();

    assert_eq!(service.clear_halt(endpoint(0x82)), Err(Code::Busy));
    assert_eq!(service.clear_halt(endpoint(0x84)), Err(Code::InvalidInput));

    let mut cancelled = Vec::new();
    service
        .complete(&mut window, 0, Status::Stalled, 0, |slot| {
            cancelled.push(slot);
        })
        .unwrap();
    assert_eq!(cancelled, vec![1]);
    assert!(service.is_halted(endpoint(0x82)));
    assert!(!service.is_halted(endpoint(0x83)));
    assert_eq!(
        window.completions(),
        vec![
            Completion::new(0, Status::Stalled, 0).unwrap(),
            Completion::new(1, Status::Canceled, 0).unwrap(),
        ]
    );
    // Slot 3 is still in flight and completes normally.
    service
        .complete(&mut window, 3, Status::Completed, 8, |_| {})
        .unwrap();

    window.consume_all();
    window.request(request(0, 8));
    let (answer, submitted) = doorbell(&mut service, &mut window);
    assert_eq!((answer, submitted), (Ok(()), vec![]));
    assert_eq!(
        window.completions().last(),
        Some(&Completion::new(0, Status::Canceled, 0).unwrap())
    );

    assert_eq!(service.clear_halt(endpoint(0x82)), Ok(()));
    service.halt_cleared(endpoint(0x82));
    window.consume_all();
    window.request(request(0, 8));
    let (answer, submitted) = doorbell(&mut service, &mut window);
    assert_eq!((answer, submitted.len()), (Ok(()), 1));
}

/// **The host server's own mistakes in a completion are refused**, and change nothing: a slot not
/// in flight, more bytes than asked, and a status only this module writes.
#[test]
fn a_completion_is_checked_against_its_slot() {
    let (mut service, mut window) = set_up_service();
    window.request(request(2, 16));
    doorbell(&mut service, &mut window).0.unwrap();
    assert_eq!(
        service.complete(&mut window, 0, Status::Completed, 0, |_| {}),
        Err(Code::BadState)
    );
    assert_eq!(
        service.complete(&mut window, 64, Status::Completed, 0, |_| {}),
        Err(Code::BadState)
    );
    assert_eq!(
        service.complete(&mut window, 2, Status::Completed, 17, |_| {}),
        Err(Code::InvalidInput)
    );
    for status in [Status::Canceled, Status::Refused] {
        assert_eq!(
            service.complete(&mut window, 2, status, 0, |_| {}),
            Err(Code::BadState)
        );
    }
    assert!(window.completions().is_empty());
    assert_eq!(
        service.complete(&mut window, 2, Status::Completed, 16, |_| {}),
        Ok(())
    );
}

/// **An alternate setting is chosen before setup and never after.**
#[test]
fn an_alternate_setting_is_chosen_before_setup() {
    let mut service = TransferService::new(holding());
    let other = Holding::new(0, EndpointSet::new().with(endpoint(0x85)), false);
    assert_eq!(service.select_alternate_setting(other), Ok(()));
    assert_eq!(service.holding(), other);
    let (mut service, _) = set_up_service();
    assert_eq!(service.select_alternate_setting(other), Err(Code::BadState));
    assert_eq!(service.holding(), holding());
}

/// **A control transfer outside the allow-list is answered refused**: clearing a halt, choosing an
/// alternate setting, and a vendor request from a driver that does not hold every interface.
#[test]
fn control_transfers_go_through_the_allow_list() {
    let service = TransferService::new(holding());
    let refused = ControlReply::new(Status::Refused, 0);
    let clear_feature = SetupPacket::new(0x02, 1, 0, 0x82, 0);
    let set_interface = SetupPacket::new(0x01, 11, 1, 0, 0);
    let vendor = SetupPacket::new(0xc0, 1, 0, 0, 4);
    for setup in [clear_feature, set_interface, vendor] {
        assert_eq!(service.control(0, setup), Err(refused));
    }
    let get_report = SetupPacket::new(0xa1, 1, 0x0100, 0, 8);
    assert_eq!(
        service.control(0, get_report).map(|t| t.setup()),
        Ok(get_report)
    );

    let everything = Holding::new(0, holding().endpoints(), true);
    let service = TransferService::new(everything);
    assert!(service.control(0, vendor).is_ok());
}

/// **A class driver that rewrites the window during a call changes nothing the check saw**: the
/// request rewritten after its one read is submitted as read, and every value is read once.
#[test]
fn each_value_is_read_once() {
    let (mut service, mut window) = set_up_service();
    window.request(request(0, 8));
    window.request(request(1, 8));
    let at = transfer::request_entry_offset_bytes(0);
    *window.rewrite_after_read.borrow_mut() = Some((at, request(0, 0xffff_ffff).to_vec()));
    window.reads.borrow_mut().clear();
    let (answer, submitted) = doorbell(&mut service, &mut window);
    assert_eq!(answer, Ok(()));
    assert_eq!(submitted[0].length, 8);
    assert_eq!(window.most_reads(), 1);
}

/// xorshift64, so a failing run is reproducible from its seed.
struct Inputs(u64);

impl Inputs {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// **Fuzz-shaped doorbells against a model written from the documentation**: random entries and
/// random indices, some valid and some not, and random completions with stalls among them. Every
/// submission is on a held endpoint, inside its slot's range and inside the data pages; no slot is
/// ever submitted while in flight; every completion is well formed; and the completion ring never
/// holds more than [`MAXIMUM_SLOTS`] unread entries.
#[test]
fn fuzz_shaped_doorbells_keep_every_promise() {
    let mut inputs = Inputs(0x9e37_79b9_7f4a_7c15);
    for _ in 0..200 {
        let (mut service, mut window) = set_up_service();
        let mut in_flight: Vec<u8> = Vec::new();
        for _ in 0..60 {
            let choice = inputs.next();
            match choice % 6 {
                0..=2 => {
                    let mut entry = request((choice >> 8) as u8 % 6, (choice >> 16) as u32 % 600);
                    if choice >> 40 & 0xf == 0 {
                        entry[1 + (choice >> 44) as usize % 3] = (choice >> 48) as u8 | 1;
                    }
                    window.request(entry);
                }
                3 => window.consume_all(),
                4 if !in_flight.is_empty() => {
                    let slot = in_flight.remove((choice >> 8) as usize % in_flight.len());
                    let status = if choice >> 20 & 3 == 0 {
                        Status::Stalled
                    } else {
                        Status::Completed
                    };
                    let mut cancelled = Vec::new();
                    service
                        .complete(&mut window, slot, status, 0, |c| cancelled.push(c))
                        .unwrap();
                    in_flight.retain(|s| !cancelled.contains(s));
                    if status == Status::Stalled {
                        // Every other slot on the endpoint was cancelled, so the halt clears.
                        let stalled = service.slots.unwrap().0[usize::from(slot)].endpoint();
                        assert!(service.is_halted(stalled));
                        assert_eq!(service.clear_halt(stalled), Ok(()));
                        service.halt_cleared(stalled);
                    }
                }
                _ => {}
            }
            if choice % 3 == 0 {
                let (_, submitted) = doorbell(&mut service, &mut window);
                for submission in submitted {
                    let (declarations, count) = service.slots.unwrap();
                    let declaration = declarations[usize::from(submission.slot)];
                    assert!(submission.slot < count);
                    assert!(holding().endpoints().contains(submission.endpoint));
                    assert_eq!(submission.endpoint, declaration.endpoint());
                    assert_eq!(submission.data_offset, declaration.data_offset());
                    assert!(submission.length <= declaration.maximum_length());
                    assert!(
                        u64::from(submission.data_offset) + u64::from(submission.length)
                            <= u64::from(DATA_BYTES)
                    );
                    assert!(!in_flight.contains(&submission.slot));
                    in_flight.push(submission.slot);
                }
            }
            let unread = window
                .index(COMPLETION_PRODUCER_OFFSET_BYTES)
                .wrapping_sub(window.index(COMPLETION_CONSUMER_OFFSET_BYTES));
            assert!(unread as usize <= MAXIMUM_SLOTS);
        }
    }
}
