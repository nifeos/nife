//! **The host server's side of the USB transfer interface**
//! (`moho_abi::universal_serial_bus_transfer`, interface 27): the state the host server keeps for
//! one class driver, and every check it makes on what that driver writes, before anything reaches
//! the controller.
//!
//! The class driver declares its slots once ([`TransferService::set_up`]). After that a request
//! names only a slot index and a length, and [`TransferService::doorbell`] checks each one against
//! the slot as declared: the index below the declared count, the slot idle, the length within the
//! slot's maximum. What it hands the host server ([`Submission`]) is an endpoint of the caller's,
//! and a range inside the window's data pages, by construction.
//!
//! Every index and entry is read from the window once, into this module's own memory, before it
//! is checked, so a class driver that rewrites the window during a call changes nothing the check
//! saw ([`Window`]).
//!
//! A stall halts the endpoint and cancels every other slot in flight on it, in the order they
//! were submitted ([`TransferService::complete`]). A request to a halted endpoint completes
//! cancelled at once, until the class driver clears the halt ([`TransferService::clear_halt`]).
//! Clearing a halt and selecting an alternate setting are host-server operations, never control
//! transfers a class driver makes; [`TransferService::control`] refuses both through
//! `ControlTransfer::admit`, which also refuses a vendor request unless the driver holds every
//! interface of the device.
//!
//! This module decides; it moves nothing. The host server's program builds the controller's work
//! items from a [`Submission`], stops an endpoint for a cancelled slot, and reports each finished
//! transfer back through [`TransferService::complete`].
//!
//! Prior art: FreeBSD's `usbd_transfer_setup` fixes every transfer's endpoint and buffer before
//! the first one starts, and `usbd_transfer_start` refuses a transfer that is already running, as
//! a busy slot is refused here. On a stall FreeBSD's `usbd_transfer_done` stops the pipe's queue
//! until the stall is cleared, and this module does the same, by cancelling. OpenBSD's `usbd_transfer`
//! keeps a pipe's queue running after a stall; this module does not.
//!
//! # BUGS
//!
//! Only [`Status::Stalled`] halts an endpoint here. On xHCI a babble or a transaction error halts
//! the endpoint too (xHCI 1.2 section 4.10.2), so after either one the next request on it fails
//! until the host server resets the endpoint. Which statuses halt, and whether they cancel the
//! queue as a stall does, is open for the host server program of milestone 859 (a USB mass-storage driver).
//!
//! Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.

use moho_abi::service_error::Code;
use moho_abi::universal_serial_bus_transfer::{
    self as transfer, COMPLETION_CONSUMER_OFFSET_BYTES, COMPLETION_PRODUCER_OFFSET_BYTES,
    Completion, ControlReply, ControlTransfer, EndpointAddress, Holding, MAXIMUM_SLOTS,
    REQUEST_CONSUMER_OFFSET_BYTES, REQUEST_PRODUCER_OFFSET_BYTES, SLOT_DECLARATION_BYTES,
    SLOT_TABLE_OFFSET_BYTES, SetupPacket, SlotDeclaration, Status, TransferRequest,
};

/// **The class driver's window, as the host server reaches it.** Offsets in the control page count
/// from its first byte; offsets in the data pages from the first data page.
///
/// The service reads each value it checks once, through these methods, and keeps its own copy, so
/// an implementation may hand back whatever the class driver has just written.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.
pub trait Window {
    /// Read a little-endian index of the control page, with acquire ordering.
    fn load_index(&self, offset_bytes: usize) -> u32;
    /// Write a little-endian index of the control page, with release ordering.
    fn store_index(&mut self, offset_bytes: usize, value: u32);
    /// Read one ring entry of the control page.
    fn read_entry(&self, offset_bytes: usize) -> [u8; transfer::ENTRY_BYTES];
    /// Write one ring entry of the control page.
    fn write_entry(&mut self, offset_bytes: usize, entry: [u8; transfer::ENTRY_BYTES]);
    /// Read one slot declaration from the data pages.
    fn read_declaration(&self, data_offset_bytes: u32) -> [u8; SLOT_DECLARATION_BYTES];
}

/// **One transfer for the host server to start on the controller**: the slot it fills, the
/// endpoint, and where in the data pages its bytes are.
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Submission {
    /// The slot index, the tag its completion carries back.
    pub slot: u8,
    /// The endpoint, one of the caller's.
    pub endpoint: EndpointAddress,
    /// Where the bytes start in the data pages.
    pub data_offset: u32,
    /// How many bytes to move, at most the slot's maximum.
    pub length: u32,
}

/// Where one slot is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlotState {
    /// Takes a request.
    Idle,
    /// Started on the controller: the order it was submitted in, and the length asked.
    InFlight { sequence: u64, length: u32 },
    /// Its completion is at this completion index, and the class driver has not consumed it yet.
    Done { completion_index: u32 },
}

/// **The host server's state for one class driver's transfer interface.**
///
/// Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.
#[derive(Debug, Clone)]
pub struct TransferService {
    holding: Holding,
    /// The declared slots; `None` until setup.
    slots: Option<([SlotDeclaration; MAXIMUM_SLOTS], u8)>,
    state: [SlotState; MAXIMUM_SLOTS],
    /// Halted endpoints, one bit each, as `EndpointSet` numbers them: number, plus 16 for IN.
    halted: u32,
    /// The host server's own copies of the indices it owns, and of the last ones it accepted.
    request_consumer: u32,
    completion_producer: u32,
    completion_consumer: u32,
    next_sequence: u64,
}

/// A slot declaration's placeholder before setup; never read, since `slots` is `None` then.
const NO_DECLARATION: SlotDeclaration = match EndpointAddress::new(1) {
    Some(endpoint) => SlotDeclaration::new(endpoint, 0, 1),
    None => panic!("endpoint 1 OUT is an endpoint"),
};

/// The bit of `endpoint` in the halted set.
const fn endpoint_bit(endpoint: EndpointAddress) -> u32 {
    1 << (endpoint.number() as u32 + if endpoint.is_in() { 16 } else { 0 })
}

impl TransferService {
    /// **A service for a class driver holding `holding`**, with no slots declared and the window's
    /// indices all zero.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.
    #[must_use]
    pub const fn new(holding: Holding) -> Self {
        Self {
            holding,
            slots: None,
            state: [SlotState::Idle; MAXIMUM_SLOTS],
            halted: 0,
            request_consumer: 0,
            completion_producer: 0,
            completion_consumer: 0,
            next_sequence: 0,
        }
    }

    /// The interface and endpoints the class driver holds.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.
    #[must_use]
    pub const fn holding(&self) -> Holding {
        self.holding
    }

    /// **Select an alternate setting**: the host server has reconfigured the controller's endpoints
    /// and sent `SET_INTERFACE`, and `holding` names the setting's endpoints. Served only before
    /// setup, since every slot names an endpoint of the setting it was declared under.
    ///
    /// # Errors
    ///
    /// [`Code::BadState`] after setup; nothing changes.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.
    pub fn select_alternate_setting(&mut self, holding: Holding) -> Result<(), Code> {
        if self.slots.is_some() {
            return Err(Code::BadState);
        }
        self.holding = holding;
        Ok(())
    }

    /// **Declare the slots, once**: read `slot_count` declarations from the slot table, each once,
    /// and keep them if every one is an endpoint of the caller's with a range inside the data
    /// pages.
    ///
    /// # Errors
    ///
    /// [`Code::BadState`] on a second setup, and [`Code::InvalidInput`] for a count of 0 or past
    /// [`MAXIMUM_SLOTS`] or for any declaration `SlotDeclaration::decode` refuses. Nothing is
    /// kept on an error, and the driver may set up again.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.
    pub fn set_up(&mut self, slot_count: u8, window: &impl Window) -> Result<(), Code> {
        if self.slots.is_some() {
            return Err(Code::BadState);
        }
        let count = usize::from(slot_count);
        if count == 0 || count > MAXIMUM_SLOTS {
            return Err(Code::InvalidInput);
        }
        let mut declarations = [NO_DECLARATION; MAXIMUM_SLOTS];
        let mut offset = SLOT_TABLE_OFFSET_BYTES;
        for declaration in declarations.iter_mut().take(count) {
            let bytes = window.read_declaration(offset);
            *declaration =
                SlotDeclaration::decode(bytes, &self.holding).map_err(|_| Code::InvalidInput)?;
            offset += SLOT_DECLARATION_BYTES as u32;
        }
        self.slots = Some((declarations, slot_count));
        Ok(())
    }

    /// **Serve a doorbell**: retire the completions the class driver has consumed, then read each
    /// waiting request once and hand every one it admits to `submit`, in ring order.
    ///
    /// A request to a halted endpoint is not submitted; it completes with [`Status::Canceled`].
    ///
    /// # Errors
    ///
    /// [`Code::BadState`] before setup. [`Code::InvalidInput`] when the completion consumer index
    /// is behind the last one read or past the completion producer, when the request producer is
    /// more than a ring ahead, or for a request entry that is malformed, names a slot past the
    /// declared count or a slot not idle, or asks more than the slot's maximum. A refused entry
    /// is consumed, and the doorbell stops there; the requests before it stand.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.
    pub fn doorbell(
        &mut self,
        window: &mut impl Window,
        mut submit: impl FnMut(Submission),
    ) -> Result<(), Code> {
        let Some((declarations, count)) = self.slots else {
            return Err(Code::BadState);
        };

        let consumer = window.load_index(COMPLETION_CONSUMER_OFFSET_BYTES);
        let advanced = consumer.wrapping_sub(self.completion_consumer);
        if advanced
            > self
                .completion_producer
                .wrapping_sub(self.completion_consumer)
        {
            return Err(Code::InvalidInput);
        }
        for state in &mut self.state {
            if let SlotState::Done { completion_index } = *state
                && completion_index.wrapping_sub(self.completion_consumer) < advanced
            {
                *state = SlotState::Idle;
            }
        }
        self.completion_consumer = consumer;

        let producer = window.load_index(REQUEST_PRODUCER_OFFSET_BYTES);
        let waiting = transfer::outstanding(producer, self.request_consumer)
            .map_err(|_| Code::InvalidInput)?;
        let mut answer = Ok(());
        for _ in 0..waiting {
            let bytes =
                window.read_entry(transfer::request_entry_offset_bytes(self.request_consumer));
            self.request_consumer = self.request_consumer.wrapping_add(1);
            let Some((slot, declaration, length)) = admit(bytes, &declarations, count, &self.state)
            else {
                answer = Err(Code::InvalidInput);
                break;
            };
            let endpoint = declaration.endpoint();
            if self.halted & endpoint_bit(endpoint) != 0 {
                self.finish(window, slot, Status::Canceled, 0);
                continue;
            }
            self.state[usize::from(slot)] = SlotState::InFlight {
                sequence: self.next_sequence,
                length,
            };
            self.next_sequence += 1;
            submit(Submission {
                slot,
                endpoint,
                data_offset: declaration.data_offset(),
                length,
            });
        }
        window.store_index(REQUEST_CONSUMER_OFFSET_BYTES, self.request_consumer);
        answer
    }

    /// **Report a transfer the controller finished**: write its completion and free nothing until
    /// the class driver consumes it. On [`Status::Stalled`] the endpoint halts, and `cancel` is
    /// handed every other slot in flight on it, oldest first, each already completed with
    /// [`Status::Canceled`]; the host server takes them off the controller.
    ///
    /// # Errors
    ///
    /// [`Code::BadState`] when `slot` is not in flight, or when `status` is [`Status::Canceled`]
    /// or [`Status::Refused`], which only this module writes. [`Code::InvalidInput`] when
    /// `bytes_moved` is more than the slot asked. Nothing changes on an error: both are the host
    /// server's own mistakes.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.
    pub fn complete(
        &mut self,
        window: &mut impl Window,
        slot: u8,
        status: Status,
        bytes_moved: u32,
        mut cancel: impl FnMut(u8),
    ) -> Result<(), Code> {
        let Some((declarations, _)) = self.slots else {
            return Err(Code::BadState);
        };
        let Some(SlotState::InFlight { length, .. }) = self.state.get(usize::from(slot)).copied()
        else {
            return Err(Code::BadState);
        };
        if matches!(status, Status::Canceled | Status::Refused) {
            return Err(Code::BadState);
        }
        if bytes_moved > length {
            return Err(Code::InvalidInput);
        }
        self.finish(window, slot, status, bytes_moved);
        if status == Status::Stalled {
            let endpoint = declarations[usize::from(slot)].endpoint();
            self.halted |= endpoint_bit(endpoint);
            while let Some(oldest) = self.oldest_in_flight_on(&declarations, endpoint) {
                self.finish(window, oldest, Status::Canceled, 0);
                cancel(oldest);
            }
        }
        Ok(())
    }

    /// **Check a clear-halt**: the endpoint is the caller's, and nothing is in flight on it. On
    /// `Ok` the host server resets the endpoint on the controller, sends
    /// `CLEAR_FEATURE(ENDPOINT_HALT)`, and calls [`TransferService::halt_cleared`].
    ///
    /// # Errors
    ///
    /// [`Code::InvalidInput`] for an endpoint the caller does not hold, [`Code::Busy`] while a
    /// slot is in flight on it.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.
    pub fn clear_halt(&self, endpoint: EndpointAddress) -> Result<(), Code> {
        if !self.holding.endpoints().contains(endpoint) {
            return Err(Code::InvalidInput);
        }
        if let Some((declarations, _)) = self.slots
            && self.oldest_in_flight_on(&declarations, endpoint).is_some()
        {
            return Err(Code::Busy);
        }
        Ok(())
    }

    /// **The halt on `endpoint` is cleared** on the controller and the device; requests to it are
    /// submitted again.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.
    pub fn halt_cleared(&mut self, endpoint: EndpointAddress) {
        self.halted &= !endpoint_bit(endpoint);
    }

    /// Whether `endpoint` is halted.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.
    #[must_use]
    pub const fn is_halted(&self, endpoint: EndpointAddress) -> bool {
        self.halted & endpoint_bit(endpoint) != 0
    }

    /// **Check a control transfer against the allow-list.** On `Ok` the host server makes the
    /// transfer and replies with its status and bytes moved.
    ///
    /// # Errors
    ///
    /// The reply for a refused transfer: [`Status::Refused`], no bytes moved.
    ///
    /// Name: provisional, minted 2026-12-08 (UTC) by lane/859-usb-transfer-service.
    pub fn control(
        &self,
        data_offset: u32,
        setup: SetupPacket,
    ) -> Result<ControlTransfer, ControlReply> {
        ControlTransfer::admit(setup, data_offset, &self.holding)
            .map_err(|_| ControlReply::new(Status::Refused, 0))
    }

    /// The oldest slot in flight on `endpoint`.
    fn oldest_in_flight_on(
        &self,
        declarations: &[SlotDeclaration; MAXIMUM_SLOTS],
        endpoint: EndpointAddress,
    ) -> Option<u8> {
        let mut oldest: Option<(u64, u8)> = None;
        for (index, state) in self.state.iter().enumerate() {
            if let SlotState::InFlight { sequence, .. } = *state
                && declarations[index].endpoint() == endpoint
                && oldest.is_none_or(|(first, _)| sequence < first)
            {
                oldest = Some((sequence, index as u8));
            }
        }
        oldest.map(|(_, slot)| slot)
    }

    /// Write `slot`'s completion at the completion producer, and mark the slot done.
    fn finish(&mut self, window: &mut impl Window, slot: u8, status: Status, bytes_moved: u32) {
        let entry = Completion::new(slot, status, bytes_moved)
            .expect("a slot index is below MAXIMUM_SLOTS");
        let index = self.completion_producer;
        window.write_entry(
            transfer::completion_entry_offset_bytes(index),
            entry.encode(),
        );
        self.completion_producer = index.wrapping_add(1);
        window.store_index(COMPLETION_PRODUCER_OFFSET_BYTES, self.completion_producer);
        self.state[usize::from(slot)] = SlotState::Done {
            completion_index: index,
        };
    }
}

/// A request entry's slot, declaration and length, if the entry is one a doorbell submits.
fn admit(
    bytes: [u8; transfer::ENTRY_BYTES],
    declarations: &[SlotDeclaration; MAXIMUM_SLOTS],
    count: u8,
    state: &[SlotState; MAXIMUM_SLOTS],
) -> Option<(u8, SlotDeclaration, u32)> {
    let request = TransferRequest::decode(bytes).ok()?;
    let slot = request.slot();
    if slot >= count || state[usize::from(slot)] != SlotState::Idle {
        return None;
    }
    let declaration = declarations[usize::from(slot)];
    if request.length() > declaration.maximum_length() {
        return None;
    }
    Some((slot, declaration, request.length()))
}

#[cfg(all(test, not(target_os = "none")))]
mod tests;

#[cfg(kani)]
mod verification;
