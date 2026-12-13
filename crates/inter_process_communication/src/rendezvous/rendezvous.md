One IPC rendezvous: its wait queues, tagged with who waits on it, so senders and receivers never
wait at once, and the pending-signal count. Senders queue by whether they need a slot in the
receiver's table, stamped in arrival order ([`Arrival`]). See `notes/inter-process-communication.md`.

# Examples

The three decisions, and the invariant across them. `T` stands in for the kernel's TCB, with
the same one link.

```
# use core::ptr::NonNull;
# use intrusive_queue::{Link, Node, Unqueued};
# use inter_process_communication::{Arrival, Rendezvous, ReceiveVerdict, SendVerdict};
# struct ThreadControlBlock { link: Link<ThreadControlBlock>, arrival: u64 }
# // SAFETY (both impls): each projects to its field by `&raw mut` and does nothing else; `t` is
# // live (the caller's promise), so the address of its field is non-null.
# unsafe impl Node for ThreadControlBlock { unsafe fn link(t: NonNull<Self>) -> NonNull<Link<Self>> { unsafe { NonNull::new_unchecked(&raw mut (*t.as_ptr()).link) } } }
# unsafe impl Arrival for ThreadControlBlock { unsafe fn arrival(t: NonNull<Self>) -> NonNull<u64> { unsafe { NonNull::new_unchecked(&raw mut (*t.as_ptr()).arrival) } } }
let mut server = ThreadControlBlock { link: Link::new(), arrival: 0 }; // declared first, so they outlive `ep`
let mut client = ThreadControlBlock { link: Link::new(), arrival: 0 };
let mut ep: Rendezvous<ThreadControlBlock> = Rendezvous::new();
// Each local's place, taken once by `&raw mut`; the locals are not named again.
let (server, client) = (NonNull::new(&raw mut server).unwrap(), NonNull::new(&raw mut client).unwrap());
// SAFETY: both point to live locals declared before `ep`, on no queue, each minted once.
let (server_token, client_token) = unsafe { (Unqueued::new(server), Unqueued::new(client)) };
// A receive with nobody sending queues, giving up its token; the caller blocks it.
assert_eq!(ep.receive(server_token), ReceiveVerdict::Blocked);
assert!(!ep.is_idle() && ep.one_queue_invariant_holds());

// A send that finds a receiver rendezvouses instead of queuing, and both tokens come back.
match ep.send(client_token) {
    SendVerdict::Rendezvous(receiver, sender) => {
        assert!(receiver == server);
        assert!(sender == client);
    }
    other => panic!("{other:?}"),
}
assert!(ep.is_idle() && ep.one_queue_invariant_holds());
```
