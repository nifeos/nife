//! **Messages between processes**: send, receive and call on endpoints, the reply and request
//! shapes, notifications, timers and sleeping, supervision's reap, survey and list, and handing a
//! capability over.
//!
//! The crate root re-exports every public item, so each keeps its crate-root path.
//!
//! Name: ratified 2026-11-20 (UTC); first minted, minted 2026-10-18 (UTC) by maintainer/names-comply-free-crates, for the
//! module and the file. Named for the calls it holds, one module per seam of the old crate root.
//! Refused `ipc` (§154 (the acronym test is whether the phrase is spoken) spells it out).

use moho_abi::system_call as typed;

use crate::objects::{self, retype_into_kernel_object};
use crate::system_call::trap_call;

/// `SEND` three words on the endpoint capability in `slot`. Blocks until a receiver takes them.
pub fn send(slot: u64, word_zero: u64, word_one: u64, word_two: u64) -> i64 {
    // SAFETY: `svc` traps to EL1, which validates the capability named by `slot`.
    unsafe { trap_call(typed::rendezvous::send(slot, word_zero, word_one, word_two))[0] as i64 }
}

/// **Collect the corpse of a child this supervision endpoint supervises**, authorized by the
/// supervision relationship rather than by the child's memory.
/// `thread_id` is the thread id the kernel stamped on the death message [`receive_message`] returned. `0` on
/// success; a negative [`moho_abi::Error`] otherwise, and the three that matter are worth telling apart:
/// `StillAlive` (not dead yet, so wait or escalate to the owner's `MemoryRegion::DESTROY`),
/// `NotSupervised` (not a child of this endpoint, or already collected), and `NotPermitted` (the
/// corpse's region is not reclaimable yet).
///
/// The point of the method: this needs no capability to the child's memory, so a supervisor can be
/// a process that cannot build one. The reclaimed pages go back to the builder's budget.
///
/// Name: ratified 2026-11-20 (UTC), replacing `reap`, which stays as a `doc(alias)`: the word
/// alone does not say what is collected, so the thread is named.
#[doc(alias = "reap")]
pub fn reap_thread(slot: u64, thread_id: u64) -> i64 {
    // SAFETY: `svc`/`ecall`; the kernel validates the capability and the supervision relationship.
    unsafe { trap_call(typed::rendezvous::reap(slot, thread_id))[0] as i64 }
}

/// **Read one entry of the domain this supervision endpoint supervises**
/// (`rendezvous::SURVEY`): [`survey_record`] with [`moho_abi::survey::record::STATE`], the run state
/// every caller wants. Returns `(next_cursor, tid, state)`: start at `cursor = 0`, feed each
/// `next_cursor` back, and stop when [`moho_abi::survey::DONE`] comes back.
///
/// A negative first word is an [`moho_abi::Error`]. `NotPermitted` means this endpoint capability does
/// not carry `ENUMERATE`: a refusal, not an empty domain, and a caller must print it as one.
pub fn survey(slot: u64, cursor: u64) -> (i64, u64, u64) {
    survey_record(slot, cursor, moho_abi::survey::record::STATE)
}

/// **Read one entry of a supervised domain, asking for a specific record**
/// (`rendezvous::SURVEY`), which is also how a thread asks where another thread runs. Returns `(next_cursor, tid, word)`, walked as
/// [`survey`] is. `record` picks which per-thread fact lands in the third word (see
/// [`moho_abi::survey::record`]); a caller wanting two facts walks twice and joins on the tid.
///
/// A negative first word is an [`moho_abi::Error`], not an empty domain: `NotPermitted` (the
/// capability lacks `ENUMERATE`). A caller must print it as a refusal. A record this kernel does
/// not define faults the caller (`moho_abi::fault::EVENT_ARGUMENT`) rather than answering.
///
/// Name: ratified 2026-11-20 (UTC).
pub fn survey_record(slot: u64, cursor: u64, record: u64) -> (i64, u64, u64) {
    // SAFETY: forwarded from `trap_call`'s contract; SURVEY answers no more than the three words used.
    let [r0, w1, w2, ..] = unsafe { trap_call(typed::rendezvous::survey(slot, cursor, record)) };
    (r0 as i64, w1, w2)
}

/// **Read one entry of what this address space has mapped** (`address_space::LIST`, what a
/// process-map tool lists). Returns `(next_cursor, virtual_address, kind)`: start at `cursor = 0`, feed
/// each `next_cursor` back, and stop when [`moho_abi::survey::DONE`] comes back. The cursor is a user
/// address, the pages come in rising order, and an answer whose kind is the unmapped-gap kind names
/// no page, only where to resume. [`survey`]'s twin, same three-word-out-of-one-`invoke` shape, one
/// object type over.
///
/// A negative first word is an [`moho_abi::Error`], and the one that matters is `NotPermitted`: this
/// capability does not carry `ENUMERATE`, so the holder may map into the space but not list it.
/// **That is a refusal and not an empty listing**, and a caller must print it as one.
///
/// Name: ratified 2026-11-20 (UTC); first minted, minted 2026-11-15 (UTC) by lane/1112-outside-review-fixes.
pub fn virtual_address_space_list(slot: u64, cursor: u64) -> (i64, u64, u64) {
    // SAFETY: forwarded from `trap_call`'s contract; LIST answers no more than the three words used.
    let [r0, w1, w2, ..] = unsafe { trap_call(typed::address_space::list(slot, cursor)) };
    (r0 as i64, w1, w2)
}

/// `RECEIVE` three words on the endpoint capability in `slot`. Blocks until a sender arrives; returns
/// the three words the sender passed in `x0`, `x1`, `x2`.
///
/// # Examples
/// A pipeline stage. There is no `open` and no path: nothing that was not handed over can be named.
/// The rendezvous is the flow control, and `Gone` from `send` is this system's `SIGPIPE`.
///
/// ```no_run
/// use user_mode_runtime::{exit, receive, send};
///
/// /// A pipeline stage: read three words off the endpoint in slot 0, pass them to slot 1.
/// fn relay() -> ! {
///     const IN: u64 = 0;
///     const OUT: u64 = 1;
///     loop {
///         // `receive` blocks until a sender rendezvouses. The rendezvous IS the flow control: there
///         // is no buffer to fill and no back-pressure to invent.
///         let (w0, w1, w2) = receive(IN);
///         if send(OUT, w0, w1, w2) < 0 {
///             // A negative return is a `moho_abi::Error`. `Gone` here means the reader exited, which
///             // is this system's SIGPIPE, arriving as a return code rather than as a signal.
///             exit();
///         }
///     }
/// }
/// ```
pub fn receive(slot: u64) -> (u64, u64, u64) {
    // SAFETY: forwarded from `trap_call`'s contract; RECEIVE answers no more than the three words used.
    let [w0, w1, w2, ..] = unsafe { trap_call(typed::rendezvous::receive(slot)) };
    (w0, w1, w2)
}

/// `RECEIVE_CAPABILITY` on the endpoint capability in `slot`: receive a message that may carry a
/// capability. Blocks until one arrives; returns `(w0, capability_slot, w1)`, where `capability_slot` is where
/// the incoming capability landed in this thread's capability table, or [`moho_abi::rendezvous::NO_CAPABILITY`] if the
/// message carried none. **For a program receiving a delegation**, whose `capability_slot` it then uses
/// as the capability it expects. A server that answers a [`call`] receives with [`receive_request`]
/// instead: `capability_slot` here is whatever the sender chose, a Reply only if the sender `CALL`ed, and
/// [`reply`] takes the typed [`Reply`] only `receive_request` returns. A refusal returns
/// [`moho_abi::rendezvous::NO_CAPABILITY`] as the slot and the error in `w0`.
///
/// Name: ratified 2026-11-20 (UTC); first minted, minted 2026-10-27 (UTC) by lane capability-sweep-6. Spelled out from
/// `receive_cap` under the capability ruling of 2026-10-06 (UTC).
pub fn receive_capability(slot: u64) -> (u64, u64, u64) {
    // SAFETY: forwarded from `trap_call`'s contract; RECEIVE_CAPABILITY answers six words.
    let registers = unsafe { trap_call(typed::rendezvous::receive_capability(slot)) };
    (registers[0], delivered_slot(&registers), registers[2])
}

/// **Mint a badged copy of the endpoint capability in `slot`**:
/// `moho_abi::rendezvous::BADGE`. Returns the slot the badged copy landed in, or a negative error
/// (`NotPermitted` without `GRANT`, or for a zero badge or an already-badged source). The new slot
/// holds a copy of the endpoint with `badge` stamped on it. The kernel delivers
/// that badge to a server's [`receive_capability_message`] whenever this copy is used to `CALL` or `SEND_CAPABILITY`,
/// which is how a server tells one client apart from its siblings on one endpoint.
pub fn badge(slot: u64, badge: u64) -> i64 {
    // SAFETY: `svc`/`ecall`; the kernel validates the endpoint capability and mints into a free slot.
    unsafe { trap_call(typed::rendezvous::badge(slot, badge))[0] as i64 }
}

/// **One message a receive returned**: the three words the sender passed, the badge on the endpoint
/// capability it invoked, the label the kernel stamped, and what came with the first word, typed.
/// One type for every receive, so the receive functions differ only in the method they invoke.
///
/// The fields are the registers the kernel wrote, so each receive is one projection of the same
/// words rather than its own return shape:
///
/// | field | `receive_message` | `receive_capability_message` | meaning |
/// |---|---|---|---|
/// | `w0` | `x0` | `x0` | the sender's word 0 |
/// | `w1` | `x1` | `x2` | the sender's word 1 |
/// | `w2` | `x2` | `x5`, `0` when a capability came | the sender's word 2 |
/// | `badge` | `x3` | `x3` | the sender's badge, `0` when unbadged |
/// | `label` | `x5` | none, always `0` | a death message's label (`moho_abi::fault`), `0` otherwise |
///
/// A death message from a supervision endpoint (`moho_abi::fault`) is the same words read another way:
/// `w0` is the event, `w1` the thread id, `w2` the program counter and `badge` the faulting address.
///
/// Name: ratified 2026-11-20 (UTC); first minted, minted 2026-11-15 (UTC) by lane/1112-outside-review-fixes.
#[derive(Debug, PartialEq, Eq)]
pub struct Message {
    /// The sender's word 0, or a death message's event.
    pub w0: u64,
    /// The sender's word 1, or a death message's thread id.
    pub w1: u64,
    /// The sender's word 2 (always `0` after `receive_capability_message` when a capability came),
    /// or a death message's program counter.
    pub w2: u64,
    /// `x3`: the badge on the capability the sender invoked, `0` when unbadged, or a death
    /// message's faulting address.
    pub badge: u64,
    /// The dead child's label (`x5` of a plain receive), which a supervisor resolves by asking the
    /// kernel; `0` when unbadged or unstamped, and always `0` after `receive_capability_message`,
    /// whose `x5` is word 2.
    pub label: u64,
    /// The capability that came with the message, from `x1`, told apart by the kernel-written `x4`:
    /// a [`Reply`], a delegated capability or nothing. Always [`Delivered::Nothing`] after a plain
    /// [`receive_message`].
    pub delivered: Delivered,
}

/// **What a receive on a thread with a bound notification returned**: an ordinary message, or the
/// bound notification's word.
#[derive(Debug, PartialEq, Eq)]
pub enum Received {
    /// A sender's message.
    Message(Message),
    /// The bound notification ended the receive; this is its word.
    Notification(u64),
}

impl Received {
    /// The message, for a thread that has no notification bound, where the kernel never writes
    /// [`moho_abi::notification::BOUND`] and so the other arm cannot happen.
    ///
    /// # Panics
    /// If the receive was ended by a notification: the caller bound one and should match instead.
    ///
    /// Name: ratified 2026-11-20 (UTC); first minted, minted 2026-11-15 (UTC) by lane/1112-outside-review-fixes.
    pub fn into_message(self) -> Message {
        match self {
            Received::Message(message) => message,
            Received::Notification(word) => {
                panic!("a notification ended a receive on a thread that bound none: word {word:#x}")
            }
        }
    }
}

/// **`RECEIVE` on the endpoint capability in `slot`, every word the kernel returns**: blocks until a
/// sender arrives, or, for a thread with a notification bound to it ([`notification_bind`]), until
/// the notification is signalled, and says which. One call for the receives that used to differ
/// only in the words they kept: the badge, the six words of a death message and the bound
/// notification.
///
/// **It tests `x4`, not `x0`**: `x0` is the sender's own first word, so a sender can put
/// [`moho_abi::notification::BOUND`] there, while `x4` is written only by the kernel. See
/// `moho_abi::notification::BOUND`. A caller with no bound notification
/// takes the message with [`Received::into_message`].
///
/// Name: ratified 2026-11-20 (UTC); first minted, minted 2026-11-15 (UTC) by lane/1112-outside-review-fixes.
pub fn receive_message(slot: u64) -> Received {
    // SAFETY: forwarded from `trap_call`'s contract; RECEIVE returns up to six words.
    let [w0, w1, w2, badge, w4, label] = unsafe { trap_call(typed::rendezvous::receive(slot)) };
    if w4 == moho_abi::notification::BOUND {
        Received::Notification(w1)
    } else {
        Received::Message(Message {
            w0,
            w1,
            w2,
            badge,
            label,
            delivered: Delivered::Nothing,
        })
    }
}

/// **The six words `RECEIVE_CAPABILITY` returns, as a [`Received`]**: kept apart from the trap so
/// a host test can hold the register-to-field mapping.
fn received_from_capability_registers(registers: &[u64; 6]) -> Received {
    if registers[4] == moho_abi::notification::BOUND {
        Received::Notification(registers[1])
    } else {
        Received::Message(Message {
            w0: registers[0],
            w1: registers[2],
            w2: registers[5],
            badge: registers[3],
            label: 0,
            delivered: Delivered::decode(registers),
        })
    }
}

/// **`RECEIVE_CAPABILITY` on the endpoint capability in `slot`, every word the kernel returns**:
/// [`receive_message`] for a message that may carry a capability. `w0`, `w1` and `w2` are the
/// sender's three words (`x0`, `x2` and `x5`), and `w2` is `0` whenever a capability came, since the
/// kernel then has no register left for word 2. The capability, if one came, is only in `delivered`,
/// typed by the kernel's `x4`, as [`receive_request`] does for a `CALL` server. A refusal is a message
/// whose `w0` is the error, whose `w1`, `w2` and `badge` are `0` and whose `delivered` is
/// [`Delivered::Nothing`].
///
/// Name: ratified 2026-11-20 (UTC); first minted, minted 2026-11-15 (UTC) by lane/1112-outside-review-fixes.
pub fn receive_capability_message(slot: u64) -> Received {
    // SAFETY: forwarded from `trap_call`'s contract; RECEIVE_CAPABILITY returns up to six words.
    let registers = unsafe { trap_call(typed::rendezvous::receive_capability(slot)) };
    received_from_capability_registers(&registers)
}

/// `Notification::SIGNAL`: OR `bits` into the notification in `slot`. Never blocks. `0`, or a
/// negative [`moho_abi::Error`].
pub fn notification_signal(slot: u64, bits: u64) -> i64 {
    // SAFETY: `svc`/`ecall`; the kernel validates the capability.
    unsafe { trap_call(typed::notification::signal(slot, bits))[0] as i64 }
}

/// `Notification::WAIT`: the accumulated word, blocking until it is non-zero. A negative
/// [`moho_abi::Error`] on refusal (see `moho_abi::notification::WAIT` for the top-bit caveat).
pub fn notification_wait(slot: u64) -> i64 {
    // SAFETY: `svc`/`ecall`; the kernel validates the capability.
    unsafe { trap_call(typed::notification::wait(slot))[0] as i64 }
}

/// `Notification::POLL`: the accumulated word without blocking, `0` if nothing was pending.
pub fn notification_poll(slot: u64) -> i64 {
    // SAFETY: `svc`/`ecall`; the kernel validates the capability.
    unsafe { trap_call(typed::notification::poll(slot))[0] as i64 }
}

/// `Notification::BIND`: bind the notification in `slot` to the thread whose `ThreadControlBlock`
/// capability is in `thread_slot`. `0`, or a negative [`moho_abi::Error`].
pub fn notification_bind(slot: u64, thread_slot: u64) -> i64 {
    // SAFETY: `svc`/`ecall`; the kernel validates both capabilities.
    unsafe { trap_call(typed::notification::bind(slot, thread_slot))[0] as i64 }
}

/// `Timer::ARM`, the kernel's timer, which no user-mode service holds: when the counter
/// ([`counter_ticks`](crate::counter_ticks)) reaches `deadline`, OR `bits` into the notification in
/// `notification_slot`. Replaces any pending deadline; a deadline already reached signals at once.
/// `0`, or a negative [`moho_abi::Error`].
///
/// A timer does not block. Wait on the notification ([`notification_wait`]), or receive with it
/// bound ([`receive_message`]), and the wait ends on the deadline or on anything else that signals it.
pub fn timer_arm(timer_slot: u64, deadline: u64, notification_slot: u64, bits: u64) -> i64 {
    // SAFETY: `svc`/`ecall`/`system_call`; the kernel validates both capabilities.
    unsafe {
        trap_call(typed::timer::arm(
            timer_slot,
            deadline,
            notification_slot,
            bits,
        ))[0] as i64
    }
}

/// `Timer::CANCEL`: `1` if a pending deadline was disarmed and will never fire, `0` if nothing was
/// pending (so any signal has already been sent), or a negative [`moho_abi::Error`].
pub fn timer_cancel(timer_slot: u64) -> i64 {
    // SAFETY: `svc`/`ecall`/`system_call`; the kernel validates the capability.
    unsafe { trap_call(typed::timer::cancel(timer_slot))[0] as i64 }
}

/// **A timer and a notification to sleep on, retyped from the untyped in `memory_region_slot`**:
/// `Some((timer_slot, notification_slot))`, or `None` if they cannot be made safely. For
/// [`sleep_until`]. A caller keeps the pair for its life rather than making one per sleep, because
/// each is a page it cannot give back short of destroying the region.
///
/// **`reserved` is how many low slots mean something by being empty**, and the pair is refused
/// while any of them is. `RETYPE_OBJECT` puts a new capability in the first free slot, and several
/// wirings say "you have no directory" or "no entropy" by leaving a fixed slot empty. A sleeper that
/// landed there would read as that service. So this probes slots `0..reserved` first, and a
/// caller with an empty one keeps whatever it did before (its `BUGS` says which).
pub fn retype_sleeper(memory_region_slot: u64, reserved: u64) -> Option<(u64, u64)> {
    for slot in 0..reserved {
        if !objects::is_granted(slot) {
            return None;
        }
    }
    let n = retype_into_kernel_object(memory_region_slot, moho_abi::object_type::NOTIFICATION);
    if n < 0 {
        return None;
    }
    let t = retype_into_kernel_object(memory_region_slot, moho_abi::object_type::TIMER);
    if t < 0 {
        objects::capability_delete(n as u64);
        return None;
    }
    Some((t as u64, n as u64))
}

/// **Block until `deadline`** (counter ticks), on a timer and a notification this caller holds and
/// uses for nothing else: arm, then wait. Returns the notification's word (the `bits` armed, unless
/// something else also signalled it), or a negative [`moho_abi::Error`]. The one-line sleep every
/// consumer that only wants to sleep would otherwise write; a consumer that wants to wake on
/// something else too arms the timer and waits its own way.
pub fn sleep_until(timer_slot: u64, notification_slot: u64, deadline: u64) -> i64 {
    let armed = timer_arm(timer_slot, deadline, notification_slot, 1);
    if armed < 0 {
        return armed;
    }
    notification_wait(notification_slot)
}

/// `CALL` on the endpoint capability in `slot`: send two words and block until the server
/// replies through the one-shot Reply capability the kernel mints. Returns the
/// two reply words. The atomic send-and-wait that makes a request unmistakably answerable.
///
/// # Examples
/// The client never names the server and the server never names the client:
///
/// ```no_run
/// use user_mode_runtime::call;
///
/// # fn ask() {
/// const SERVICE: u64 = 2;
/// let (r0, r1) = call(SERVICE, 0x0100_0000_0000_0008, 0);
///
/// // Negative-as-u64 is enormous, which is how a wire contract tells "no capability in that slot"
/// // from an answer without a probe request. See `moho_abi::entropy::delivered_length_bytes`.
/// assert!((r0 as i64) >= 0 || moho_abi::Error::try_from(r0 as i64).is_ok());
/// # let _ = r1;
/// # }
/// ```
pub fn call(slot: u64, word_zero: u64, word_one: u64) -> (u64, u64) {
    // SAFETY: forwarded from `trap_call`'s contract; CALL answers no more than the two words used.
    let [r0, r1, ..] = unsafe { trap_call(typed::rendezvous::call(slot, word_zero, word_one)) };
    (r0, r1)
}

/// [`call`], also returning the capability the server's reply carried, if it carried one: the slot
/// a [`reply_capability`] filed in this process's table, or `None` after a plain [`reply`]. A socket server answers this way, since each socket is its own capability.
pub fn call_receiving(slot: u64, word_zero: u64, word_one: u64) -> (u64, u64, Option<u64>) {
    // A delivery writes x2: the slot the carried capability landed in, or `NO_CAPABILITY`. A refusal
    // writes only its code, and zeroes x1 to x5, so its x2 would read as slot 0: an error code
    // with both other words zero is a refusal and carries nothing. CALL leaves word 4 undefined,
    // so it goes in as zero (decision 1128 step 10).
    // SAFETY: forwarded from `trap_call`'s contract; CALL returns the delivered slot in x2.
    let [r0, r1, x2, ..] = unsafe { trap_call(typed::rendezvous::call(slot, word_zero, word_one)) };
    let refused = moho_abi::Error::try_from(r0 as i64).is_ok() && r1 == 0 && x2 == 0;
    let delivered = (!refused && x2 != moho_abi::rendezvous::NO_CAPABILITY).then_some(x2);
    (r0, r1, delivered)
}

/// **`REPLY_CAPABILITY`: answer a caller with two words and a copy of the capability in slot
/// `capability`**, named for the kernel method. The copy keeps the
/// rights it has here and needs `GRANT`. `Ok(true)` means the copy is in the caller's table, and
/// `Ok(false)` that the caller was no longer waiting, so nothing reached it. A caller whose table
/// has no room is a refusal, `TableFull`. On a refusal nothing was delivered and the Reply is still this server's, so it comes
/// back in `Err` to be answered with [`reply`].
pub fn reply_capability(
    to: Reply,
    result_word_zero: u64,
    result_word_one: u64,
    capability: u64,
) -> Result<bool, (Reply, i64)> {
    // SAFETY: `svc`/`ecall`; the kernel validates the Reply and the carried capability.
    let [r, ..] = unsafe {
        trap_call(typed::reply::reply_capability(
            to.0,
            result_word_zero,
            result_word_one,
            capability,
        ))
    };
    let r = r as i64;
    if r < 0 { Err((to, r)) } else { Ok(r == 0) }
}

/// `REPLY` through a `CALL`'s one-shot Reply capability: deliver two words to the blocked caller
/// and wake it. The capability is consumed by the kernel on use (that is what makes it one-shot),
/// so the slot is free again when this returns, and this takes the [`Reply`] by value to say so.
///
/// **It takes a [`Reply`], not a slot**, so a `CALL` server can tell a Reply from a delegation. A slot from
/// `RECEIVE_CAPABILITY` may hold anything a client chose to `SEND_CAPABILITY`, and `REPLY` is method `0`, which on a
/// rendezvous is `SEND`: a server that answered a delegated rendezvous parked itself in that `SEND`
/// for the life of the machine. A [`Reply`] comes only from [`receive_request`], which built it from
/// the kernel's own tag, so the type is the check and no server has to remember it.
pub fn reply(to: Reply, result_word_zero: u64, result_word_one: u64) -> i64 {
    // SAFETY: `svc`/`ecall`; the kernel validates the Reply capability and consumes it.
    unsafe { trap_call(typed::reply::reply(to.0, result_word_zero, result_word_one))[0] as i64 }
}

/// **A `CALL`'s one-shot Reply capability, known to be one.** The only constructor is [`receive_request`]'s reading of the kernel-written
/// `x4` ([`moho_abi::rendezvous::REPLY_DELIVERED`]), and the only consumer is [`reply`], so a server
/// cannot answer through a slot a client delegated. Neither `Copy` nor `Clone`, because a Reply
/// answers once.
#[must_use = "the caller stays blocked until this Reply is answered"]
#[derive(Debug, PartialEq, Eq)]
pub struct Reply(u64);

impl Reply {
    /// The slot this Reply occupies. For naming it to something that is not [`reply`] (a test that
    /// answers twice to prove the second is refused); reading it does not let anyone build one.
    pub fn slot(&self) -> u64 {
        self.0
    }
}

/// **What a `RECEIVE_CAPABILITY` put in `x1`, told apart by the kernel-written `x4`.**
#[derive(Debug, PartialEq, Eq)]
pub enum Delivered {
    /// A `CALL`: `x1` is the Reply the kernel minted for this caller, and `x4` said so.
    Reply(Reply),
    /// A `SEND_CAPABILITY`: `x1` is a capability the sender chose, of any type. Not a Reply, whatever the
    /// sender meant by it.
    Delegation(u64),
    /// No capability: a plain `SEND`, an interrupt signal or a death message. Never a `CALL`: one
    /// whose Reply has no room here stays queued until a receive has room for it.
    Nothing,
}

/// Whether a `RECEIVE_CAPABILITY`'s six words are a refusal: an [`moho_abi::Error`] code in word 0 and
/// zero in words 1 to 5. A refused system call answers its error in word 0 and zeroes the rest
/// (`moho_abi`'s crate documentation, "On a refusal word 0 is the Error"; decision 1128 step 10), so
/// word 1 is not a slot there, though `0` reads as one. The kernel never files a delivered capability
/// in slot 0 (`kernel/src/sched/rendezvous.rs`, `deliver_capability`, nifeos/nife#4828), so a
/// delivery always answers a nonzero word 1 and this test cannot mistake a delegation for a refusal.
fn is_refusal(registers: &[u64; 6]) -> bool {
    moho_abi::Error::try_from(registers[0] as i64).is_ok() && registers[1..].iter().all(|&w| w == 0)
}

/// The slot a `RECEIVE_CAPABILITY` delivered: word 1, or [`moho_abi::rendezvous::NO_CAPABILITY`]
/// for a refusal.
fn delivered_slot(registers: &[u64; 6]) -> u64 {
    if is_refusal(registers) {
        moho_abi::rendezvous::NO_CAPABILITY
    } else {
        registers[1]
    }
}

impl Delivered {
    /// Read word 1 of a capability receive's `registers` (the kernel's `x1`) with word 4 (`x4`) beside it. Only `0` in `x4` makes a real slot a delegation; a bound
    /// notification's `tag_word` means `capability_word` is its word, not a slot, so it reads as
    /// [`Delivered::Nothing`] rather than as a capability to delete. A refusal delivers nothing.
    pub(crate) fn decode(registers: &[u64; 6]) -> Self {
        let capability_word = registers[1];
        let tag_word = registers[4];
        if is_refusal(registers) || capability_word == moho_abi::rendezvous::NO_CAPABILITY {
            Delivered::Nothing
        } else if tag_word == moho_abi::rendezvous::REPLY_DELIVERED {
            Delivered::Reply(Reply(capability_word))
        } else if tag_word == 0 {
            Delivered::Delegation(capability_word)
        } else {
            Delivered::Nothing
        }
    }

    /// The Reply, if this was a `CALL`. **A delegation is deleted**, so a server that did not ask
    /// for one does not keep its slot: the table is [`moho_abi::CAPABILITY_TABLE_SLOTS`] slots, and a client that could
    /// fill it could stop the server receiving anything.
    pub fn into_reply(self) -> Option<Reply> {
        match self {
            Delivered::Reply(r) => Some(r),
            Delivered::Delegation(slot) => {
                objects::capability_delete(slot);
                None
            }
            Delivered::Nothing => None,
        }
    }
}

/// **One message a `CALL` server received**: the
/// two data words, the sender's badge, and what came with it, typed.
#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    /// The first data word (`x0`).
    pub w0: u64,
    /// The second data word (`x2`): a `CALL`'s second word, `0` for a `SEND_CAPABILITY`.
    pub w1: u64,
    /// The badge on the endpoint capability the sender invoked (`x3`), `0` when unbadged.
    pub badge: u64,
    /// What arrived in `x1`.
    pub delivered: Delivered,
}

/// **`RECEIVE_CAPABILITY` for a `CALL` server**: blocks
/// until a message arrives and returns it with `x1` typed by the kernel's `x4`. The receive every
/// server that answers with [`reply`] uses, because it is the only source of a [`Reply`]. A refusal is
/// a request whose `w0` is the error and whose `delivered` is [`Delivered::Nothing`].
pub fn receive_request(slot: u64) -> Request {
    // SAFETY: forwarded from `trap_call`'s contract; RECEIVE_CAPABILITY returns five words.
    let registers = unsafe { trap_call(typed::rendezvous::receive_capability(slot)) };
    Request {
        w0: registers[0],
        w1: registers[2],
        badge: registers[3],
        delivered: Delivered::decode(&registers),
    }
}

/// `SEND_CAPABILITY` on the endpoint capability in `slot`: delegate a (possibly narrowed) copy of the
/// capability in `capability_slot`, narrowed to `rights`, alongside the data word `word_one`, and block until a
/// receiver takes them. `0` or a positive ack on success; a negative `moho_abi::Error`.
///
/// Name: ratified 2026-10-08 (calef, #1842, milestone 139 (drive the unsafe count down) round 9's
/// question 2). His words: "Ratify ... `send_capability`, ..." Refused `send_capability` (round 7's
/// provisional name; capability is spelled out, calef, 2026-10-06).
pub fn send_capability(slot: u64, capability_slot: u64, rights: u64, word_one: u64) -> i64 {
    // SAFETY: `svc`/`ecall`. The kernel validates the endpoint, `GRANT` on the delegated capability,
    // and narrows it to `rights` before it delegates anything.
    unsafe {
        trap_call(typed::rendezvous::send_capability(
            slot,
            capability_slot,
            rights,
            word_one,
        ))[0] as i64
    }
}

#[cfg(test)]
mod tests {
    use moho_abi::rendezvous::{NO_CAPABILITY, REPLY_DELIVERED};

    use super::*;

    #[test]
    fn a_refused_capability_receive_delivers_no_slot() {
        let mut checked = 0;
        for code in -1024i64..0 {
            if moho_abi::Error::try_from(code).is_ok() {
                let registers = [code as u64, 0, 0, 0, 0, 0];
                assert_eq!(Delivered::decode(&registers), Delivered::Nothing);
                assert_eq!(delivered_slot(&registers), NO_CAPABILITY);
                checked += 1;
            }
        }
        assert!(checked > 0);
    }

    #[test]
    fn a_delivery_that_is_not_refusal_shaped_stays_a_delegation() {
        // The kernel files every delivery at or above slot 1, so a delegation whose first word is
        // an error code is not refusal-shaped (nifeos/nife#4828).
        for (registers, slot) in [
            ([5, 1, 0, 0, 0, 0], 1),
            ([5, 2, 0, 0, 0, 0], 2),
            ([(-3i64) as u64, 1, 0, 0, 0, 0], 1),
            ([(-3i64) as u64, 1, 0, 7, 0, 0], 1),
        ] {
            assert_eq!(Delivered::decode(&registers), Delivered::Delegation(slot));
            assert_eq!(delivered_slot(&registers), slot);
        }
    }

    #[test]
    fn a_reply_and_a_plain_message_decode_as_before() {
        assert_eq!(
            Delivered::decode(&[1, 4, 0, 0, REPLY_DELIVERED, 0]),
            Delivered::Reply(Reply(4))
        );
        assert_eq!(
            Delivered::decode(&[1, NO_CAPABILITY, 0, 0, 0, 0]),
            Delivered::Nothing
        );
    }

    /// A capability receive reads the sender's words 1 and 2 from `x2` and `x5`, so `Message` means
    /// the same after either receive.
    ///
    /// Falsification: replayable `crates/user_mode_runtime/falsifications/inter_process_communication.tests.a_capability_receive_reads_words_1_and_2_from_x2_and_x5.patch`
    #[test]
    fn a_capability_receive_reads_words_1_and_2_from_x2_and_x5() {
        for (registers, w2, delivered) in [
            ([10, 7, 11, 3, 0, 0], 0, Delivered::Delegation(7)),
            (
                [10, 4, 11, 3, REPLY_DELIVERED, 0],
                0,
                Delivered::Reply(Reply(4)),
            ),
            ([10, NO_CAPABILITY, 11, 3, 0, 12], 12, Delivered::Nothing),
        ] {
            let Received::Message(message) = received_from_capability_registers(&registers) else {
                panic!("a message, not a notification");
            };
            assert_eq!(message.w0, 10);
            assert_eq!(message.w1, 11);
            assert_eq!(message.w2, w2);
            assert_eq!(message.badge, 3);
            assert_eq!(message.label, 0);
            assert_eq!(message.delivered, delivered);
        }
        assert_eq!(
            received_from_capability_registers(&[0, 9, 0, 0, moho_abi::notification::BOUND, 0]),
            Received::Notification(9)
        );
        let error = moho_abi::Error::TableFull as i64 as u64;
        let Received::Message(refusal) =
            received_from_capability_registers(&[error, 0, 0, 0, 0, 0])
        else {
            panic!("a refusal is a message");
        };
        assert_eq!(refusal.w0, error);
        assert_eq!(refusal.w1, 0);
        assert_eq!(refusal.w2, 0);
        assert_eq!(refusal.badge, 0);
        assert_eq!(refusal.label, 0);
        assert_eq!(refusal.delivered, Delivered::Nothing);
    }
}
