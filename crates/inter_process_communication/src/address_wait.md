**Address wait queues: threads parked on a word, found again by its key** (milestone 812
(`std::thread::spawn` runs real threads in one address space), §269 (how threads share a
process) fork 2).

An address wait (Linux calls it a fast user-space mutex, "futex") is a key, `(address_space, virtual_address)`, not an object. This module is the queuing: buckets of
intrusive FIFOs, oldest waiter first within a key, with each waiter's key read back through
`key_of` because keys collide in a bucket. The kernel side is `kernel/src/sched/address_wait.rs`; see
`nifeos/record:notes/address-wait.md` and `notes/inter-process-communication.md`.

# Examples

```
use core::ptr::NonNull;
use intrusive_queue::{Link, Node, Unqueued};
use inter_process_communication::address_wait::{AddressWaitTable, Key};

struct Thread { link: Link<Thread>, key: Key }
// SAFETY: `link` projects to the `link` field by `&raw mut` and does nothing else.
unsafe impl Node for Thread {
    unsafe fn link(this: NonNull<Self>) -> NonNull<Link<Self>> {
        // SAFETY: `this` is live (the caller's promise), so its field's address is non-null.
        unsafe { NonNull::new_unchecked(&raw mut (*this.as_ptr()).link) }
    }
}
let word = Key { address_space: 7, virtual_address: 0x1000 };
let mut a = Thread { link: Link::new(), key: word };
// The token's pointer comes from the place itself, and `a` is not named again.
let pointer_a = NonNull::new(&raw mut a).unwrap();
let mut address_waits: AddressWaitTable<Thread, 4> = AddressWaitTable::new();
// SAFETY: `a` is a live local declared before `address_waits`, on no queue, minted once.
address_waits.park(word, unsafe { Unqueued::new(pointer_a) });
// SAFETY: every queued pointer is the live `Thread` above.
let mut woken = address_waits.take(word, usize::MAX, |t| unsafe { t.as_ref().key });
assert!(woken.pop_front().is_some_and(|t| t == pointer_a));
```

# BUGS

- A wake that misses walks its whole bucket (`nifeos/record:notes/address-wait.md`, BUGS).
