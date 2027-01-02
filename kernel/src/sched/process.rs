//! The process object (§269 (how threads share a process) forks 1, 3 and 5): a page retyped from
//! its creator's region, holding what its threads share, the capability table, the address space,
//! the count of its members, and how it ended. `moho_abi::process` is the contract; `nifeos/record:notes/processes.md`
//! has the argument and the limits.
//!
//! Membership is counted, and the count keeps every pointer here sound: the page is reclaimed only
//! when no thread is a member ([`reap_region`]), and the space released only once the process has
//! ended with no member left ([`leave`], [`destroy`]). A process ends when its last member leaves,
//! so no table the revocation sweeps cannot reach through a thread is ever joined again.
//!
//! Name: provisional (milestone 812's lane, 2026-10-10 UTC).

use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use super::{
    Binder, IPC_TABLES, IpcTables, ProcessPageAddress, RendezvousId, State, Thread, ThreadId,
    deliver_death, finish_blocked_resident, process_entry, strand_callers_in,
    strand_callers_left_by,
};
use crate::thread::CapabilityTableLock;
use crate::user::{BoundSpace, Holder};

/// A process's name: generational over the scheduler's process registry, what an `Object::Process`
/// capability carries. *(Provisional, as the object is.)*
pub type ProcessId = u64;

/// The most processes that can exist at once, whole machine: one per thread at most, so the thread
/// ceiling.
pub(crate) const MAXIMUM_PROCESSES: usize = super::MAXIMUM_THREADS;

/// **What lives at the start of a process's page.** The capability table follows it, at
/// [`TABLE_OFFSET`], outside the struct for the reason `thread::capability_table_of` gives: a
/// member reads the table under its own lock while another core may hold `IPC_TABLES` and a `&mut`
/// to this.
pub(super) struct ProcessPage {
    /// The copy each member takes as its own `Thread::space`; `None` once released.
    space: Option<BoundSpace>,
    /// The registry's name for the space, by which it is released.
    space_name: u64,
    /// Threads whose `process` is this one and that are still in the thread table.
    members: u32,
    /// Members that have ever been started, which only grows: how a finished program proves, from
    /// the kernel's side, how many threads it ran.
    started: u32,
    /// No thread may join or start here any more, and every member has been ended.
    ended: bool,
    /// How it ended, `[event, pc, addr]` in `moho_abi::fault`'s format: what a supervised member reports
    /// when it is ended by another member's `exit` or fault.
    ended_by: [u64; 3],
    /// Thread page slots of the space, one bit each, that a region's removal phase took from the
    /// members it removed. That phase holds `IPC_TABLES`, beneath the registry's lock, so it cannot
    /// give them back itself; the next join does, before it takes a slot ([`space_name_of`]). Each
    /// slot is given back once: by this, or by [`reap_corpse`], never both, since both take the
    /// thread's `thread_page`.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane fix/process-lifecycle-refusals.
    thread_pages_to_give_back: u16,
    /// **The first member's entry and stack pointer for the coverage dump**, recorded once when
    /// its entry is configured. Provisional field name.
    #[cfg(feature = "coverage")]
    first_entry: Option<(u64, u64)>,
}

/// Where the shared table lives in the page.
const TABLE_OFFSET: usize =
    size_of::<ProcessPage>().next_multiple_of(align_of::<CapabilityTableLock>());
const _: () = assert!(
    TABLE_OFFSET + size_of::<CapabilityTableLock>() <= page_tables::PAGE_SIZE as usize,
    "a process and its capability table no longer fit in one page"
);

fn page_at(phys: u64) -> *mut ProcessPage {
    crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(phys)).get() as *mut ProcessPage
}

fn table_at(phys: u64) -> *const CapabilityTableLock {
    (crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(phys)).get() as usize + TABLE_OFFSET)
        as *const CapabilityTableLock
}

fn process_of(sched: &IpcTables, pid: ProcessId) -> Option<&'static mut ProcessPage> {
    let phys = sched.processes.get(process_entry(pid))?.address();
    // SAFETY: retyped exclusively for this process, its region pinned while the name resolves,
    // direct-mapped, and serialized by IPC_TABLES, which every caller holds.
    Some(unsafe { &mut *page_at(phys) })
}

/// **`RETYPE_OBJECT` of `object_type::PROCESS`**: a process in `region`'s memory, holding the space
/// `space` names. `WrongState` if the space already has a holder, `NoSuchSlot` if it does not
/// resolve, `OutOfMemory` if the region is out of budget, and `SystemTableFull` if the process
/// registry is full.
pub fn create_process_from(region: u64, space: u64) -> Result<ProcessId, moho_abi::Error> {
    let mut created = None;
    crate::user::bind_user_address_space(space, |bound| {
        let mut guard = IPC_TABLES.lock();
        let sched = guard.as_mut().ok_or(moho_abi::Error::NoSuchSlot)?;
        if sched.processes.len() >= MAXIMUM_PROCESSES {
            return Err(moho_abi::Error::SystemTableFull);
        }
        let phys = crate::memory_region::retype_object_page(
            region,
            crate::memory_region::ObjectKind::Process,
        )
        .ok_or(moho_abi::Error::OutOfMemory)?;
        // SAFETY: a fresh page retyped for this process alone, direct-mapped; both writes are
        // inside it by the assertion on `TABLE_OFFSET`.
        unsafe {
            page_at(phys.get()).write(ProcessPage {
                space: Some(bound),
                space_name: space,
                members: 0,
                started: 0,
                ended: false,
                ended_by: [0; 3],
                thread_pages_to_give_back: 0,
                #[cfg(feature = "coverage")]
                first_entry: None,
            });
            crate::thread::write_empty_capability_table(table_at(phys.get()).cast_mut());
        }
        // The check above counts live entries, so a table with no free slot can still refuse the
        // insert. Then the count the retype took goes back; the page stays spent.
        let Some(pid) = sched
            .processes
            .insert_with_key(|_| ProcessPageAddress::new(phys.get()))
            .ok()
            .map(generational_table::Key::to_bits)
        else {
            crate::memory_region::release_object(region, crate::memory_region::ObjectKind::Process);
            return Err(moho_abi::Error::SystemTableFull);
        };
        created = Some(pid);
        Ok(Holder::Process(pid))
    })?;
    created.ok_or(moho_abi::Error::OutOfMemory)
}

/// **Join the embryo `tid` to `pid`**: the `CONFIGURE` that is given a process capability with
/// `BIND`. The thread takes the process's space and table and becomes a member, and whatever its
/// own table holds moves into the process's at the same slots, which is what lets a loader endow a
/// thread before it joins exactly as it always has. Caller holds `IPC_TABLES` and has checked that
/// `tid` is an embryo; the move is under that hold, so no revocation sweep sees it half done.
///
/// - `Gone` if the process has ended or no longer resolves: nothing joins a process that is over.
/// - `SlotOccupied` if a slot the embryo holds is already taken in the process's table. Nothing
///   moves on a refusal.
///
/// # BUGS
/// - A moved capability's key changes when the process's slot has been emptied before: the embryo
///   was endowed with one key and the member holds another, and nothing tells the thread or its
///   loader. The join cannot refuse first, since `capability_table` 0.1.0-pre.1 does not say what
///   generation an empty slot has reached, and undoing a move advances both slots further. No
///   loader today endows a thread for a process that already has members; one that does needs the
///   new keys reported back, or a refusal the table can check before anything moves.
/// - A process slot the table has retired (after 2^48 - 1 removals) refuses the move, and the
///   capability is dropped.
pub(super) fn join(
    sched: &mut IpcTables,
    tid: ThreadId,
    pid: ProcessId,
) -> Result<BoundSpace, moho_abi::Error> {
    let phys = sched
        .processes
        .get(process_entry(pid))
        .ok_or(moho_abi::Error::Gone)?
        .address();
    let process = process_of(sched, pid).ok_or(moho_abi::Error::Gone)?;
    let (false, Some(space)) = (process.ended, process.space) else {
        return Err(moho_abi::Error::Gone);
    };
    let ptr = sched
        .threads
        .pointer(tid)
        .ok_or(moho_abi::Error::NoSuchSlot)?;
    // SAFETY: a live embryo's page pointer and this process's page, under IPC_TABLES. The two
    // tables are locked one at a time, never nested, since they share a rank; and slot by slot,
    // not copied whole, because a table is over two kilobytes and this runs on a kernel stack.
    unsafe {
        let own = &*crate::thread::own_capability_table_of(ptr);
        let shared = &*table_at(phys);
        // The occupied slots of a table by number, one bit each: a table has
        // `CAPABILITY_TABLE_SLOTS` (64) slots, so one word holds them all.
        const _: () =
            assert!(crate::capability_object::CAPABILITY_TABLE_SLOTS <= u64::BITS as usize);
        let held = |table: &CapabilityTableLock| {
            table.lock().iter().fold(0u64, |slots, (key, _)| {
                slots | 1 << crate::capability_object::slot_index(key)
            })
        };
        if held(own) & held(shared) != 0 {
            return Err(moho_abi::Error::SlotOccupied);
        }
        // Each pass moves the lowest slot the embryo still holds, so the walk ends within one
        // pass per slot. A capability lands at the same number, at the generation the process's
        // slot has reached.
        for _ in 0..crate::capability_object::CAPABILITY_TABLE_SLOTS {
            let Some((key, capability)) = own
                .lock()
                .iter()
                .next()
                .map(|(key, capability)| (key, *capability))
            else {
                break;
            };
            {
                let mut guard = shared.lock();
                let _ = guard.insert_at(crate::capability_object::slot_index(key), capability);
            }
            let mut guard = own.lock();
            let _ = guard.remove(key);
        }
        (*ptr).process = Some(pid);
        (*ptr).capability_table = table_at(phys);
    }
    process.members += 1;
    Ok(space)
}

/// **`Process::CAPABILITY_INSERT`**: copy the capability in `delegation.slot`, narrowed to
/// `delegation.rights`, into the table `pid`'s threads share, at `target` (`None` first free,
/// `Some(slot)` slot `slot`), and answer its key. The source is read and the copy filed under one
/// hold of `IPC_TABLES`, so a revocation runs before the read (refused) or after the filing (found);
/// process resolution and the end check share that hold. The caller's table lock drops before the
/// process's is taken, so two tables are never locked at once, even by a member of `pid`.
///
/// Refusals: `NoSuchSlot` for an empty source, `NotPermitted` without `GRANT` or on a widening,
/// `Gone` for an ended or unresolved process, `WrongState` while no thread has joined, and
/// `SlotOccupied`, `InvalidArgument` or `TableFull` as the thread method answers them; nothing changes on refusal.
///
/// # BUGS
/// - The reserved fault slot stays as it is: a member's `START` takes `abi::fault::FAULT_RENDEZVOUS_SLOT`
///   from the shared table and is supervised on it. The loader fills it before the first member runs;
///   a member of a running process can take it between insert and `START`, as before this method.
///   `START` needs `WRITE`, only removes a capability, and gains no authority; an argument naming the supervisor is out of scope.
/// - On `x86_64`, a `PortRange` inserted in a process is cached in no thread, so the capability lands
///   and opens no port, as `SEND_CAPABILITY` does today; no shipped process holds one, every driver is a plain thread.
///
/// Name: provisional, minted 2026-01-02 (UTC) by lane/5579-process-insert-method, as nifeos/nife#5370 names it.
pub(crate) fn delegate_capability(
    pid: ProcessId,
    delegation: super::Delegation,
    target: Option<u64>,
) -> Result<u64, moho_abi::Error> {
    let mut guard = IPC_TABLES.lock();
    let sched = guard.as_mut().ok_or(moho_abi::Error::NoSuchSlot)?;
    let capability = {
        let capabilities = sched
            .threads
            .capabilities(super::current_thread_id())
            .ok_or(moho_abi::Error::NoSuchSlot)?;
        delegation.derive(&capabilities.lock())?
    };
    let phys = sched
        .processes
        .get(process_entry(pid))
        .ok_or(moho_abi::Error::Gone)?
        .address();
    let process = process_of(sched, pid).ok_or(moho_abi::Error::Gone)?;
    if process.ended {
        return Err(moho_abi::Error::Gone);
    }
    if process.members == 0 {
        return Err(moho_abi::Error::WrongState);
    }
    // SAFETY: the table in this process's page, which stays retyped while its name resolves,
    // and its name is not removed under this hold of `IPC_TABLES`.
    let table = unsafe { &*table_at(phys) };
    let landed = match target {
        None => table.lock().insert(capability),
        Some(slot) => table.lock().insert_at(slot, capability),
    }
    .map(capability_table::Key::bits)
    .map_err(|refusal| match refusal {
        capability_table::Error::SlotOccupied => moho_abi::Error::SlotOccupied,
        capability_table::Error::NoSuchSlot => moho_abi::Error::InvalidArgument,
        _ => moho_abi::Error::TableFull,
    })?;
    Ok(landed)
}

/// **Remember the first member's entry and stack pointer for the coverage dump**, only while the
/// process has one member and has none recorded yet. Provisional name.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
#[cfg(feature = "coverage")]
pub(super) fn record_first_entry(
    sched: &IpcTables,
    pid: ProcessId,
    entry: memory_address_kinds::VirtualCpuAddress,
    user_sp: memory_address_kinds::VirtualCpuAddress,
) {
    if let Some(process) = process_of(sched, pid)
        && process.members == 1
        && process.first_entry.is_none()
    {
        process.first_entry = Some((entry.get(), user_sp.get()));
    }
}

/// **The first member's entry and stack pointer**, when one was recorded. Provisional name.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5360-el0-program-coverage.
#[cfg(feature = "coverage")]
pub(super) fn first_entry_of(sched: &IpcTables, pid: ProcessId) -> Option<(u64, u64)> {
    process_of(sched, pid).and_then(|process| process.first_entry)
}

/// The registry's name for `pid`'s space, while the process may still be joined: what a joining
/// thread takes its current-CPU page slot in before it takes `IPC_TABLES` to join. With it, the
/// slots [`ProcessPage::thread_pages_to_give_back`] held, taken out, for the caller to give back to
/// the registry before it takes one.
pub(super) fn space_name_of(pid: ProcessId) -> Option<(u64, u16)> {
    let guard = IPC_TABLES.lock();
    let p = process_of(guard.as_ref()?, pid)?;
    (!p.ended && p.space.is_some()).then(|| {
        (
            p.space_name,
            core::mem::take(&mut p.thread_pages_to_give_back),
        )
    })
}

/// **A region's removal phase takes `tid`'s thread page slot** into its process's
/// [`ProcessPage::thread_pages_to_give_back`], before `tid` leaves the process and the thread
/// table. A thread with no slot, or no process, has nothing to hold. Caller holds `IPC_TABLES`.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane fix/process-lifecycle-refusals.
pub(super) fn hold_thread_page(sched: &mut IpcTables, tid: ThreadId) {
    let Some(t) = sched.threads.get_mut(tid) else {
        return;
    };
    let (Some(pid), Some((name, slot))) = (t.process, t.thread_page) else {
        return;
    };
    t.thread_page = None;
    if let Some(process) = process_of(sched, pid)
        && process.space_name == name
    {
        process.thread_pages_to_give_back |= 1 << slot;
    }
}

/// **May `tid` start?** Not if it is a member of a process that has ended (`Gone`).
pub(super) fn refuses_start(sched: &IpcTables, t: &Thread) -> bool {
    t.process
        .is_some_and(|pid| process_of(sched, pid).is_none_or(|p| p.ended))
}

/// **A member of `pid` has just been started**: count it in [`ProcessPage::started`]. Caller holds
/// `IPC_TABLES`, and the start has passed [`refuses_start`].
pub(super) fn count_start(sched: &IpcTables, pid: ProcessId) {
    if let Some(process) = process_of(sched, pid) {
        process.started = process.started.saturating_add(1);
    }
}

/// Is `t` a thread that runs, or may yet run (`Ready`, `Running`, `Blocked`)?
fn is_running(t: &Thread) -> bool {
    matches!(
        t.handshake.state,
        State::Ready | State::Running | State::Blocked
    )
}

/// **End `pid`, and every member but `except`.** Records how it ended, so a supervised member ended
/// here reports that. A blocked member is finished in place; a ready or running one is marked
/// killed and dies at its next preemption, the §16 (object revocation) amendment's mechanism; and
/// one still switching out into a block is marked killed and finished once its switch-out is done
/// (`switch::finish_switch`). A member that is itself the caller (`except`) departs on its own.
/// Every caller whose `CALL` the process collected and has not answered is freed with `Gone` here,
/// once the blocked members are finished: no member answers after its process has ended, and a
/// process whose members were all blocked has nobody left whose departure would free them. A killed
/// member that collects another call before it dies frees that one at its own departure
/// ([`strand_callers_left_by`]). Caller holds `IPC_TABLES`.
pub(super) fn end(sched: &mut IpcTables, pid: ProcessId, except: ThreadId, how: [u64; 3]) {
    let Some(phys) = sched.processes.get(process_entry(pid)).map(|e| e.address()) else {
        return;
    };
    let Some(process) = process_of(sched, pid) else {
        return;
    };
    if mark_ended(process, how) {
        end_members(sched, except, false, |_, t| t.process == Some(pid));
        // SAFETY: the table in this process's page, which stays retyped while its name resolves,
        // and its name is not removed under this hold of `IPC_TABLES`.
        strand_callers_in(sched, unsafe { &*table_at(phys) });
    }
}

/// Mark `process` ended by `how`, unless it already has. Returns whether it was live.
fn mark_ended(process: &mut ProcessPage, how: [u64; 3]) -> bool {
    if process.ended {
        return false;
    }
    process.ended = true;
    process.ended_by = how;
    true
}

/// What one pass of [`end_members`] does to a thread.
enum MemberEnd {
    /// Blocked and off its core: unlinked and finished where it waits, and its end reported.
    Finish,
    /// Can still run, or is switching out: killed, to die at its next preemption or switch-out.
    Kill,
    /// An embryo, taken out of its process.
    Detach,
}

/// **End every thread `ends` names but `except`, in one pass of the thread table.** For each
/// member of an ended process: finished in place if parked, killed if it can still run or is still
/// switching out (it then finishes itself, `switch::finish_switch`). With
/// `detach_embryos`, an embryo is detached as well; otherwise it stays, and `refuses_start` keeps
/// it from running. Caller holds `IPC_TABLES`.
///
/// One pass: the walk resumes at the slot after each thread it acts on ([`members_from`]), and
/// what it does to one thread moves no other to a lower slot and makes none a member.
fn end_members(
    sched: &mut IpcTables,
    except: ThreadId,
    detach_embryos: bool,
    ends: impl Fn(&ProcessTable, &Thread) -> bool,
) {
    let mut cursor = 0;
    loop {
        let processes = &sched.processes;
        let next = members_from(&sched.threads, cursor, |t| {
            if t.id == except || !ends(processes, t) {
                None
            } else if t.handshake.state == State::Blocked
                && !t.handshake.on_cpu
                && !t.handshake.wake_pending
                && !t.being_reaped
            {
                Some(MemberEnd::Finish)
            } else if is_running(t) {
                Some(MemberEnd::Kill)
            } else if detach_embryos && t.handshake.state == State::Embryo {
                Some(MemberEnd::Detach)
            } else {
                None
            }
        });
        let Some((slot, tid, action)) = next else {
            break;
        };
        cursor = slot + 1;
        match action {
            MemberEnd::Finish => {
                finish_blocked_resident(sched, tid);
                report_if_supervised(sched, tid);
            }
            MemberEnd::Kill => {
                if let Some(t) = sched.threads.get_mut(tid) {
                    t.killed = true;
                }
            }
            MemberEnd::Detach => {
                let _ = detach(sched, tid);
            }
        }
    }
}

/// The first thread at slot `from` or later for which `pick` says what to do, as its slot, its
/// name and that answer: the resumable walk process teardown makes ([`end_members`],
/// [`reap_corpses`]), as `region_reaping::next_slot_in` is for the other tables. A caller that
/// resumes at the slot after the one returned walks the table once.
fn members_from<A>(
    threads: &super::thread_table::Threads,
    from: usize,
    pick: impl Fn(&Thread) -> Option<A>,
) -> Option<(usize, ThreadId, A)> {
    threads.iter_from(from).find_map(|(slot, t)| {
        #[cfg(feature = "system_tests")]
        TEARDOWN_VISITS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        pick(t).map(|action| (slot, t.id, action))
    })
}

/// **Thread-table entries process teardown has looked at**, counted by [`members_from`], for a test
/// that holds one teardown to one walk of the table.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/process-teardown-no-straggler.
#[cfg(feature = "system_tests")]
static TEARDOWN_VISITS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// **How many thread-table entries process teardown has looked at since the last call**, and start
/// counting again from zero. For a test.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/process-teardown-no-straggler.
#[cfg(feature = "system_tests")]
pub fn take_teardown_visits() -> usize {
    TEARDOWN_VISITS.swap(0, core::sync::atomic::Ordering::Relaxed)
}

/// **May a member other than `tid` still answer a call collected in `tid`'s table?** Only when
/// `tid` is a member of a process that has not ended and another member runs, or may yet run
/// (`Ready`, `Running`, `Blocked`): the same test by which [`depart`] decides that an `exit_thread`
/// leaves its process alive. A thread with a table of its own has nobody else to answer.
/// [`strand_callers_left_by`] asks it. Caller holds `IPC_TABLES`.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/ipc-callers-on-thread-exit. The pull request
/// records no other name considered.
pub(super) fn another_member_answers(sched: &mut IpcTables, tid: ThreadId) -> bool {
    let Some(pid) = sched.threads.get(tid).and_then(|t| t.process) else {
        return false;
    };
    if process_of(sched, pid).is_none_or(|p| p.ended) {
        return false;
    }
    sched
        .threads
        .iter_mut()
        .any(|o| o.process == Some(pid) && o.id != tid && is_running(o))
}

/// **A supervised member that its process's end has just turned into a corpse** reports that end to
/// its supervisor, as it would have reported its own: `[event, tid, pc, addr, 0]`, from the corpse.
/// A member nobody supervises is simply finished. Caller holds `IPC_TABLES`, and `tid` is off every
/// queue with its token at home.
pub(super) fn report_if_supervised(sched: &mut IpcTables, tid: ThreadId) {
    let Some(t) = sched.threads.get(tid) else {
        return;
    };
    let (Some(ep), Some(pid)) = (t.fault_ep, t.process) else {
        return;
    };
    let label = t.fault_label;
    let Some(how) = process_of(sched, pid).map(|p| p.ended_by) else {
        return;
    };
    let msg = [how[0], tid, how[1], how[2], 0];
    if let Some(t) = sched.threads.get_mut(tid) {
        t.fault_msg = Some(msg);
        t.mailbox = msg;
        t.handshake.state = State::Dead;
    }
    deliver_death(sched, tid, ep, msg, label);
}

/// [`report_if_supervised`], for a finished member whose process has ended. A resident its own
/// region's owner takes from a live process has no end to report. Caller holds `IPC_TABLES`.
pub(super) fn report_if_ended(sched: &mut IpcTables, tid: ThreadId) {
    if sched
        .threads
        .get(tid)
        .and_then(|t| t.process)
        .and_then(|pid| process_of(sched, pid))
        .is_some_and(|p| p.ended)
    {
        report_if_supervised(sched, tid);
    }
}

/// **The killed-thread conversion's half**: a killed member that has just become `Finished` at its
/// own preemption reports its process's end if it is supervised, as [`report_if_ended`] decides. A
/// member killed by its own region's reclaim while its process lives has no end to report, and
/// stays silent like its blocked twin: an unended process's `ended_by` is no event
/// `moho_abi::fault` defines. Caller holds `IPC_TABLES`; `tid` is the current thread, so its token
/// is the one the switch is holding.
pub(super) fn on_killed(sched: &mut IpcTables, tid: ThreadId) {
    report_if_ended(sched, tid);
}

/// **The calling member departs**, by `exit` (`whole`), a fault (`whole`), or `exit_thread`.
/// Decides whether the process ends with it: always for `exit` and a fault, and for `exit_thread`
/// only when no other member runs. Ending it ends every other member. Returns the supervision this
/// departure reports to: the thread's own, which a process gives its first member. Caller holds
/// `IPC_TABLES`.
pub(super) fn depart(
    sched: &mut IpcTables,
    current: ThreadId,
    whole: bool,
    how: [u64; 3],
) -> Option<(RendezvousId, u64)> {
    let t = sched.threads.get(current)?;
    let own = t.fault_ep.map(|ep| (ep, t.fault_label));
    let Some(pid) = t.process else {
        return own;
    };
    let others_run = sched
        .threads
        .iter_mut()
        .any(|o| o.process == Some(pid) && o.id != current && is_running(o));
    if whole || !others_run {
        end(sched, pid, current, how);
    }
    own
}

/// **`tid` leaves its process**, because it is being removed from the thread table (reaped, or
/// swept with its region) or detached from a process whose region is going. The last member out
/// ends the process; the returned name is its space, for the caller to take out of the registry
/// once `IPC_TABLES` is released, when the process has ended with nobody left. Idempotent: a thread
/// leaves once.
///
/// A thread that has left names its own table again, which its join emptied. The process no longer
/// counts it, so a region being destroyed may free the process's page while the thread is still in
/// the thread table, where every revocation sweep reads the table it names. Caller holds
/// `IPC_TABLES`, and no core is running `tid`. That is not the same as a clear `on_cpu`: a finished
/// thread its core has switched away from keeps the flag until it is reaped.
pub(super) fn leave(sched: &mut IpcTables, tid: ThreadId) -> Option<u64> {
    let ptr = sched.threads.pointer(tid)?;
    let pid = sched.threads.get_mut(tid)?.process.take()?;
    // SAFETY: a thread-table entry's page pointer, whose page outlives the entry, under
    // `IPC_TABLES`; one field write. No core is running `tid`, so no core's
    // `CURRENT_CAPABILITIES` still holds the pointer this replaces: `set_current` put the
    // successor's there before the switch away from `tid`.
    unsafe {
        (*ptr).capability_table = crate::thread::own_capability_table_of(ptr);
    }
    let process = process_of(sched, pid)?;
    process.members = process.members.saturating_sub(1);
    if process.members == 0 {
        process.ended = true;
    }
    release(process)
}

/// The space to release, once: when the process has ended and no member is left.
fn release(process: &mut ProcessPage) -> Option<u64> {
    if process.ended && process.members == 0 {
        process.space.take().map(|_| process.space_name)
    } else {
        None
    }
}

/// Free a finished thread that no core stands on: its stack, its thread page, and its space or its
/// share of its process's. Takes the held `guard` and releases it before any `Drop`.
pub(super) fn reap_corpse(guard: super::InterProcessCommunicationTablesGuard<'_>, prev: ThreadId) {
    reap_corpse_around(guard, prev, || ());
}

/// [`reap_corpse`], calling `between` after `prev` has left its process and `IPC_TABLES` has been
/// released, and before `prev` leaves the thread table: where a test stages another core's work.
/// A coverage dump thread borrows its program's space and leaves the registry entry alone.
fn reap_corpse_around(
    mut guard: super::InterProcessCommunicationTablesGuard<'_>,
    prev: ThreadId,
    between: impl FnOnce(),
) {
    let Some(sched) = guard.as_mut() else {
        return;
    };
    let (space, stack, page) = match sched.threads.get_mut(prev) {
        Some(t) => {
            t.being_reaped = true;
            (t.space.take(), t.stack.take(), t.thread_page.take())
        }
        None => return,
    };
    // A member of a process does not hold its space; the process gives it up with its last member.
    let space = if sched.threads.get(prev).is_some_and(|t| t.process.is_some()) {
        leave(sched, prev)
    } else {
        space.map(|bound| bound.name())
    };
    #[cfg(feature = "coverage")]
    let space = space.filter(|_| {
        sched
            .threads
            .get(prev)
            .is_none_or(|t| t.releases_space_on_reap)
    });
    drop(guard);
    between();

    #[cfg(feature = "lock_wait")]
    let t0 = crate::arch::timer::now();
    drop(stack);
    #[cfg(feature = "lock_wait")]
    crate::lock_wait::stack_freed(crate::arch::timer::now() - t0);
    // The thread kept a copy; the registry owns the space (§249 (a running address space stays
    // nameable)). `None` means the region sweep took it first. Taken and dropped as two statements
    // so the registry's lock is released before the `Drop`, which takes the revocation, region and
    // ASID locks.
    if let Some((name, slot)) = page {
        crate::user::give_back_thread_page(name, slot); // milestone 812: the slot is free again
    }
    if let Some(name) = space {
        let space = crate::user::take_user_address_space(name);
        drop(space);
    }

    let mut guard = IPC_TABLES.lock();
    if let Some(sched) = guard.as_mut() {
        #[cfg(feature = "lock_wait")]
        let t0 = crate::arch::timer::now();
        sched.threads.remove(prev);
        #[cfg(feature = "lock_wait")]
        crate::lock_wait::reaped(crate::arch::timer::now() - t0);
    }
}

/// **Reap the members `end` finished where they were blocked** (milestone 812). A member that ends
/// itself is reaped at its own switch-out; one finished in place is never switched again, so this
/// frees it instead: it runs after the departing member's reap and after `DESTROY`. Without it a
/// `std` program whose idle workers sleep on an address wait at `exit` keeps its space until its region is
/// destroyed. A supervised member is `Dead`, not `Finished`, and waits for its supervisor's `REAP`.
///
/// It waits for nothing. A member still switching out when the end came is killed, and finishes
/// itself once its switch-out is done (`switch::finish_switch`), as FreeBSD's and OpenBSD's
/// `exit1` leave a thread to check the exit flag at the point where it parks. One walk of the
/// thread table ([`members_from`]): a member the walk has passed cannot become a corpse it should
/// have taken, since an ended process gains no member and a member that dies after the walk
/// reaps itself at its own switch-out.
///
/// # BUGS
/// - Each member killed while it could still run sweeps its process once more, at its own
///   switch-out, so a process ended with `k` members on their cores costs `k + 1` walks of the
///   thread table in all, each under a hold of `IPC_TABLES` of its own. A list of each process's
///   members, walked instead of the table, would make each sweep cost its members alone.
pub(super) fn reap_corpses(pid: ProcessId) {
    let mut cursor = 0;
    loop {
        let mut guard = IPC_TABLES.lock();
        let Some(sched) = guard.as_mut() else {
            return;
        };
        // A live process has no corpse to reap, and one with no member left has nothing.
        if !process_of(sched, pid).is_some_and(|p| p.ended && p.members > 0) {
            return;
        }
        // `true` for a corpse; `false` for a member killed on its way into a block and parked
        // since (finished first, then reaped).
        let next = members_from(&sched.threads, cursor, |t| {
            let off_core = t.process == Some(pid) && !t.being_reaped && !t.handshake.on_cpu;
            if !off_core {
                None
            } else if t.handshake.state == State::Finished {
                Some(true)
            } else if t.killed && t.handshake.state == State::Blocked && !t.handshake.wake_pending {
                Some(false)
            } else {
                None
            }
        });
        let Some((slot, tid, corpse)) = next else {
            return;
        };
        cursor = slot + 1;
        if !corpse {
            finish_blocked_resident(sched, tid);
            strand_callers_left_by(sched, tid);
            report_if_supervised(sched, tid);
        }
        if sched
            .threads
            .get(tid)
            .is_some_and(|t| t.handshake.state == State::Finished)
        {
            reap_corpse(guard, tid);
        }
    }
}

/// **`Process::DESTROY`**: the supervisor's kill (§269 fork 5). Ends the process and every member,
/// and releases the space at once if no member remains. A caller that is itself a member ends with
/// it, by `exit`. `Gone` if the name no longer resolves.
pub fn destroy(pid: ProcessId) -> Result<(), moho_abi::Error> {
    let current = super::current_thread_id();
    let member = {
        let guard = IPC_TABLES.lock();
        let sched = guard.as_ref().ok_or(moho_abi::Error::Gone)?;
        process_of(sched, pid).ok_or(moho_abi::Error::Gone)?;
        sched
            .threads
            .get(current)
            .is_some_and(|t| t.process == Some(pid))
    };
    if member {
        super::exit();
    }
    {
        let mut guard = IPC_TABLES.lock();
        let sched = guard.as_mut().ok_or(moho_abi::Error::Gone)?;
        end(
            sched,
            pid,
            crate::cpu::NO_TID,
            [moho_abi::fault::EVENT_EXIT, 0, 0],
        );
    }
    reap_corpses(pid);
    let released = {
        let mut guard = IPC_TABLES.lock();
        let sched = guard.as_mut().ok_or(moho_abi::Error::Gone)?;
        process_of(sched, pid).and_then(release)
    };
    if let Some(name) = released {
        drop(crate::user::take_user_address_space(name));
    }
    Ok(())
}

/// **Tear down every process whose page lies in `[base, end)`**, a region being destroyed. Each is
/// ended; an embryo member is detached (its own table and no space again, so it can neither start
/// into a page that is gone nor reach it); a member elsewhere left parked and killed is finished. A
/// corpse elsewhere is left for [`detach_corpses_outside`]; a member that can still run refuses this
/// pass, ended and killed ([`member_outside`]), and the owner's retry finds it gone. A process with no
/// member left loses its name, and its space falls to the registry sweep that follows
/// ([`forget_empty`] does the forgetting, once this region's own threads are gone). Caller holds
/// `IPC_TABLES`.
pub(super) fn reap_region(
    sched: &mut IpcTables,
    base: PhysicalMemoryAddress,
    end_: PhysicalMemoryAddress,
) {
    // End each one still live, in one pass of the registry. Its members are ended below.
    for (pid, entry) in sched.processes.iter() {
        if (base..end_).contains(&PhysicalMemoryAddress::new(entry.address()))
            && let Some(process) = process_of(sched, pid.to_bits())
        {
            let _ = mark_ended(process, [moho_abi::fault::EVENT_EXIT, 0, 0]);
        }
    }
    // Then every member of every one of them, in one pass of the thread table: a parked member is
    // finished where it waits (one elsewhere whose process ended while it was on its way into a
    // block included: nothing is left to wake it), one that can still run is killed, and an embryo
    // is detached (its own table and no space again, so it can neither start into a page that is
    // gone nor reach it). A pending wake is left to its waker, whose thread then spends the kill.
    end_members(sched, crate::cpu::NO_TID, true, |processes, t| {
        member_of_doomed(processes, t, base, end_)
    });
}

/// The process registry, [`IpcTables::processes`].
type ProcessTable = generational_table::Table<ProcessPageAddress, MAXIMUM_PROCESSES>;

/// Is `t` a member of a process whose page is in `[base, end)`?
fn member_of_doomed(
    processes: &ProcessTable,
    t: &Thread,
    base: PhysicalMemoryAddress,
    end_: PhysicalMemoryAddress,
) -> bool {
    t.process
        .and_then(|pid| processes.get(process_entry(pid)))
        .is_some_and(|entry| (base..end_).contains(&PhysicalMemoryAddress::new(entry.address())))
}

/// [`member_of_doomed`], for a thread whose own page is outside `[base, end)`.
fn elsewhere(
    processes: &ProcessTable,
    t: &Thread,
    base: PhysicalMemoryAddress,
    end_: PhysicalMemoryAddress,
) -> bool {
    !(base..end_).contains(&crate::arch::mmu::virt_to_phys(VirtualCpuAddress::new(
        t as *const Thread as u64,
    ))) && member_of_doomed(processes, t, base, end_)
}

/// Can `t` never run again, with no core standing on it and no reaper holding it?
fn is_detachable_corpse(t: &Thread) -> bool {
    matches!(t.handshake.state, State::Dead | State::Finished)
        && !t.handshake.on_cpu
        && !t.being_reaped
}

/// Take `tid`, which no core stands on, out of its process, with its own capability table and no
/// space. `false` if it is not there. Caller holds `IPC_TABLES`.
fn detach(sched: &mut IpcTables, tid: ThreadId) -> bool {
    let Some(ptr) = sched.threads.pointer(tid) else {
        return false;
    };
    // SAFETY: a live thread's page pointer under IPC_TABLES, and no core stands on the thread; one
    // field write.
    unsafe {
        (*ptr).space = None;
    }
    let _ = leave(sched, tid);
    true
}

/// **Detach the corpses outside `[base, end)` from the processes inside it**, the last thing a pass
/// does before it removes anything. An outside corpse must not hold the region: it waits for its own
/// region's reclaim, and two regions could hold each other's. Until a pass is sure to succeed it
/// stays a member, so [`reap_corpses`] still frees it early. Caller holds `IPC_TABLES` and has had
/// [`member_outside`] refuse nothing.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/reap-refusal-keeps-the-corpse.
#[cold]
#[inline(never)]
pub(super) fn detach_corpses_outside(
    sched: &mut IpcTables,
    base: PhysicalMemoryAddress,
    end_: PhysicalMemoryAddress,
) {
    loop {
        let processes = &sched.processes;
        let corpse = sched
            .threads
            .iter_mut()
            .find(|t| is_detachable_corpse(t) && elsewhere(processes, t, base, end_))
            .map(|t| t.id);
        let Some(tid) = corpse else { break };
        if !detach(sched, tid) {
            break;
        }
    }
}

/// A thread outside `[base, end)` that is still a member of a process whose page is inside it and
/// is not a corpse [`detach_corpses_outside`] takes. It is killed, and either runs on until it
/// spends the kill, stands on its own kernel stack, or is being reaped. Caller holds `IPC_TABLES`.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/reap-refusal-keeps-the-corpse.
#[cold]
#[inline(never)]
pub(super) fn member_outside(
    sched: &mut IpcTables,
    base: PhysicalMemoryAddress,
    end_: PhysicalMemoryAddress,
) -> Option<&Thread> {
    let processes = &sched.processes;
    sched
        .threads
        .iter_mut()
        .find(|t| !is_detachable_corpse(t) && elsewhere(processes, t, base, end_))
        .map(|t| &*t)
}

/// **Forget every process in `[base, end)` that nobody is a member of any more**: the last step of
/// a region's teardown, after its own threads have been removed (each leaving its process). `Err` if
/// one still has a member, which [`member_outside`] refuses before anything is removed. Caller
/// holds `IPC_TABLES`.
pub(super) fn forget_empty(
    sched: &mut IpcTables,
    base: PhysicalMemoryAddress,
    end_: PhysicalMemoryAddress,
) -> Result<(), ()> {
    let doomed = |phys: PhysicalMemoryAddress| base <= phys && phys < end_;
    loop {
        let empty = sched.processes.iter().find_map(|(pid, entry)| {
            (doomed(PhysicalMemoryAddress::new(entry.address()))
                && process_of(sched, pid.to_bits()).is_some_and(|p| p.members == 0))
            .then_some(pid)
        });
        let Some(pid) = empty else { break };
        sched.processes.remove(pid);
    }
    if sched
        .processes
        .iter()
        .any(|(_, entry)| doomed(PhysicalMemoryAddress::new(entry.address())))
    {
        Err(())
    } else {
        Ok(())
    }
}

/// **Can the holder of a space still run in it?** The region sweep's question, for either kind of
/// holder: a thread as `with_binders` answers it, and a process that is `Gone` once its name is
/// dead or it has ended with no member, and `CanRun` otherwise. One hold of `IPC_TABLES`, under the
/// registry's lock (61 above 60).
pub fn with_holders<R>(f: impl FnOnce(&dyn Fn(Holder) -> Binder) -> R) -> R {
    let guard = IPC_TABLES.lock();
    let Some(sched) = guard.as_ref() else {
        return f(&|_| Binder::CanRun);
    };
    f(&|holder| match holder {
        Holder::Thread(tid) => super::binder_of(sched, tid),
        Holder::Process(pid) => match process_of(sched, pid) {
            None => Binder::Gone,
            Some(p) if p.ended && p.members == 0 => Binder::Gone,
            Some(_) => Binder::CanRun,
        },
    })
}

/// Take `pid`'s token-free bookkeeping for a test: `(members, ended)`.
#[cfg(feature = "system_tests")]
pub fn process_state(pid: ProcessId) -> Option<(u32, bool)> {
    let guard = IPC_TABLES.lock();
    let sched = guard.as_ref()?;
    process_of(sched, pid).map(|p| (p.members, p.ended))
}

/// **How many threads `pid` has ever started**, for a test: [`ProcessPage::started`]. Readable
/// after the process has ended and every member has left, until its region is reclaimed.
///
/// Name: provisional, lane milestone/121-rg-threads (#2016), 2026-10-12 (UTC).
/// The pull request records no other name considered.
#[cfg(feature = "system_tests")]
pub fn process_threads_started(pid: ProcessId) -> Option<u32> {
    let guard = IPC_TABLES.lock();
    let sched = guard.as_ref()?;
    process_of(sched, pid).map(|p| p.started)
}

/// **Is every member of `pid` blocked and off its core?** For a test that must end a process while
/// its threads sleep. False for a name that no longer resolves and for a process with no member.
///
/// Name: provisional, lane/weekly-sweep-2026-11-30 (#4403), 2026-12-02 (UTC).
#[cfg(feature = "system_tests")]
pub fn is_process_asleep(pid: ProcessId) -> bool {
    let mut guard = IPC_TABLES.lock();
    let Some(sched) = guard.as_mut() else {
        return false;
    };
    let members = process_of(sched, pid).map_or(0, |p| p.members);
    let asleep = sched
        .threads
        .iter_mut()
        .filter(|t| t.process == Some(pid) && t.handshake.state == State::Blocked)
        .filter(|t| !t.handshake.on_cpu && !t.handshake.wake_pending)
        .count();
    members != 0 && asleep == members as usize
}

/// **Strand a member for a test**: `pid` ended and `tid` killed while `tid` stays parked, which is
/// what a member mid-way into blocking when its process ended looks like once its switch-out is
/// done. The race cannot be staged on demand; this stages its outcome, with an exit as the end.
#[cfg(feature = "system_tests")]
pub fn strand_member(pid: ProcessId, tid: ThreadId) {
    let mut guard = IPC_TABLES.lock();
    let Some(sched) = guard.as_mut() else {
        return;
    };
    if let Some(process) = process_of(sched, pid) {
        process.ended = true;
        process.ended_by = [moho_abi::fault::EVENT_EXIT, 0, 0];
    }
    if let Some(t) = sched.threads.get_mut(tid) {
        t.killed = true;
    }
}

/// **Stage a member still switching out into a block when its process ended**: [`strand_member`],
/// with `tid`'s `on_cpu` set again, as it is from the moment `schedule` lets the lock go until the
/// next thread's `finish_switch`. `tid` must be parked; [`super::finish_switch_out_now`] ends the
/// staged switch-out.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/process-teardown-no-straggler.
#[cfg(feature = "system_tests")]
pub fn strand_member_mid_switch(pid: ProcessId, tid: ThreadId) {
    strand_member(pid, tid);
    let mut guard = IPC_TABLES.lock();
    if let Some(t) = guard.as_mut().and_then(|sched| sched.threads.get_mut(tid)) {
        t.handshake.on_cpu = true;
    }
}

/// [`reap_corpses`], for a test.
#[cfg(feature = "system_tests")]
pub fn reap_corpses_now(pid: ProcessId) {
    reap_corpses(pid);
}

/// **Finish a member [`strand_member`] stranded and reap it**, calling `between` at the point
/// [`reap_corpse_around`] names, for a test. The member was parked, or on its way to it: an address
/// wait lists it before its switch-out, so this yields until it is off its core, as
/// [`super::take_delivered_death`] does.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/departed-member-names-its-own-table.
/// The pull request records no other name considered.
#[cfg(feature = "system_tests")]
pub fn reap_stranded_member_around(tid: ThreadId, between: impl FnOnce()) {
    loop {
        let mut guard = IPC_TABLES.lock();
        let Some(sched) = guard.as_mut() else {
            return;
        };
        let Some(t) = sched.threads.get(tid) else {
            return;
        };
        if t.handshake.on_cpu || t.handshake.wake_pending {
            drop(guard);
            super::yield_now();
            continue;
        }
        finish_blocked_resident(sched, tid);
        reap_corpse_around(guard, tid, between);
        return;
    }
}

/// **Does `tid` name the capability table in its own page**, rather than a process's? For a test;
/// `None` once `tid` has left the thread table.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/departed-member-names-its-own-table.
/// The pull request records no other name considered.
#[cfg(feature = "system_tests")]
pub fn names_its_own_table(tid: ThreadId) -> Option<bool> {
    let guard = IPC_TABLES.lock();
    let ptr = guard.as_ref()?.threads.pointer(tid)?;
    // SAFETY: a thread-table entry's page pointer under `IPC_TABLES`; one field read.
    Some(unsafe { (*ptr).capability_table == crate::thread::own_capability_table_of(ptr) })
}
