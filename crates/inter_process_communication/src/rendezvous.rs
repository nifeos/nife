//! **One IPC rendezvous**: its wait queues, tagged with who waits on it, its pending-signal
//! count, and what a send or a receive on it decided.
//!
//! Name: ratified 2026-11-21 (UTC).

use super::*;

/// One IPC rendezvous: its wait queues, tagged with who waits on it, so senders and receivers never
/// wait at once, and the pending-signal count. Senders wait in two queues, one for senders that
/// need a slot in the receiver's capability table and one for senders that need none, and each
/// queued sender carries its arrival stamp ([`Arrival`]), so a receive takes the oldest sender it
/// can take. See `notes/inter-process-communication.md`.
///
/// # Examples
///
/// The three decisions, and the invariant across them. `T` stands in for the kernel's TCB, with
/// the same one link.
///
/// ```
/// # use core::ptr::NonNull;
/// # use intrusive_queue::{Link, Node, Unqueued};
/// # use inter_process_communication::{Arrival, Rendezvous, ReceiveVerdict, SendVerdict};
/// # struct ThreadControlBlock { link: Link<ThreadControlBlock>, arrival: u64 }
/// # // SAFETY: `link` projects to the `link` field by `&raw mut` and does nothing else.
/// # unsafe impl Node for ThreadControlBlock { unsafe fn link(t: NonNull<Self>) -> NonNull<Link<Self>> {
/// #     // SAFETY: `t` is live (the caller's promise), so the address of its field is non-null.
/// #     unsafe { NonNull::new_unchecked(&raw mut (*t.as_ptr()).link) }
/// # } }
/// # // SAFETY: `arrival` projects to the `arrival` field by `&raw mut` and does nothing else.
/// # unsafe impl Arrival for ThreadControlBlock { unsafe fn arrival(t: NonNull<Self>) -> NonNull<u64> {
/// #     // SAFETY: as for `link`.
/// #     unsafe { NonNull::new_unchecked(&raw mut (*t.as_ptr()).arrival) }
/// # } }
/// let mut server = ThreadControlBlock { link: Link::new(), arrival: 0 }; // declared first, so they outlive `ep`
/// let mut client = ThreadControlBlock { link: Link::new(), arrival: 0 };
/// let mut ep: Rendezvous<ThreadControlBlock> = Rendezvous::new();
/// // Each local's place, taken once by `&raw mut`; the locals are not named again.
/// let (server, client) = (NonNull::new(&raw mut server).unwrap(), NonNull::new(&raw mut client).unwrap());
/// // SAFETY: both point to live locals declared before `ep`, on no queue, each minted once.
/// let (server_token, client_token) = unsafe { (Unqueued::new(server), Unqueued::new(client)) };
/// // A receive with nobody sending queues, giving up its token; the caller blocks it.
/// assert_eq!(ep.receive(server_token), ReceiveVerdict::Blocked);
/// assert!(!ep.is_idle() && ep.one_queue_invariant_holds());
///
/// // A send that finds a receiver rendezvouses instead of queuing, and both tokens come back.
/// match ep.send(client_token) {
///     SendVerdict::Rendezvous(receiver, sender) => {
///         assert!(receiver == server);
///         assert!(sender == client);
///     }
///     other => panic!("{other:?}"),
/// }
/// assert!(ep.is_idle() && ep.one_queue_invariant_holds());
/// ```
///
/// Name: ratified 2026-11-21 (UTC).
pub struct Rendezvous<T: Arrival> {
    /// The threads blocked here, and which side of a rendezvous they wait for.
    pub(crate) waiting: Waiting<T>,
    /// The arrival stamp the next sender to queue here takes. It wraps, and two stamps compare by
    /// their wrapping difference, which is exact while fewer than 2^63 senders are queued at once.
    ///
    /// Name: provisional, minted 2026-12-12 (UTC) by lane ipc-full-table-overtake.
    pub(crate) arrivals: u64,
    /// Async signals that arrived with nobody waiting. Drained by the next receive, never lost.
    pub(crate) pending: u32,
    /// This rendezvous carries a hardware interrupt, so it takes no message. Set once by
    /// [`bind_to_interrupt`](Self::bind_to_interrupt) and never cleared; while it is set,
    /// [`send`](Self::send) answers [`SendVerdict::Refused`] (§101 (notification objects), as amended)
    /// and the sender queue is empty.
    ///
    /// Name: ratified 2026-11-21 (UTC). Private, read through [`is_bound_to_interrupt`](Self::is_bound_to_interrupt).
    pub(crate) bound_to_interrupt: bool,
}

/// Who is blocked on a [`Rendezvous`]. A tag that names a queue names one with a thread on it:
/// the last pop from a queue returns the tag to [`Nobody`](Self::Nobody), which is what
/// [`one_queue_invariant_holds`](Rendezvous::one_queue_invariant_holds) checks.
///
/// Name: provisional, minted 2026-11-22 (UTC) by 1095-finish-review, after seL4's endpoint state.
/// Considered: `State`, which says nothing about threads.
pub(crate) enum Waiting<T: Node> {
    /// No thread is blocked here.
    Nobody,
    /// Senders blocked here, waiting for a receiver.
    Senders(Senders<T>),
    /// Receivers blocked here, waiting for a sender.
    Receivers(Queue<T>),
}

/// The senders blocked on a [`Rendezvous`], in two queues by whether delivering them needs a slot
/// in the receiver's capability table. Each queue is in arrival order, and the stamps
/// ([`Arrival`]) order the two against each other. At least one queue holds a thread while the
/// tag is [`Waiting::Senders`].
///
/// Two queues and a stamp, rather than one queue a full receiver walks: a receive whose table is
/// full takes the head of the slot-free queue, and one with room compares two heads, so no choice
/// walks a queue under the lock.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane ipc-full-table-overtake, with its fields.
pub(crate) struct Senders<T: Node> {
    /// Senders whose delivery files nothing in the receiver's table: a plain send, a corpse's
    /// death message.
    pub(crate) slot_free: Queue<T>,
    /// Senders whose delivery files a capability in the receiver's table: a `CALL`'s one-shot
    /// reply capability, a sent capability.
    pub(crate) needing_slot: Queue<T>,
}

impl<T: Node> Senders<T> {
    /// Both queues empty.
    pub(crate) const fn new() -> Self {
        Self {
            slot_free: Queue::new(),
            needing_slot: Queue::new(),
        }
    }

    /// No sender waits in either queue.
    fn is_empty(&self) -> bool {
        self.slot_free.is_empty() && self.needing_slot.is_empty()
    }

    /// Senders in both queues.
    fn len(&self) -> usize {
        self.slot_free.len() + self.needing_slot.len()
    }
}

/// **A node that keeps the arrival stamp a [`Rendezvous`] gives it when it queues as a sender.**
/// The stamp orders the rendezvous's two sender queues against each other, so a receive with room
/// for anything takes the sender that arrived first.
///
/// # Safety
///
/// `arrival` returns a pointer to a `u64` inside the node `this` points to, and forms no reference
/// to the node, as [`Node::link`] does for the link. The rendezvous writes the stamp while it
/// holds the node's token and reads it while the node is queued on it; nothing else may write
/// it while the node is queued.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane ipc-full-table-overtake, after `Node`'s
/// one-method shape. Considered: `Stamped`, which says less about what the stamp records.
pub unsafe trait Arrival: Node {
    /// A pointer to `this` node's arrival stamp.
    ///
    /// # Safety
    ///
    /// `this` points to a live node.
    unsafe fn arrival(this: NonNull<Self>) -> NonNull<u64>;
}

/// Which of a rendezvous's two sender queues a send joins if no receiver waits: [`Rendezvous::send`]
/// and [`Rendezvous::send_needing_slot`] pass it to the one body they share.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Need {
    /// The delivery files nothing in the receiver's table.
    NoSlot,
    /// The delivery files a capability in the receiver's table.
    Slot,
}

/// What a hang dump reads from a [`Rendezvous`]: [`debug_counts`](Rendezvous::debug_counts).
///
/// Name: ratified 2026-11-21 (UTC), with its three fields. Named fields in place of a tuple whose positions a
/// reader had to remember. Refused: keeping the tuple.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RendezvousCounts {
    /// Senders parked on the rendezvous.
    pub queued_senders: usize,
    /// Receivers parked on the rendezvous.
    pub queued_receivers: usize,
    /// Signals counted and not yet received.
    pub pending_signals: u32,
}

/// What a [`send`](Rendezvous::send) decided. Every verdict that leaves the sender off a queue
/// hands its token back, and the one that queues it does not.
///
/// Name: ratified 2026-11-21 (UTC), with its variants. The `Verdict` suffix keeps the type from sharing a name
/// with `core::marker::Send` in the same namespace, and is the word this crate's prose already uses
/// for what an operation decided. Refused: `Sent` and `Received`, `SendOutcome`, and keeping the
/// bare name.
pub enum SendVerdict<T> {
    /// A receiver was waiting: rendezvous with this one (its token, since it has left the receiver
    /// queue), and the sender does not join a queue (its token, second).
    Rendezvous(Unqueued<T>, Unqueued<T>),
    /// Nobody was waiting: the sender is now queued on this rendezvous, holding its token.
    Blocked,
    /// The rendezvous carries an interrupt and takes no message (see
    /// [`bind_to_interrupt`](Rendezvous::bind_to_interrupt)). Nothing was queued and no receiver
    /// was taken, and the sender's token comes back. The caller turns this into an error and must
    /// not block.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    Refused(Unqueued<T>),
}

/// What a [`receive`](Rendezvous::receive) decided. As for [`SendVerdict`], a verdict that leaves the
/// receiver off a queue hands its token back.
///
/// Name: ratified 2026-11-21 (UTC), with its variants. The `Verdict` suffix matches `SendVerdict`, which needs
/// it so the type does not share a name with `core::marker::Send`, and is the word this crate's
/// prose already uses for what an operation decided. Refused: `Received`, `ReceiveOutcome`, and
/// keeping the bare name.
pub enum ReceiveVerdict<T> {
    /// A pending async signal was drained; the receiver does not block (its token).
    Signal(Unqueued<T>),
    /// This queued sender was collected (its token, since it has left the sender queue); the caller
    /// decides whether to wake it. The receiver's own token is second.
    FromSender(Unqueued<T>, Unqueued<T>),
    /// Nobody was waiting: the receiver is now queued on this rendezvous, holding its token.
    Blocked,
}

// Manual impls rather than derives: a derive would demand `T: PartialEq`/`T: Debug` even though
// only the *pointer* is stored and compared, and the kernel's `T` (a TCB) is neither. Two verdicts
// are equal when they decided the same thing about the same nodes.
impl<T> PartialEq for SendVerdict<T> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (SendVerdict::Rendezvous(a, s), SendVerdict::Rendezvous(b, t)) => {
                a.as_non_null() == b.as_non_null() && s.as_non_null() == t.as_non_null()
            }
            (SendVerdict::Blocked, SendVerdict::Blocked) => true,
            (SendVerdict::Refused(a), SendVerdict::Refused(b)) => {
                a.as_non_null() == b.as_non_null()
            }
            _ => false,
        }
    }
}

impl<T> Eq for SendVerdict<T> {}

impl<T> core::fmt::Debug for SendVerdict<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            SendVerdict::Rendezvous(r, s) => f.debug_tuple("Rendezvous").field(r).field(s).finish(),
            SendVerdict::Blocked => f.write_str("Blocked"),
            SendVerdict::Refused(s) => f.debug_tuple("Refused").field(s).finish(),
        }
    }
}

impl<T> PartialEq for ReceiveVerdict<T> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (ReceiveVerdict::Signal(a), ReceiveVerdict::Signal(b)) => {
                a.as_non_null() == b.as_non_null()
            }
            (ReceiveVerdict::FromSender(a, r), ReceiveVerdict::FromSender(b, q)) => {
                a.as_non_null() == b.as_non_null() && r.as_non_null() == q.as_non_null()
            }
            (ReceiveVerdict::Blocked, ReceiveVerdict::Blocked) => true,
            _ => false,
        }
    }
}

impl<T> Eq for ReceiveVerdict<T> {}

impl<T> core::fmt::Debug for ReceiveVerdict<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ReceiveVerdict::Signal(r) => f.debug_tuple("Signal").field(r).finish(),
            ReceiveVerdict::FromSender(s, r) => {
                f.debug_tuple("FromSender").field(s).field(r).finish()
            }
            ReceiveVerdict::Blocked => f.write_str("Blocked"),
        }
    }
}

impl<T: Arrival> Rendezvous<T> {
    /// An idle rendezvous: nobody waiting, no pending signal. `const` so the kernel can
    /// build the rendezvous table at compile time rather than at boot.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub const fn new() -> Self {
        Self {
            waiting: Waiting::Nobody,
            arrivals: 0,
            pending: 0,
            bound_to_interrupt: false,
        }
    }

    /// Make this the rendezvous a hardware interrupt is delivered to, for good, refusing the
    /// senders already parked here. Every later [`send`](Self::send) is [`SendVerdict::Refused`];
    /// [`signal`](Self::signal) and [`receive`](Self::receive) are unchanged. There is no unbind,
    /// because the kernel has none.
    ///
    /// `refuse` is handed each sender queued before the bind, in FIFO order, with its token; the
    /// caller wakes each one with the error a refused send answers. Afterwards the sender queue is
    /// empty, and since `send` refuses from now on it stays empty, so no [`receive`](Self::receive)
    /// here can return [`ReceiveVerdict::FromSender`]. Queued receivers stay: they wait for the interrupt.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn bind_to_interrupt(&mut self, mut refuse: impl FnMut(Unqueued<T>)) {
        self.bound_to_interrupt = true;
        while let Some(sender) = self.take_sender() {
            refuse(sender);
        }
    }

    /// Whether [`bind_to_interrupt`](Self::bind_to_interrupt) has been called on this rendezvous.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn is_bound_to_interrupt(&self) -> bool {
        self.bound_to_interrupt
    }

    /// **Senders and receivers never wait at once, and the tag names a side only while a thread
    /// waits on it.** The layout holds the first half, since [`Waiting`] has room for one side.
    /// This checks the second: the last pop from a side returns the tag to `Nobody`, so
    /// [`is_idle`](Self::is_idle), which reads the tag, never calls an empty rendezvous busy.
    ///
    /// Name: ratified 2026-11-21 (UTC). The verb form the Rust predicate rule asks for, as its notification twin
    /// `invariant_holds` has. Refused: `is_one_queue`, which reads as a question about the queues
    /// and not about the invariant.
    pub fn one_queue_invariant_holds(&self) -> bool {
        match &self.waiting {
            Waiting::Nobody => true,
            Waiting::Senders(senders) => !senders.is_empty(),
            Waiting::Receivers(queue) => !queue.is_empty(),
        }
    }

    /// **No thread is blocked on this rendezvous** (the tag says nobody waits). The pending signal count
    /// does not count: a signal holds no thread.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn is_idle(&self) -> bool {
        matches!(self.waiting, Waiting::Nobody)
    }

    /// Diagnostic: how many senders and receivers are queued and how many signals are pending. For
    /// a hang dump, a nonzero sender count with a zero receiver count on a request rendezvous is a
    /// stalled server.
    ///
    /// Name: ratified 2026-11-21 (UTC), with [`RendezvousCounts`] and its three fields, which replace a tuple
    /// whose positions a reader had to remember.
    pub fn debug_counts(&self) -> RendezvousCounts {
        let (queued_senders, queued_receivers) = match &self.waiting {
            Waiting::Nobody => (0, 0),
            Waiting::Senders(senders) => (senders.len(), 0),
            Waiting::Receivers(receivers) => (0, receivers.len()),
        };
        RendezvousCounts {
            queued_senders,
            queued_receivers,
            pending_signals: self.pending,
        }
    }

    /// Empty the wait queues, handing every blocked thread to `f` with its token, senders in
    /// arrival order, for object revocation. The caller wakes each one with an error. Afterwards
    /// [`is_idle`](Self::is_idle) holds.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn drain_waiters(&mut self, mut f: impl FnMut(Unqueued<T>)) {
        if matches!(self.waiting, Waiting::Senders(_)) {
            while let Some(sender) = self.take_sender() {
                f(sender);
            }
            return;
        }
        if let Waiting::Receivers(mut queue) =
            core::mem::replace(&mut self.waiting, Waiting::Nobody)
        {
            while let Some(w) = queue.pop_front() {
                f(w);
            }
        }
    }

    /// Take one specific sender back off the queue, returning its token if it was there.
    ///
    /// For reaping a corpse parked as a sender, which must be unlinked before its TCB is freed.
    /// `victim` is compared by pointer and never dereferenced unless a queue holds it. The
    /// survivors keep their order and their stamps, and the cost is a walk of both sender queues
    /// to it. See
    /// `notes/inter-process-communication.md` ("Taking a thread back off a queue").
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn remove_sender(&mut self, victim: NonNull<T>) -> Option<Unqueued<T>> {
        let Waiting::Senders(senders) = &mut self.waiting else {
            return None;
        };
        let found = senders
            .slot_free
            .remove(victim)
            .or_else(|| senders.needing_slot.remove(victim));
        if senders.is_empty() {
            self.waiting = Waiting::Nobody;
        }
        found
    }

    /// Take one specific receiver back off the queue, returning its token if it was there. The
    /// twin of [`remove_sender`](Self::remove_sender), for a region teardown that ends a thread
    /// blocked in `RECEIVE` here. The kernel asks both removes, because a thread's recorded wait
    /// role does not say which queue holds it.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn remove_receiver(&mut self, victim: NonNull<T>) -> Option<Unqueued<T>> {
        let Waiting::Receivers(receivers) = &mut self.waiting else {
            return None;
        };
        let found = receivers.remove(victim);
        if receivers.is_empty() {
            self.waiting = Waiting::Nobody;
        }
        found
    }

    /// Take `victim`, a receiver the caller knows is queued here, off the receiver queue in
    /// constant time, and hand back its token. The unchecked twin of
    /// [`remove_receiver`](Self::remove_receiver), for a caller that recorded where the thread
    /// waits, as the kernel does for a receiver bound to a notification: it neither compares nor
    /// walks, because `intrusive_queue`'s `Queue::remove_unchecked` unlinks from the victim's own
    /// two pointers. `None` means no receiver waits here at all, which the contract rules out.
    ///
    /// # Safety
    ///
    /// `victim` is on this rendezvous's receiver queue now: it parked here in a receive, and
    /// nothing has taken it off since. A node on the sender queue, on another rendezvous or on no
    /// queue breaks the queues it touches, and their later use is undefined behavior.
    ///
    /// Name: provisional, minted 2026-12-10 (UTC) by notification-unbind-constant-time, after
    /// `Queue::remove_unchecked` and the standard library's `_unchecked` suffix. Considered:
    /// `unlink_receiver`, which hides that the check moved to the caller.
    pub unsafe fn remove_receiver_unchecked(&mut self, victim: NonNull<T>) -> Option<Unqueued<T>> {
        let Waiting::Receivers(receivers) = &mut self.waiting else {
            return None;
        };
        // SAFETY: `victim` is on this receiver queue, the caller's promise.
        let found = unsafe { receivers.remove_unchecked(victim) };
        if receivers.is_empty() {
            self.waiting = Waiting::Nobody;
        }
        Some(found)
    }

    /// Pop the first receiver, if receivers wait here, and return the tag to `Nobody` after the
    /// last.
    fn take_receiver(&mut self) -> Option<Unqueued<T>> {
        let Waiting::Receivers(receivers) = &mut self.waiting else {
            return None;
        };
        let receiver = receivers.pop_front();
        if receivers.is_empty() {
            self.waiting = Waiting::Nobody;
        }
        receiver
    }

    /// The sender queue a receive takes from, given whether it may take a sender that needs a
    /// slot: the queue whose head arrived first, or the slot-free queue for a receive that may not.
    /// `None` when no sender it may take waits here. Compares two heads and walks nothing.
    #[inline(always)]
    fn queue_to_take(&self, may_need_slot: bool) -> Option<Need> {
        let Waiting::Senders(senders) = &self.waiting else {
            return None;
        };
        let (Some(slot_free), Some(needing_slot)) =
            (senders.slot_free.front(), senders.needing_slot.front())
        else {
            return if !senders.slot_free.is_empty() {
                Some(Need::NoSlot)
            } else if may_need_slot && !senders.needing_slot.is_empty() {
                Some(Need::Slot)
            } else {
                None
            };
        };
        if !may_need_slot {
            return Some(Need::NoSlot);
        }
        // SAFETY: both heads are queued here, so live (`Unqueued::new`'s first obligation), and
        // a queued node's stamp is written only by `queue_sender`, before it joins.
        let (free_at, needing_at) = unsafe {
            (
                *T::arrival(slot_free).as_ptr(),
                *T::arrival(needing_slot).as_ptr(),
            )
        };
        if arrived_before(needing_at, free_at) {
            Some(Need::Slot)
        } else {
            Some(Need::NoSlot)
        }
    }

    /// The head of the sender queue `need` names, if senders wait here.
    fn sender_front(&self, need: Need) -> Option<NonNull<T>> {
        let Waiting::Senders(senders) = &self.waiting else {
            return None;
        };
        match need {
            Need::NoSlot => senders.slot_free.front(),
            Need::Slot => senders.needing_slot.front(),
        }
    }

    /// Pop the head of the sender queue `need` names, and return the tag to `Nobody` after the
    /// last sender in either queue.
    fn take_sender_from(&mut self, need: Need) -> Option<Unqueued<T>> {
        let Waiting::Senders(senders) = &mut self.waiting else {
            return None;
        };
        let sender = match need {
            Need::NoSlot => senders.slot_free.pop_front(),
            Need::Slot => senders.needing_slot.pop_front(),
        };
        if senders.is_empty() {
            self.waiting = Waiting::Nobody;
        }
        sender
    }

    /// Pop the sender that arrived first, from either queue, if senders wait here.
    fn take_sender(&mut self) -> Option<Unqueued<T>> {
        let need = self.queue_to_take(true)?;
        self.take_sender_from(need)
    }

    /// Queue `me` as a sender in the queue `need` names, stamped with the next arrival. Called
    /// only after [`take_receiver`](Self::take_receiver) found nobody, so the tag is `Senders` or
    /// `Nobody`.
    fn queue_sender(&mut self, me: Unqueued<T>, need: Need) {
        // SAFETY: `me` is the token of a live node on no queue (`Unqueued`), so nothing else
        // reads or writes its stamp now.
        unsafe { *T::arrival(me.as_non_null()).as_ptr() = self.arrivals };
        self.arrivals = self.arrivals.wrapping_add(1);
        if !matches!(self.waiting, Waiting::Senders(_)) {
            debug_assert!(self.is_idle(), "a sender queued past a waiting receiver");
            self.waiting = Waiting::Senders(Senders::new());
        }
        let Waiting::Senders(senders) = &mut self.waiting else {
            unreachable!("the tag was set to Senders above");
        };
        match need {
            Need::NoSlot => senders.slot_free.push_back(me),
            Need::Slot => senders.needing_slot.push_back(me),
        }
    }

    /// Queue `me` as a receiver. Called only after [`take_sender`](Self::take_sender) found
    /// nobody, so the tag is `Receivers` or `Nobody`.
    fn queue_receiver(&mut self, me: Unqueued<T>) {
        match &mut self.waiting {
            Waiting::Receivers(receivers) => receivers.push_back(me),
            Waiting::Nobody | Waiting::Senders(_) => {
                debug_assert!(self.is_idle(), "a receiver queued past a waiting sender");
                let mut receivers = Queue::new();
                receivers.push_back(me);
                self.waiting = Waiting::Receivers(receivers);
            }
        }
    }

    /// A sender `me` arrives. Rendezvous with a waiting receiver if there is one, otherwise `me`
    /// joins the sender queue and the caller blocks it. On a rendezvous that carries an interrupt,
    /// [`SendVerdict::Refused`] with nothing touched.
    ///
    /// Name: ratified 2026-11-21 (UTC).
    ///
    /// A queued sender joins the slot-free queue: its delivery files nothing in the receiver's
    /// capability table. [`send_needing_slot`](Self::send_needing_slot) is the twin for one that does.
    pub fn send(&mut self, me: Unqueued<T>) -> SendVerdict<T> {
        self.send_as(me, Need::NoSlot)
    }

    /// [`send`](Self::send) for a sender whose delivery files a capability in the receiver's table,
    /// such as a `CALL`'s reply capability. It meets a waiting receiver exactly as `send` does; if
    /// it queues, it joins the slot-needing queue, which a receive with no free slot passes over
    /// ([`receive_slot_free`](Self::receive_slot_free)).
    ///
    /// Name: provisional, minted 2026-12-12 (UTC) by lane ipc-full-table-overtake.
    pub fn send_needing_slot(&mut self, me: Unqueued<T>) -> SendVerdict<T> {
        self.send_as(me, Need::Slot)
    }

    /// The body [`send`](Self::send) and [`send_needing_slot`](Self::send_needing_slot) share;
    /// `need` is a constant at each, so each inlines to its own straight line.
    #[inline(always)]
    fn send_as(&mut self, me: Unqueued<T>, need: Need) -> SendVerdict<T> {
        // Before a receiver is popped: the receiver here is the driver, and handing it a sender's
        // words is the forgery the refusal exists to stop.
        if self.bound_to_interrupt {
            SendVerdict::Refused(me)
        } else if let Some(receiver) = self.take_receiver() {
            SendVerdict::Rendezvous(receiver, me)
        } else {
            self.queue_sender(me, need);
            SendVerdict::Blocked
        }
    }

    /// A receiver `me` arrives. Drain a pending signal first (never lose one behind a later
    /// sender), then collect the queued sender that arrived first, from either sender queue,
    /// otherwise `me` joins the receiver queue (and the caller should block it).
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn receive(&mut self, me: Unqueued<T>) -> ReceiveVerdict<T> {
        if self.pending > 0 {
            self.pending -= 1;
            ReceiveVerdict::Signal(me)
        } else if let Some(sender) = self.take_sender() {
            ReceiveVerdict::FromSender(sender, me)
        } else {
            self.queue_receiver(me);
            ReceiveVerdict::Blocked
        }
    }

    /// **A receiver `me` with no free slot in its capability table arrives.** As
    /// [`receive`](Self::receive), but it collects only a sender from the slot-free queue: the
    /// oldest one, which overtakes every sender still waiting for a slot. Those keep their place
    /// and their stamps.
    ///
    /// `Err(me)`, with nothing changed and the receiver's token back, when senders wait here and
    /// every one of them needs a slot. The receiver does not queue then, because a receiver and a
    /// sender never wait at once; its caller answers it `TableFull`.
    ///
    /// Name: provisional, minted 2026-12-12 (UTC) by lane ipc-full-table-overtake.
    pub fn receive_slot_free(&mut self, me: Unqueued<T>) -> Result<ReceiveVerdict<T>, Unqueued<T>> {
        if self.pending > 0 {
            self.pending -= 1;
            Ok(ReceiveVerdict::Signal(me))
        } else if let Some(sender) = self.take_sender_from(Need::NoSlot) {
            Ok(ReceiveVerdict::FromSender(sender, me))
        } else if matches!(self.waiting, Waiting::Senders(_)) {
            Err(me)
        } else {
            self.queue_receiver(me);
            Ok(ReceiveVerdict::Blocked)
        }
    }

    /// An async signal arrives. Wake a waiting receiver (returned, already dequeued), or count it
    /// for the next receive. **Not a rendezvous:** it never joins the sender queue and is never
    /// lost.
    ///
    /// # Examples
    ///
    /// Two interrupts with nobody receiving are counted, not dropped, and drained without blocking:
    ///
    /// ```
    /// # use core::ptr::NonNull;
    /// # use intrusive_queue::{Link, Node, Unqueued};
    /// # use inter_process_communication::{Arrival, Rendezvous, ReceiveVerdict};
    /// # struct ThreadControlBlock { link: Link<ThreadControlBlock>, arrival: u64 }
    /// # // SAFETY: `link` projects to the `link` field by `&raw mut` and does nothing else.
    /// # unsafe impl Node for ThreadControlBlock { unsafe fn link(t: NonNull<Self>) -> NonNull<Link<Self>> {
    /// #     // SAFETY: `t` is live (the caller's promise), so the address of its field is non-null.
    /// #     unsafe { NonNull::new_unchecked(&raw mut (*t.as_ptr()).link) }
    /// # } }
    /// # // SAFETY: `arrival` projects to the `arrival` field by `&raw mut` and does nothing else.
    /// # unsafe impl Arrival for ThreadControlBlock { unsafe fn arrival(t: NonNull<Self>) -> NonNull<u64> {
    /// #     // SAFETY: as for `link`.
    /// #     unsafe { NonNull::new_unchecked(&raw mut (*t.as_ptr()).arrival) }
    /// # } }
    /// let mut driver = ThreadControlBlock { link: Link::new(), arrival: 0 };
    /// let mut ep: Rendezvous<ThreadControlBlock> = Rendezvous::new();
    ///
    /// // Two interrupts arrive with nobody in receive. Neither is dropped; both are counted.
    /// assert!(ep.signal().is_none());
    /// assert!(ep.signal().is_none());
    ///
    /// let driver = NonNull::new(&raw mut driver).unwrap(); // its place, not named again
    /// // SAFETY: `driver` points to a live local declared before `ep`, on no queue, minted once.
    /// let token = unsafe { Unqueued::new(driver) };
    /// // The driver's next two receives drain them, and it never blocks: each hands its token back.
    /// let ReceiveVerdict::Signal(token) = ep.receive(token) else { panic!("not drained") };
    /// let ReceiveVerdict::Signal(token) = ep.receive(token) else { panic!("not drained") };
    /// // The third finds nothing left and queues.
    /// assert_eq!(ep.receive(token), ReceiveVerdict::Blocked);
    ///
    /// // And a signal arriving now wakes it, already dequeued, with its token.
    /// assert!(ep.signal().is_some_and(|t| t == driver));
    /// assert!(ep.is_idle());
    /// ```
    ///
    /// Name: ratified 2026-11-21 (UTC).
    pub fn signal(&mut self) -> Option<Unqueued<T>> {
        if let Some(receiver) = self.take_receiver() {
            Some(receiver)
        } else {
            self.pending = self.pending.saturating_add(1);
            None
        }
    }

    /// **The sender a [`receive`](Self::receive) here would collect now**, without collecting it:
    /// the sender that arrived first, from either sender queue, or `None` when a pending signal
    /// comes first or no sender waits. A receiver that must make room for what the sender carries
    /// looks first, and only then receives, so a sender it cannot take stays queued where it was.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane ipc-full-table-refuses.
    pub fn next_sender(&self) -> Option<NonNull<T>> {
        if self.pending > 0 {
            return None;
        }
        self.sender_front(self.queue_to_take(true)?)
    }

    /// **Move `victim` from the slot-needing sender queue to the slot-free one**, at the place its
    /// arrival stamp gives it there, because what it was to deliver is gone: a revocation took the
    /// capability it carried. `true` when `victim` waited in the slot-needing queue, `false`, with
    /// nothing changed, otherwise. `victim` is compared by pointer and never dereferenced unless
    /// that queue holds it.
    ///
    /// The cost is a walk of both sender queues, which is why only a revocation sweep calls it: a
    /// receive never does.
    ///
    /// Name: provisional, minted 2026-12-12 (UTC) by lane ipc-full-table-overtake.
    pub fn sender_no_longer_needs_slot(&mut self, victim: NonNull<T>) -> bool {
        let Waiting::Senders(senders) = &mut self.waiting else {
            return false;
        };
        let Some(moved) = senders.needing_slot.remove(victim) else {
            return false;
        };
        // SAFETY: `moved` is the token of a live node this rendezvous just unlinked, and its
        // stamp was written when it queued here.
        let at = unsafe { *T::arrival(moved.as_non_null()).as_ptr() };
        let mut ordered = Queue::new();
        while let Some(front) = senders.slot_free.front() {
            // SAFETY: `front` is queued here, so live, and its stamp was written when it queued.
            if !arrived_before(unsafe { *T::arrival(front).as_ptr() }, at) {
                break;
            }
            if let Some(earlier) = senders.slot_free.pop_front() {
                ordered.push_back(earlier);
            }
        }
        ordered.push_back(moved);
        ordered.append(&mut senders.slot_free);
        senders.slot_free = ordered;
        true
    }

    /// **Whether the sender [`next_sender`](Self::next_sender) names waits in the slot-needing
    /// queue**: it joined through [`send_needing_slot`](Self::send_needing_slot). `false` when
    /// `next_sender` names nobody.
    ///
    /// Name: provisional, minted 2026-12-12 (UTC) by lane ipc-full-table-overtake.
    pub fn next_sender_needs_slot(&self) -> bool {
        self.pending == 0 && self.queue_to_take(true) == Some(Need::Slot)
    }
}

/// Whether the sender stamped `a` arrived before the one stamped `b`, on one rendezvous: their
/// wrapping difference is negative, which is exact while fewer than 2^63 senders wait at once.
#[inline(always)]
fn arrived_before(a: u64, b: u64) -> bool {
    a.wrapping_sub(b).cast_signed() < 0
}

impl<T: Arrival> Default for Rendezvous<T> {
    fn default() -> Self {
        Self::new()
    }
}
