//! Address wait and wake, the scheduler half (§269 (how threads share a process) fork 2). The queues
//! are `inter_process_communication::address_wait`, the wire contract `moho_abi::address_space::ADDRESS_WAIT`, and the
//! argument `nifeos/record:notes/address-wait.md`.
//!
//! Name: provisional, minted 2026-11-21 (UTC) by lane futex-spelled-out. The module and its functions say what the call does, a wait on an address
//! and a wake of it, and not the Linux word for it (a fast user-space mutex); the alias on each
//! public function keeps that word findable. `address_wait_queued` and `address_wait_waiters` keep
//! the stem of the wait they count.

use core::sync::atomic::Ordering;

use super::{
    IPC_TABLES, Thread, Wait, current_thread_id, hold_token, schedule, take_token, trace, wake,
};

/// The key a parked address wait waiter is under, read from its own handshake: what the address wait table asks
/// of each waiter it passes while looking for a key.
///
/// # Safety
/// `waiter` is a thread on the address wait table, so a live TCB page, and `IPC_TABLES` is held. Only the
/// handshake's wait record is read, through the raw pointer, never a reference to the `Thread`.
unsafe fn address_wait_key_of(
    waiter: core::ptr::NonNull<Thread>,
) -> inter_process_communication::address_wait::Key {
    // SAFETY: the function's contract; `wait_on` is a `Copy` field read in place.
    match unsafe { (*waiter.as_ptr()).handshake.wait_on } {
        Some(Wait::Address(key)) => key,
        // A waiter on this table that is not parked on an address wait is a bookkeeping defect; a key no
        // wake can name keeps it from being woken as somebody else's.
        _ => inter_process_communication::address_wait::Key {
            address_space: u64::MAX,
            virtual_address: u64::MAX,
        },
    }
}

/// Whether `space` is the calling thread's own address space: the address wait methods' authority check,
/// since a thread may only wait on or wake words of its own space (§269 fork 2).
pub fn is_current_space(space: u64) -> bool {
    let guard = IPC_TABLES.lock();
    guard
        .as_ref()
        .and_then(|sched| sched.threads.get(current_thread_id()))
        .and_then(|t| t.space.as_ref())
        .is_some_and(|s| s.name() == space)
}

/// Which access the kernel makes to a user word: [`address_wait`]'s compare reads it, and
/// [`clear_word`] stores zero in it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WordAccess {
    Read,
    Write,
}

/// **The installed space's 32-bit word at `va`, through the direct map, for as long as `hold`
/// lives**, or `None` when the kernel must not touch it: `va` is not mapped, not user-accessible,
/// not writable when `access` is a write, mapped as device memory (`Flags::is_device`, which
/// write-combining implies), or names a frame the frame allocator does not hold as allocated RAM.
///
/// The walk and every access through the returned reference run under `hold`, which is `SPACES`
/// (`rank::MAPPINGS`), the lock every change to a user mapping takes: `MAP_INTO` and `UNMAP`
/// record and remove leaves under it, and `revoke::revoke_region` unmaps a region's pages and cuts
/// the page tables it paid for under it, before `memory_region::destroy` hands the frames back.
/// So while `hold` lives, no table this walk reads can be cut, and a frame the walk finds mapped
/// has not been unmapped, so it has not been freed and reused. The reference borrows `hold`, so it
/// cannot outlive the lock.
///
/// A device mapping is refused because the direct map does not reach every device (an aarch64
/// device page outside it is a data abort at EL1, which is fatal), and where it does, a load
/// would be a device read the program never made. The frame check is what the `SAFETY` argument
/// below rests on: every allocated RAM frame is in the direct map.
///
/// `va` is 4-aligned, which the callers check, so the word lies inside one page.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/address-wait-locked-access.
fn user_word(
    _hold: &crate::revoke::MappingHold,
    va: u64,
    access: WordAccess,
) -> Option<&core::sync::atomic::AtomicU32> {
    debug_assert!(va.is_multiple_of(4), "a user word at a misaligned address");
    let (phys, flags) = crate::arch::mmu::translate_user(va)?;
    if !flags.is_user_accessible()
        || flags.is_device()
        || (access == WordAccess::Write && !flags.is_writable())
        || crate::memory::frame_is_allocated(phys) != Some(true)
    {
        return None;
    }
    // SAFETY: `phys` is an allocated RAM frame (checked above), so the direct map covers it, and
    // `va` is 4-aligned, so the word is aligned and inside the page. The frame stays mapped, so
    // stays allocated to this space's owner, until `SPACES` is released, and the returned
    // reference borrows the hold that keeps it so. An atomic, because user threads access the
    // word concurrently.
    Some(unsafe {
        &*(crate::arch::mmu::phys_to_virt(phys) as *const core::sync::atomic::AtomicU32)
    })
}

/// `AddressSpace::WAIT`, the kernel half (§269 fork 2): park the calling thread on the 32-bit word
/// at `va` in its own space `space`, unless the word no longer holds `expected`. `Ok(0)` after a
/// wake, `Ok(1)` if the word differed, `BadPointer` if `va` is not mapped readable to user mode as
/// RAM ([`user_word`]). The system call layer has checked the flags, the alignment and that
/// `space` is the caller's. A thread whose region is destroyed while it is parked never returns.
///
/// Reads the word and parks under one hold of `IPC_TABLES`, which `WAKE` also takes, so a
/// waker's store is either seen here or finds this thread parked (nifeos/record:notes/address-wait.md). The load is
/// `Acquire`, pairing with the waker's store. The walk and the load run under `SPACES` as well,
/// taken beneath `IPC_TABLES` and released before the park, so no revocation can free the frame
/// between them.
///
/// # BUGS
///
/// A wait now holds `IPC_TABLES` while it waits for `SPACES`, so a long `revoke_region` scan on
/// another core lengthens every `IPC_TABLES` holder's wait behind this one. The bound is the
/// revocation's, not this caller's, but it is paid on the scheduler's lock. Two ways out, both
/// larger than this fix: a user access that takes its own fault (FreeBSD's `fueword32`, OpenBSD's
/// `copyin32`), which needs a fault-fixup table on every architecture, or an address wait table
/// with its own lock beneath `SPACES`, so the compare runs outside `IPC_TABLES`.
///
/// Name: provisional, minted 2026-11-21 (UTC) by lane futex-spelled-out. Spelled out from the Linux word.
#[doc(alias = "futex")]
pub fn address_wait(space: u64, va: u64, expected: u32) -> Result<u64, moho_abi::Error> {
    let key = inter_process_communication::address_wait::Key {
        address_space: space,
        virtual_address: va,
    };
    {
        let mut guard = IPC_TABLES.lock();
        let sched = guard.as_mut().expect("no scheduler");
        let word = {
            let hold = crate::revoke::hold();
            user_word(&hold, va, WordAccess::Read).map(|w| w.load(Ordering::Acquire))
        };
        let Some(word) = word else {
            return Err(moho_abi::Error::BadPointer);
        };
        if word != expected {
            return Ok(1);
        }
        let current = current_thread_id();
        let token = take_token(sched, current);
        sched.address_waits.park(key, token);
        let t = sched.threads.get_mut(current).expect("running thread");
        t.handshake.park(Wait::Address(key)); // only a WAKE may wake us
        trace::record(trace::Event::BlockSelf, current, 12);
    }
    schedule(); // blocks; a WAKE serves us and makes us Ready
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().expect("no scheduler");
    let t = sched
        .threads
        .get_mut(current_thread_id())
        .expect("running thread");
    // Nothing aborts an address wait: a waiter whose region is destroyed is unlinked and finished
    // (`finish_blocked_resident`) and never runs again. The flag is still taken, because every
    // park's caller takes it (`thread_wake_handshake`'s BUGS), and a stale one left by another
    // path reads as a wake, which every caller of an address wait already treats as possibly
    // spurious.
    let aborted = t.handshake.take_aborted();
    debug_assert!(!aborted, "an address wait waiter was aborted");
    Ok(0)
}

/// `AddressSpace::WAKE`, the kernel half (§269 fork 2): wake up to `count` threads parked on the
/// word at `va` in `space`, oldest first, and return how many. Reads no memory, so an unmapped `va`
/// has no waiters. The woken are placed on this core: the waker is usually about to block or yield.
///
/// Name: provisional, minted 2026-11-21 (UTC) by lane futex-spelled-out. Spelled out from the Linux word.
#[doc(alias = "futex")]
pub fn address_wake(space: u64, va: u64, count: u64) -> u64 {
    let key = inter_process_communication::address_wait::Key {
        address_space: space,
        virtual_address: va,
    };
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().expect("no scheduler");
    let maximum = usize::try_from(count).unwrap_or(usize::MAX);
    // SAFETY: every waiter on the table is a live TCB, and `IPC_TABLES` is held.
    let mut woken = sched
        .address_waits
        .take(key, maximum, |w| unsafe { address_wait_key_of(w) });
    let mut n = 0;
    while let Some(token) = woken.pop_front() {
        let tid = hold_token(token);
        let t = sched
            .threads
            .get_mut(tid)
            .expect("an address wait waiter vanished under IPC_TABLES");
        t.mailbox = [0; 5];
        t.handshake.serve();
        trace::record(trace::Event::Served, tid, 12);
        wake(sched, tid);
        n += 1;
    }
    n
}

/// **Store zero in the installed space's 32-bit word at `va`**, and say whether it was stored:
/// the exit word's store, apart from its wake so a test can ask it of a mapping of its own. A
/// word [`user_word`] refuses for writing is left alone. `va` is 4-aligned.
///
/// The walk and the store run under `SPACES` and nothing else, so a revocation of the frame
/// either finished before (the word is no longer mapped, and nothing is stored) or waits until
/// after. The store is `Release`, so a joiner that wakes and reads zero also sees every write
/// this thread made before it.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/address-wait-locked-access.
pub fn clear_word(va: u64) -> bool {
    let hold = crate::revoke::hold();
    user_word(&hold, va, WordAccess::Write)
        .map(|w| w.store(0, Ordering::Release))
        .is_some()
}

/// `SYSTEM_CALL_EXIT_THREAD`'s word: store zero in the calling thread's 32-bit word at `va` and wake every
/// address wait waiter on it, so a joiner may free the thread's stack. Called before the thread departs,
/// which runs on the kernel stack, so the user stack is not touched again. A word that is zero,
/// misaligned, outside the user half, not mapped writable or not RAM ([`clear_word`]) is skipped:
/// nothing stops an exit.
pub(super) fn clear_and_wake(va: u64) {
    if va == 0
        || !va.is_multiple_of(4)
        || !<crate::arch::mmu::Format as page_tables::PageFormat>::is_in_half(
            page_tables::Half::Low,
            va,
        )
    {
        return;
    }
    let space = {
        let guard = IPC_TABLES.lock();
        guard
            .as_ref()
            .and_then(|sched| sched.threads.get(current_thread_id()))
            .and_then(|t| t.space.as_ref())
            .map(|s| s.name())
    };
    let Some(space) = space else { return };
    if clear_word(va) {
        address_wake(space, va, u64::MAX);
    }
}

/// How many threads are linked on the address wait table at all: for the tests, which must see a TCB
/// left linked after its thread was torn down, which no longer has a key to be counted under.
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
///
/// Name: provisional, minted 2026-11-21 (UTC) by lane futex-spelled-out. Spelled out from the Linux word.
#[doc(alias = "futex")]
pub fn address_wait_queued() -> usize {
    let guard = IPC_TABLES.lock();
    guard.as_ref().map_or(0, |sched| sched.address_waits.len())
}

/// How many threads are parked on the address wait at `va` in `space`: for the tests, which need to know
/// a thread is asleep on exactly this word before they wake it.
#[cfg_attr(not(feature = "system_tests"), allow(dead_code))]
///
/// Name: provisional, minted 2026-11-21 (UTC) by lane futex-spelled-out. Spelled out from the Linux word.
#[doc(alias = "futex")]
pub fn address_wait_waiters(space: u64, va: u64) -> usize {
    let key = inter_process_communication::address_wait::Key {
        address_space: space,
        virtual_address: va,
    };
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().expect("no scheduler");
    // SAFETY: as `address_wake`'s.
    sched
        .address_waits
        .waiter_count(key, |w| unsafe { address_wait_key_of(w) })
}
