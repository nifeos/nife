//! **The bench boot's interrupt probe**, for the cause-register fork of milestone 1181 (the
//! `e1000e` driver waits on a receive interrupt instead of polling): on the machine's own NIC,
//! whether a latched cause holds back the next MSI until `ICR` is read, whether one read clears
//! every cause, and which interrupt capabilities the function offers. Only the `network_bench`
//! build with the `e1000e_interrupt_probe` feature has it (`cargo xtask network-bench
//! --interrupt-probe`). It repeats nifeos/record:notes/e1000e.md's "What acknowledges an MSI",
//! measured there under QEMU over several boots, in one boot:
//!
//! 1. Bring-up unmasks the receive causes. From then until the lease nothing reads `ICR`, and the
//!    trap handler only counts the function's messages.
//! 2. At the lease, still with nothing reading `ICR`, 16 writes of RXT0 to `ICS`, 1 ms apart, each
//!    an edge that would send a message if a latched cause did not hold it back.
//! 3. Two reads of `ICR` in a row, then two more after `ICS` raises every cause the crate names,
//!    LSC included, show what one read clears. The receive causes stay enabled, so each read is the
//!    one a driver makes after an MSI.
//! 4. The handler starts reading `ICR` on every message, and step 2's 16 writes repeat. Their count
//!    is the control: fewer than 15 messages means the bench thread's wait did not take them, and
//!    step 2 then proves nothing.
//! 5. Through the transfer the handler goes on reading on every message, which gives the real
//!    frames' rate beside the writes' answer.
//!
//! Frames rather than `ICS` cannot carry step 2: before the lease only the DHCP exchange arrives,
//! and the transfer is one blocking call the kernel cannot split.
//!
//! Each question ends in one `network-bench: answer` line, so the console log answers the fork
//! without this file beside it. Its writes are `IMS` and `ICS` on page 0, and
//! [`crate::e1000e::probe_write`] refuses any other offset, so it adds no path to the NVM, the
//! flash or a reset.
//!
//! Name: provisional.
//!
//! # BUGS
//! - `ICS` is spelled here because `partsfoundry/e1000e` does not name it; it belongs in the crate,
//!   like the bits `crate::e1000e_link_watch` spells.
//! - Every read in step 2 is made with the receive causes enabled. Whether a read with every cause
//!   masked also clears is not measured.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use ::e1000e::registers::INTERRUPT_CAUSE_READ_REGISTER;
use ::e1000e::{
    INTERRUPT_CAUSE_LINK_STATUS_CHANGE, INTERRUPT_CAUSE_RECEIVE_DESCRIPTOR_MINIMUM_THRESHOLD,
    INTERRUPT_CAUSE_RECEIVE_OVERRUN, INTERRUPT_CAUSE_RECEIVE_SEQUENCE_ERROR,
    INTERRUPT_CAUSE_RECEIVE_TIMER, INTERRUPT_CAUSE_TRANSMIT_DESCRIPTOR_WRITTEN_BACK,
    INTERRUPT_CAUSE_TRANSMIT_QUEUE_EMPTY,
};

use crate::println;

/// **`ICS`, the interrupt cause set register**: a write sets those bits in `ICR` as if the causes
/// had risen (OpenBSD's `if_em_hw.h`, `E1000_ICS`).
#[doc(alias = "E1000_ICS")]
pub(crate) const INTERRUPT_CAUSE_SET_REGISTER: u64 = 0x0_00c8;

/// Every cause the crate names, which step 2 raises through `ICS`: the two transmit causes, LSC,
/// the receive sequence error and the three receive causes.
const RAISED_CAUSES: u32 = INTERRUPT_CAUSE_TRANSMIT_DESCRIPTOR_WRITTEN_BACK
    | INTERRUPT_CAUSE_TRANSMIT_QUEUE_EMPTY
    | INTERRUPT_CAUSE_LINK_STATUS_CHANGE
    | INTERRUPT_CAUSE_RECEIVE_SEQUENCE_ERROR
    | INTERRUPT_CAUSE_RECEIVE_DESCRIPTOR_MINIMUM_THRESHOLD
    | INTERRUPT_CAUSE_RECEIVE_OVERRUN
    | INTERRUPT_CAUSE_RECEIVE_TIMER;

/// How many RXT0 writes to `ICS` steps 2 and 4 each make.
const EDGES: u64 = 16;
/// The wait after each write, long enough for the message to arrive and its handler to finish.
const EDGE_WAIT_MICROSECONDS: u64 = 1_000;

/// The vector the function's MSI arrives on; 0 until [`routed`] stores one.
static VECTOR: AtomicU64 = AtomicU64::new(0);
/// Set at the lease: from then on the handler reads `ICR` on every message.
static READ_EACH: AtomicBool = AtomicBool::new(false);
static UNREAD_MESSAGES: AtomicU64 = AtomicU64::new(0);
static READ_MESSAGES: AtomicU64 = AtomicU64::new(0);
static EMPTY_READS: AtomicU64 = AtomicU64::new(0);
static CAUSES_SEEN: AtomicU32 = AtomicU32::new(0);
/// Step 1's count of messages and of frames received, taken at the lease.
static AT_THE_LEASE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// The messages steps 2 and 4 drew, and step 5's count of read messages as it started.
static EDGE_MESSAGES: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Step 2's four reads: two in a row, then two after `ICS`.
static CLEAR_READS: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];
/// What [`routed`] found: whether MSI is offered and how many MSI-X table entries (0 for none).
static OFFERED: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];

/// What the function's capability list offers, as `pci::find_e1000e_device` read it.
pub(crate) struct Offered<'a> {
    /// Every capability id in list order.
    pub(crate) identifiers: &'a [u8],
    /// `Some(is_64_bit)` when the function has an MSI capability.
    pub(crate) message_signaled: Option<bool>,
    /// The MSI-X table's entries when the function has an MSI-X capability.
    pub(crate) message_signaled_extended: Option<u16>,
}

/// Record and print what the function offers and the vector its MSI was routed to, if any.
pub(crate) fn routed(offered: &Offered<'_>, vector: Option<u32>) {
    OFFERED[0].store(u32::from(offered.message_signaled.is_some()), Ordering::Relaxed);
    OFFERED[1].store(
        u32::from(offered.message_signaled_extended.unwrap_or(0)),
        Ordering::Relaxed,
    );
    VECTOR.store(u64::from(vector.unwrap_or(0)), Ordering::Release);
    println!(
        "network-bench: interrupt : capability ids (hex) {:x?}; MSI {}, MSI-X table entries {}; routed by plain MSI to vector {}",
        offered.identifiers,
        match offered.message_signaled {
            Some(true) => "with a 64-bit address",
            Some(false) => "with a 32-bit address",
            None => "absent",
        },
        offered.message_signaled_extended.unwrap_or(0),
        vector.unwrap_or(0),
    );
}

/// A message on `vector` from the trap handler: count it if it is the function's, and from the
/// lease on read `ICR`, as a driver would.
pub(crate) fn message(vector: u64) {
    let want = VECTOR.load(Ordering::Acquire);
    if want == 0 || vector != want {
        return;
    }
    if !READ_EACH.load(Ordering::Acquire) {
        UNREAD_MESSAGES.fetch_add(1, Ordering::Relaxed);
        return;
    }
    READ_MESSAGES.fetch_add(1, Ordering::Relaxed);
    let causes = read_causes();
    CAUSES_SEEN.fetch_or(causes, Ordering::Relaxed);
    if causes == 0 {
        EMPTY_READS.fetch_add(1, Ordering::Relaxed);
    }
}

fn read_causes() -> u32 {
    crate::e1000e::probe_read(INTERRUPT_CAUSE_READ_REGISTER).unwrap_or(0)
}

/// Steps 1 to 4, at the lease. `frames` is the good frames received since bring-up.
pub(crate) fn at_the_lease(frames: u32) {
    let unread = UNREAD_MESSAGES.load(Ordering::Relaxed);
    AT_THE_LEASE[0].store(unread, Ordering::Relaxed);
    AT_THE_LEASE[1].store(u64::from(frames), Ordering::Relaxed);
    println!(
        "network-bench: interrupt : at the lease, nothing read ICR: {unread} messages for {frames} frames received"
    );
    let held = raise_edges(&UNREAD_MESSAGES);
    EDGE_MESSAGES[0].store(held, Ordering::Relaxed);
    println!(
        "network-bench: interrupt : at the lease, nothing read ICR: {EDGES} RXT0 writes to ICS drew {held} messages"
    );
    let first = read_causes();
    let second = read_causes();
    crate::e1000e::probe_write(INTERRUPT_CAUSE_SET_REGISTER, RAISED_CAUSES);
    let raised = read_causes();
    let after = read_causes();
    for (slot, value) in CLEAR_READS.iter().zip([first, second, raised, after]) {
        slot.store(value, Ordering::Relaxed);
    }
    println!(
        "network-bench: interrupt : at the lease, ICR read {first:#010x} then {second:#010x}; after ICS {RAISED_CAUSES:#x}, {raised:#010x} then {after:#010x}"
    );
    READ_EACH.store(true, Ordering::Release);
    // A message that came while step 3 read may have left a cause latched with nobody to read it;
    // this read releases it, so step 4's first write can send a message.
    CAUSES_SEEN.fetch_or(read_causes(), Ordering::Relaxed);
    let released = raise_edges(&READ_MESSAGES);
    EDGE_MESSAGES[1].store(released, Ordering::Relaxed);
    EDGE_MESSAGES[2].store(READ_MESSAGES.load(Ordering::Relaxed), Ordering::Relaxed);
    println!(
        "network-bench: interrupt : at the lease, ICR read on every message: {EDGES} RXT0 writes to ICS drew {released} messages"
    );
}

/// Write RXT0 to `ICS` [`EDGES`] times, waiting after each, and answer how far `counter` moved.
fn raise_edges(counter: &AtomicU64) -> u64 {
    let before = counter.load(Ordering::Relaxed);
    for _ in 0..EDGES {
        crate::e1000e::probe_write(
            INTERRUPT_CAUSE_SET_REGISTER,
            INTERRUPT_CAUSE_RECEIVE_TIMER,
        );
        crate::arch::timer::spin_for(
            EDGE_WAIT_MICROSECONDS * crate::arch::timer::frequency() / 1_000_000,
        );
    }
    counter.load(Ordering::Relaxed) - before
}

/// Step 5's count and the three answers. `frames` is the good frames received since bring-up.
pub(crate) fn after_the_transfer(frames: u32) {
    let read = READ_MESSAGES.load(Ordering::Relaxed) - EDGE_MESSAGES[2].load(Ordering::Relaxed);
    let transfer_frames = u64::from(frames).saturating_sub(AT_THE_LEASE[1].load(Ordering::Relaxed));
    println!(
        "network-bench: interrupt : after the transfer, ICR read on every message: {read} messages for {transfer_frames} frames received, {} reads found nothing, causes seen {:#010x}",
        EMPTY_READS.load(Ordering::Relaxed),
        CAUSES_SEEN.load(Ordering::Relaxed),
    );
    answer_held_back();
    answer_one_read_clears();
    answer_offered();
}

fn answer_held_back() {
    let held = EDGE_MESSAGES[0].load(Ordering::Relaxed);
    let released = EDGE_MESSAGES[1].load(Ordering::Relaxed);
    // The first write may find `ICR` empty and send one message; every later one finds it latched.
    let answer = if VECTOR.load(Ordering::Relaxed) == 0 {
        "UNMEASURED, no MSI route"
    } else if released < EDGES - 1 {
        "UNCLEAR, the writes drew too few messages even with ICR read on each"
    } else if held <= 1 {
        "YES"
    } else if held >= EDGES - 1 {
        "NO"
    } else {
        "UNCLEAR"
    };
    println!(
        "network-bench: answer    : a latched cause holds back the next MSI until ICR is read: {answer} ({EDGES} RXT0 writes to ICS: {held} messages unread, {released} read on each)"
    );
}
fn answer_one_read_clears() {
    let [first, _, raised, after] = CLEAR_READS.each_ref().map(|r| r.load(Ordering::Relaxed));
    let answer = if raised & RAISED_CAUSES != RAISED_CAUSES {
        "UNCLEAR, ICS did not raise every cause it wrote"
    } else if after & RAISED_CAUSES == 0 {
        "YES"
    } else {
        "NO"
    };
    println!(
        "network-bench: answer    : one ICR read clears every cause, LSC included: {answer} (ICS {RAISED_CAUSES:#x}, read back {raised:#010x}, then {after:#010x}; LSC from link-up {} latched at the lease)",
        if first & INTERRUPT_CAUSE_LINK_STATUS_CHANGE != 0 {
            "was"
        } else {
            "was not"
        },
    );
}

fn answer_offered() {
    let msi = OFFERED[0].load(Ordering::Relaxed) != 0;
    let entries = OFFERED[1].load(Ordering::Relaxed);
    let answer = match (msi, entries) {
        (true, 0) => "MSI only, no MSI-X",
        (true, _) => "MSI and MSI-X",
        (false, 0) => "neither MSI nor MSI-X",
        (false, _) => "MSI-X only",
    };
    println!(
        "network-bench: answer    : the function offers {answer} (MSI-X table entries {entries})"
    );
}
