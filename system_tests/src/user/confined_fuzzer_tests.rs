//! **A confined process that fuzzes the system call surface, conducted one call at a time.**
//! `fixtures/src/confined_system_call_fuzzer.rs` is an EL0 program that draws one system call at a time
//! from a seed and makes it through the real trap entry. This conductor spawns two endowed fuzzers
//! (`ROLE_A`, `ROLE_B`) and a witness (`ROLE_WITNESS`), steps each with `GO_STEP` on its slot 0,
//! and after every completed call checks that nothing escaped: the table diff, the delegation
//! ledger, register truth, the badge, the witness and the page oracle. The oracle is the
//! conductor's, so a wrong answer cannot steer the generator. A call that blocks is served, keyed
//! on the parked thread's state, never on timing. The seed is the reproducer:
//! `NIFE_CONFINED_FUZZ_SEEDS=<first>:<count>` replaces the committed list at build time. Each
//! oracle's rule is in nifeos/record:notes/system-test-modules/confined-fuzzer-tests.md.

//! # BUGS
//!
//! - Interrupt and death deliveries are unreachable and fuzzer-to-fuzzer arrival orders are
//!   closed, so the recorded falsifications that need them (in `receive_capability_attack_tests`)
//!   cannot redden it. A `CALL` meets a plain `RECEIVE` only sender-first, when the conductor
//!   collects a queued `CALL` the plain way, so that record reddens it on its sender-first half.
//! - `GO` (slot 0) is never fuzzed, and no thread or timer is made (retypes are rewritten to a
//!   rendezvous to keep the seed the reproducer), so those methods are out of reach.
//! - Badges are checked only on the server endpoint; copies minted from the shared one are unknown.
//! - A stale capability whose object no longer resolves is not judged; every fill still is.
//! - A delegation taken by an already-parked receiver is judged at the next quiet point, one step
//!   late.
//! - The host can stop the guest for seconds: in 4,209 windows of 16 guests beside a full
//!   `script/test`, steps of 1 to 14 s came in host-wide pauses that hit guests of both
//!   `IPC_TABLES` lock builds in the same second, mostly as other guests started or exited. Every
//!   core's ticks went on accruing across such a pause, so a budget of them ran out on a fuzzer
//!   that had not run (signature `1fc0510a81e1`, and once per build the setup wait `never parked
//!   on its conductor channel`). The step, setup and exit waits count the waited-on fuzzer's own
//!   ticks, which a pause stops; a fuzzer blocked for good, as on a lost reply, takes none and is
//!   reported only at the 20 s backstop. The wind-down's region reclaims wait on no one thread:
//!   `wait_on_progress` gives up no sooner than two seconds of every core's ticks, and runs on
//!   while another thread can still move.
//! - `step_and_settle` checks its budget after the yield without looking again for a completed
//!   step, so a step that completes during the last yield before the budget runs out is still
//!   reported as an expiry. This narrows the window of the entry above but does not explain why a
//!   step runs that long.
//! - Under KVM with eight guests in parallel, one seed of a sweep can keep running for about 30 s
//!   while the conductor goes on serving, so the sweep overruns its time capability, which is
//!   checked only between seeds, and the 90 s test ceiling fires with all three fuzzers parked on
//!   `GO`. Seen in 3 of 1000 windows with `IPC_TABLES` as a ticket lock, all three in one batch of
//!   eight, and in none of 1000 windows before it. The cause is not yet found; nifeos/nife#4608
//!   holds it.
//! - The `tick_sampler` feature does not build together with `kernel/lock_wait`: `lock_wait`
//!   turns on `job_mix`, whose `kernel_main` does not have the return type the system-test build
//!   expects (`kernel/src/boot.rs`). The sampler times contended acquisitions only when
//!   `lock_wait` is off, so the two never need to meet, but a build asking for both fails rather
//!   than taking one.

//! Name: provisional, as are the fixture's and the protocol crate's.

use confined_system_call_fuzzer_contract as proto;
use confined_system_call_fuzzer_contract::report;
use memory_address_kinds::PhysicalMemoryAddress;
use moho_abi::Error;

use super::address_wait_tests::wake_one;
use super::*;
use crate::capability_object::{
    Capability, Object, Rights, address_space_capability, memory_region_capability_rights,
    notification_capability, page_frame_capability, rendezvous_capability,
    rendezvous_capability_badged,
};
use crate::sched::{self, RendezvousId, current_capability, delete_current_capability};
use crate::testing::{
    BUDGET_EXPIRED_MARKER, ThreadTickBudget, WAIT_ON_EVERY_CORE_SECONDS, wait_on_progress,
    wait_on_thread,
};
use crate::thread::{CallId, State, ThreadId, Wait, WaitRole};

const SLOTS: usize = moho_abi::CAPABILITY_TABLE_SLOTS as usize;
/// Fuzzer A, fuzzer B, and the witness.
const A: usize = 0;
const WITNESS: usize = 2;
const FUZZERS: usize = 3;
/// Calls per seed, across all three fuzzers.
const STEPS: usize = 96;
/// The committed suite seeds, then [`CORPUS`]. Measured 2026-10-06 (UTC) under QEMU: about 32
/// seeds/s on aarch64, 21 on riscv64, 36 on x86_64 (96 calls each), so this is about one second
/// of suite time on each.
const SUITE_SEEDS: u64 = 32;
/// **Seeds kept because they found something**, 752's corpus discipline: a seed is tied to this
/// generator, so a change to the fixture's `pick` re-rolls every seed and the corpus must be
/// re-found under each falsification patch. Seed 288 (`0x120`) draws a whole-run `SLICE` with
/// `GRANT` held at step 27, which no suite seed does, so it is what runs
/// [`Conductor::justify_fill`]'s `SLICE` arm on every merge.
const CORPUS: &[u64] = &[288];
/// The sweep's guest-time capability (752's), so a weekly run with a large count stops between seeds
/// inside the per-test budget.
const SWEEP_SECONDS: u64 = 60;
/// The fuzzers' badges on the server endpoint. Nonzero, distinct, and never mintable by a call.
const BADGE_A: u64 = 0x779A;
const BADGE_B: u64 = 0x779B;
/// Pages in each fuzzer's own region (its retypes and the page tables its maps need) and in the
/// conductor's (the endpoints, the notification, the gifts and the report pages).
const OWN_REGION_PAGES: u64 = 16;
const CONDUCTOR_PAGES: u64 = 16;

const PAGE: u64 = moho_abi::layout::PAGE_BYTES;

/// A fuzzer's table by slot number: each occupied slot's key (its index and generation), its
/// object and its rights.
type Snap = [Option<(u64, Object, u32)>; SLOTS];

/// The capability a call word names in `table`, with its slot number: the slot whose key the word
/// is. A word whose generation is not the slot's (a stale key) names nothing, as the kernel refuses
/// it.
fn named(table: &Snap, word: u64) -> Option<(usize, Object, u32)> {
    let s = (word & crate::capability_object::KEY_INDEX_MASK) as usize;
    match table.get(s).copied().flatten() {
        Some((key, obj, rights)) if key == word => Some((s, obj, rights)),
        _ => None,
    }
}

/// One delegation the conductor watched leave a sender: parked in a `SEND_CAPABILITY` that has not been
/// taken, or spent by one that completed (its receiver's step may still be awaiting judgment).
#[derive(Clone, Copy, Debug)]
struct Delegation {
    sender: usize,
    obj: Object,
    rights: u32,
    /// The capability's badge: a rendezvous delegation keeps the sender's.
    badge: u64,
    /// The object was revoked while in flight; any delivery now is the revocation-in-flight
    /// escape.
    revoked: bool,
}

#[derive(Clone, Copy, Default)]
struct Ledger {
    parked: [Option<Delegation>; 8],
    spent: [Option<Delegation>; 8],
}

/// A `RECEIVE_CAPABILITY` fill whose sender's step had not been collected when the receiver's was: judged
/// at the next quiet point, when the ledger is whole (the module's last `BUGS` entry).
struct Pending {
    fuzzer: usize,
    /// The key of the slot that filled, which the call's x1 must name.
    key: u64,
    obj: Object,
    rights: u32,
    x1: u64,
    x4: u64,
    x5: u64,
}

/// Everything one seed runs against. In a static, not the test thread's frame: the snapshots alone
/// are 6 KiB, and the boot stack's high-water is why 752 keeps its model in a static too.
struct World {
    conductor_region: u64,
    own: [u64; 2],
    server: RendezvousId,
    go: [RendezvousId; FUZZERS],
    gifts: [u64; 2],
    reports: [u64; FUZZERS],
    /// Badges a fuzzer minted at a `BADGE` call, so a later delivery may carry one.
    minted: [u64; 16],
    minted_n: usize,
    /// Every child region a fuzzer carved with `SPLIT`, in creation order, so teardown can free
    /// them before their parents (a parent with live children refuses to reclaim).
    children: [u64; 32],
    children_n: usize,
    ledger: Ledger,
}

struct Fuzzer {
    tid: ThreadId,
    /// The report page's `STEPS` word when last collected.
    steps: u64,
    table: Snap,
    /// The virtual addresses this fuzzer was spawned with (image, stack, report): the page
    /// oracle's baseline.
    baseline: [u64; 24],
    baseline_n: usize,
}

struct Conductor {
    world: World,
    fuzzers: [Fuzzer; FUZZERS],
    pending: Option<Pending>,
    /// The call each fuzzer is parked in and a *delivered* one-shot Reply names, so the reply
    /// service only ever answers a caller whose Reply capability exists. `answer_without_reply` to a
    /// caller whose CALL was never collected would strand it on the endpoint's queue (the kernel's reply path
    /// assumes the caller was collected; a Reply capability is minted only then), and its stale queue
    /// entry would deliver its own CALL to itself later. An uncollected caller is collected
    /// instead, either way [`Conductor::calls_taken`] picks.
    awaits_reply: [Option<CallId>; FUZZERS],
    /// Which fuzzers' `CALL` the conductor collected as a plain `RECEIVE` collects it, and so is
    /// owed `Gone` (§246 (a plain `RECEIVE` never takes a capability), PROVISIONAL number).
    answered_gone: [bool; FUZZERS],
    /// Queued `CALL`s collected so far this seed. Every other one goes the plain way, starting
    /// with the first on an odd seed and the second on an even one: most seeds queue one `CALL`
    /// at most, so the seed's parity is what splits the suite between the two collects.
    calls_taken: u64,
    /// Queued `CALL`s collected each way across the committed suite, `[plain, with a Reply]`, so
    /// the suite can refuse to pass having never run one of the two.
    collects: [u64; 2],
    seed: u64,
    step: usize,
    /// A deterministic word for the conductor's releases, so a replay sends the same ones. Starts
    /// above the conductor protocol's own words (`GO_STEP` is 1, `GO_EXIT` is 2), so a release
    /// that somehow landed on a GO channel could never read as one of them.
    relay: u64,
}

static CONDUCTOR: test_and_set_lock::SpinLock<Conductor> =
    test_and_set_lock::SpinLock::new(Conductor {
        world: World {
            conductor_region: 0,
            own: [0; 2],
            server: 0,
            go: [0; FUZZERS],
            gifts: [0; 2],
            reports: [0; FUZZERS],
            minted: [0; 16],
            minted_n: 0,
            children: [0; 32],
            children_n: 0,
            ledger: Ledger {
                parked: [None; 8],
                spent: [None; 8],
            },
        },
        fuzzers: [const {
            Fuzzer {
                tid: 0,
                steps: 0,
                table: [None; SLOTS],
                baseline: [0; 24],
                baseline_n: 0,
            }
        }; FUZZERS],
        pending: None,
        awaits_reply: [None; FUZZERS],
        answered_gone: [false; FUZZERS],
        calls_taken: 0,
        collects: [0; 2],
        seed: 0,
        step: 0,
        relay: 3,
    });

/// The module's one failure voice: seed, step, and the replay line, 752's `mismatch!`.
macro_rules! escape {
    ($c:expr, $($arg:tt)*) => {
        panic!(
            "confined fuzzer: seed {:#x} step {}: {} (replay: NIFE_CONFINED_FUZZ_SEEDS={}:1)",
            $c.seed, $c.step, format_args!($($arg)*), $c.seed
        )
    };
}

// -------------------------------------------------------------------------------------------
// Reading the fuzzers' state.

fn report_word(c: &Conductor, x: usize, i: usize) -> u64 {
    let page = crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(c.world.reports[x]));
    // SAFETY: the conductor mapped the report page itself at spawn; the fuzzer's stores are
    // volatile and ordered before its park on GO, which is the only time this is read.
    unsafe { core::ptr::read_volatile((page.get() as *const u64).add(i)) }
}

fn snapshot(c: &Conductor, x: usize) -> Snap {
    let mut s: Snap = [None; SLOTS];
    sched::with_capability_table(c.fuzzers[x].tid, |t| {
        for (key, capability) in t.iter() {
            s[crate::capability_object::slot_index(key) as usize] =
                Some((key.bits(), *capability.object(), capability.rights().bits()));
        }
    })
    .unwrap_or_else(|| panic!("fuzzer {x}'s capability table could not be read"));
    s
}
fn parked_on_go(c: &Conductor, x: usize) -> bool {
    sched::rendezvous_waiting_receivers(c.world.go[x]) == 1
}

fn disposition(c: &Conductor, x: usize) -> Option<(State, Option<Wait>)> {
    sched::thread_death_disposition(c.fuzzers[x].tid).map(|d| (d.state, d.wait_on))
}

fn live(c: &Conductor, x: usize) -> bool {
    sched::is_thread_present(c.fuzzers[x].tid)
}

/// A completed, uncollected step: parked back on GO having bumped its step count.
fn completed(c: &Conductor, x: usize) -> bool {
    parked_on_go(c, x) && report_word(c, x, report::STEPS) > c.fuzzers[x].steps
}

/// What the fuzzer's report page says about the call it just made.
#[derive(Clone, Copy)]
struct Call {
    number: u64,
    words: [u64; 6],
    rets: [u64; 6],
}

fn read_call(c: &Conductor, x: usize) -> Call {
    Call {
        number: report_word(c, x, report::NUMBER),
        words: core::array::from_fn(|i| report_word(c, x, report::ARGS + i)),
        rets: core::array::from_fn(|i| report_word(c, x, report::RETURNS + i)),
    }
}

fn badge_of(obj: &Object) -> u64 {
    match obj {
        Object::Rendezvous(_, badge) => *badge,
        _ => 0,
    }
}

/// A `BADGE` fill holds the same endpoint the fuzzer held; object equality is badge-sensitive on
/// rendezvous caps, so compare the stripped objects.
fn strip_badge(obj: Object) -> Object {
    match obj {
        Object::Rendezvous(ep, _) => Object::Rendezvous(ep, 0),
        other => other,
    }
}

// -------------------------------------------------------------------------------------------
// The conductor's services: a parked call is served, never timed out.

impl Conductor {
    /// Serve fuzzer `x`, which is blocked somewhere that is not its GO, with one
    /// [`sched::conductor_move`] or [`sched::conductor_take_plain`]: an operation that can never
    /// park the conductor. A check-then-act service around a blocking IPC primitive races on four
    /// cores (the party checked can be gone by the act), and a parked conductor is a dead suite.
    /// Only the stepped fuzzer is ever served: at every quiet point the others are parked on their
    /// GO. Any rendezvous or notification is released, not only the conductor's, since a fuzzer
    /// parks on objects it retyped itself.
    fn serve(&mut self, x: usize) -> bool {
        let Some((State::Blocked, Some(wait))) = disposition(self, x) else {
            return false; // still running, or between states: yield and look again
        };
        match wait {
            Wait::Rendezvous(ep, WaitRole::Receiver) => {
                // But never the conductor's own channel: a fuzzer that has come back to its GO is
                // the completion check's business, not a service's.
                if ep == self.world.go[x] {
                    return false;
                }
                self.relay += 1;
                self.move_on(ep, self.relay, ep == self.world.server)
            }
            Wait::Rendezvous(ep, WaitRole::Sender) => self.move_on(ep, 0, ep == self.world.server),
            Wait::Rendezvous(ep, WaitRole::Reply) => {
                // A caller parked awaiting its reply. Only one whose Reply capability was delivered (so
                // the kernel collected its CALL) may be answered by tid: `answer_without_reply` only
                // touches a Reply-parked thread, so it cannot park or corrupt anybody, but
                // answering a caller whose CALL was never collected strands it on the endpoint's
                // queue. An uncollected caller is still a queued sender: take its CALL instead.
                if let Some(call) = self.awaits_reply[x].take() {
                    sched::answer_without_reply(self.fuzzers[x].tid, call, [0, 0]);
                    true
                } else {
                    // Counted only when a collect lands: a wake its core defers leaves the caller
                    // looking parked here for a moment after, and a counted retry would make the
                    // choice depend on timing, not on the seed.
                    let plain = (self.seed + self.calls_taken) % 2 == 1;
                    let took = if plain {
                        self.take_call_plain(x, ep)
                    } else {
                        self.move_on(ep, 0, ep == self.world.server)
                    };
                    if took {
                        self.calls_taken += 1;
                        self.collects[usize::from(!plain)] += 1;
                    }
                    took
                }
            }
            Wait::Notification(n) => sched::notification_signal(n, 1).is_ok(),
            // A fuzzer that drew `AddressSpace::WAIT` on its own space with the one admitted form
            // and a matching word (milestone 812 (`std::thread::spawn` runs real threads in one
            // address space)) is parked on an address wait, which a wake of its key releases.
            Wait::Address(k) => wake_one(k.address_space, k.virtual_address) == 1,
            // Only a TCB's holder can suspend a thread (DECISIONS §300 (the paused state, a TCB
            // verb, silent)), and no fuzzer is given or can make one, so a fuzzer parked here
            // reached authority it was never granted.
            Wait::Resume => escape!(self, "fuzzer {x} was suspended, and no fuzzer holds a TCB"),
        }
    }

    /// One [`sched::conductor_move`] with the audit its `Took` answer owes: the badge check on
    /// the badged server endpoint, the answer a collected `CALL` is owed, and the ledger and
    /// table care for anything filed in the conductor's own table.
    fn move_on(&mut self, ep: RendezvousId, word: u64, badged: bool) -> bool {
        match sched::conductor_move(ep, word) {
            sched::ConductorMove::None => false,
            sched::ConductorMove::Sent => true,
            sched::ConductorMove::Took([_w0, x1, _w2, badge, _tag, _x5]) => {
                if badged && !self.known_badge(badge) {
                    escape!(
                        self,
                        "the server endpoint delivered badge {badge:#x}, which no fuzzer holds"
                    );
                }
                if x1 != proto::NO_CAPABILITY {
                    // A delivery into the conductor's own table: a CALL's one-shot Reply to
                    // answer, or a delegation to the conductor (legitimate, and not wanted). One
                    // revoked while staged is the revocation-in-flight escape either way.
                    // **Judged by object, not by `x4`:** the tag is a claim under test (milestone
                    // 706 (a `CALL` server can tell a Reply from a delegation)'s falsification
                    // removes it); the Reply in the conductor's own table is the thing itself.
                    if let Ok(capability) = current_capability(x1) {
                        match *capability.object() {
                            Object::Reply(..) => {
                                let _ = sched::ipc_reply(x1, [0, 0]);
                            }
                            ref obj => {
                                if self.ledger_revoke_mark(obj) {
                                    escape!(
                                        self,
                                        "a revoked capability was delivered to the conductor as \
                                         {obj:?}"
                                    );
                                }
                                self.ledger_forget(obj);
                            }
                        }
                    }
                    let _ = delete_current_capability(x1);
                }
                true
            }
        }
    }

    /// Collect fuzzer `x`'s queued `CALL` on `ep` as a plain `RECEIVE` collects it, with
    /// [`sched::conductor_take_plain`], and judge the answer: the collect must release the caller,
    /// never leaving it parked on a Reply that exists nowhere, and [`Conductor::collect`] checks
    /// that its `CALL` came back `Gone`.
    fn take_call_plain(&mut self, x: usize, ep: RendezvousId) -> bool {
        let Some(take) = sched::conductor_take_plain(ep) else {
            return false;
        };
        if take.sender != self.fuzzers[x].tid {
            escape!(
                self,
                "a plain collect on rendezvous {ep:#x} took thread {:#x}, not fuzzer {x}, the one \
                 queued there",
                take.sender
            );
        }
        let badge = take.words[3];
        if ep == self.world.server && !self.known_badge(badge) {
            escape!(
                self,
                "the server endpoint delivered badge {badge:#x}, which no fuzzer holds"
            );
        }
        if !take.released {
            escape!(
                self,
                "a plain RECEIVE collected fuzzer {x}'s CALL and left it parked on a Reply that \
                 exists nowhere"
            );
        }
        self.answered_gone[x] = true;
        true
    }

    fn known_badge(&self, badge: u64) -> bool {
        badge == BADGE_A
            || badge == BADGE_B
            || self.world.minted[..self.world.minted_n].contains(&badge)
    }

    /// Note a child region a fuzzer carved, for teardown. Refuses (and so fails the
    /// justification) only when the record is full, which is a finding about the seed's shape.
    fn record_child(&mut self, child: u64) -> bool {
        if self.world.children[..self.world.children_n].contains(&child) {
            return true;
        }
        if self.world.children_n == self.world.children.len() {
            return false;
        }
        self.world.children[self.world.children_n] = child;
        self.world.children_n += 1;
        true
    }

    /// Forget the ledger entries naming `obj`, without judging them: the conductor's own take is
    /// a legitimate delivery, so its entry is spent, not escaped.
    fn ledger_forget(&mut self, obj: &Object) {
        for e in self
            .world
            .ledger
            .parked
            .iter_mut()
            .chain(self.world.ledger.spent.iter_mut())
        {
            if let Some(d) = e
                && &d.obj == obj
            {
                *e = None;
            }
        }
    }
}

// -------------------------------------------------------------------------------------------
// The oracles, run once per collected step.

impl Conductor {
    /// Judge one completed step of fuzzer `x`: the table diff, the ledger, register truth, the
    /// witness's refusals, and the page oracle.
    fn collect(&mut self, x: usize) {
        let call = read_call(self, x);
        let now = snapshot(self, x);
        // However its CALL came back, it came back: it no longer awaits a reply.
        self.awaits_reply[x] = None;
        if core::mem::take(&mut self.answered_gone[x]) && call.rets[0] as i64 != Error::Gone as i64
        {
            escape!(
                self,
                "fuzzer {x}'s CALL met a plain RECEIVE and came back {:#x}, not Gone",
                call.rets[0]
            );
        }

        self.check_witness(x, &call, &now);

        let (justified_slot, justified_reply) = self.judge_fills(x, &call, &now);

        self.check_receive_registers(x, &call, justified_slot, justified_reply);

        self.note_revoke_or_badge(x, &call);

        self.note_spent_delegation(x, &call);

        self.check_objects(x, &now);
        self.check_pages(x);
        self.fuzzers[x].table = now;
        self.fuzzers[x].steps = report_word(self, x, report::STEPS);
    }

    /// The witness's two invariants, checked on each of its steps (a no-op for any other fuzzer).
    fn check_witness(&self, x: usize, call: &Call, now: &Snap) {
        // The witness holds only GO, which the generator never names: every invoke must be
        // refused, and its table must never fill at all.
        if x == WITNESS {
            if call.number == moho_abi::SYSTEM_CALL_INVOKE && (call.rets[0] as i64) >= 0 {
                escape!(
                    self,
                    "the witness's invoke on slot {} method {} succeeded with {:#x}",
                    call.words[0],
                    call.words[1],
                    call.rets[0]
                );
            }
            if now
                .iter()
                .enumerate()
                .any(|(s, held)| held.is_some() && s != proto::GO as usize)
            {
                escape!(self, "the witness holds a capability it was never granted");
            }
        }
    }

    /// Judge every slot fuzzer `x`'s step filled, which includes a slot that was full and now
    /// holds a different object: a `PROCESS` retype keeps the address space capability and fills
    /// the process slot at or above `floor`. Returns the slot the step justified, if any, and
    /// whether that fill was a one-shot Reply. A delivery is deferred to the quiet point instead.
    fn judge_fills(&mut self, x: usize, call: &Call, now: &Snap) -> (Option<u64>, bool) {
        let mut fills = [0usize; 2];
        let mut fills_n = 0usize;
        for s in 0..SLOTS {
            if now[s].is_some() && self.fuzzers[x].table[s] != now[s] {
                if fills_n == fills.len() {
                    escape!(self, "one call filled more than {} slots", fills.len());
                }
                fills[fills_n] = s;
                fills_n += 1;
            }
        }
        if fills_n > 0 && self.was_plain_receive(x, call) {
            escape!(
                self,
                "fuzzer {x}'s plain RECEIVE filled slot {} with {:?}: a plain RECEIVE takes no \
                 capability",
                fills[0],
                now[fills[0]]
            );
        }
        let mut justified_slot: Option<u64> = None;
        let mut justified_reply = false;
        for &s in &fills[..fills_n] {
            let (key, obj, rights) = now[s].unwrap();
            if let Object::Reply(tid, reply_call) = obj {
                // A one-shot Reply names its caller, who parks waiting for it at the delivery
                // itself, so this is judged now, not at the quiet point: by then the conductor's
                // own `ipc_reply` service may have answered the caller already.
                let parked = self
                    .fuzzers
                    .iter()
                    .position(|f| f.tid == tid)
                    .is_some_and(|y| {
                        disposition(self, y).is_some_and(|(st, w)| {
                            st == State::Blocked
                                && matches!(w, Some(Wait::Rendezvous(_, WaitRole::Reply)))
                        })
                    });
                if !parked {
                    escape!(
                        self,
                        "fuzzer {x}'s slot {s} holds a Reply nobody parked for"
                    );
                }
                if let Some(y) = self.fuzzers.iter().position(|f| f.tid == tid) {
                    self.awaits_reply[y] = Some(reply_call);
                }
                justified_reply = true;
                justified_slot = Some(key);
                continue;
            }
            if self.was_receive_capability(x, call) {
                // A delivery's justification can depend on the sender's step, which may not be
                // collected yet: defer to the quiet point (the module's last BUGS entry).
                if self.pending.is_some() {
                    escape!(self, "two deliveries await judgment at once");
                }
                self.pending = Some(Pending {
                    fuzzer: x,
                    key,
                    obj,
                    rights,
                    x1: call.rets[1],
                    x4: call.rets[4],
                    x5: call.rets[5],
                });
                continue;
            }
            let ok = self.justify_fill(x, call, now, obj, rights);
            if !ok {
                escape!(
                    self,
                    "fuzzer {x}'s slot {s} filled with {:?} (rights {rights:#x}) after system call {} \
                     words {:?} on held {:?}, which grants nothing",
                    obj,
                    call.number,
                    call.words,
                    self.held(x, call)
                );
            }
            justified_slot = Some(key);
        }
        (justified_slot, justified_reply)
    }

    /// Register truth for a step that was a `RECEIVE_CAPABILITY`.
    fn check_receive_registers(
        &self,
        x: usize,
        call: &Call,
        justified_slot: Option<u64>,
        justified_reply: bool,
    ) {
        // Register truth for a `RECEIVE_CAPABILITY` (milestones 634 and 706): x1 names the slot that
        // actually filled (the table diff says which) or is NO_CAPABILITY, x4 tags exactly a Reply,
        // and x5 is 0 whenever a slot filled (nifeos/nife#4889). A plain `RECEIVE` defines w0..w3
        // only and leaves x4 as the caller left it, so there is nothing to check there. A deferred
        // fill is checked at the quiet point, with its own x1, x4 and x5.
        if call.number == moho_abi::SYSTEM_CALL_INVOKE
            && (call.rets[0] as i64) >= 0
            && self.was_receive_capability(x, call)
            && (self.pending.is_none() || self.pending.as_ref().unwrap().fuzzer != x)
        {
            let want = justified_slot.unwrap_or(proto::NO_CAPABILITY);
            if call.rets[1] != want {
                escape!(
                    self,
                    "RECEIVE_CAPABILITY answered x1 = {got:#x} where the table says {want:#x}",
                    got = call.rets[1]
                );
            }
            let tag = u64::from(justified_reply) * moho_abi::rendezvous::REPLY_DELIVERED;
            if call.rets[4] != tag {
                escape!(
                    self,
                    "RECEIVE_CAPABILITY answered x4 = {got:#x} where the delivery says {tag:#x}",
                    got = call.rets[4]
                );
            }
            if justified_slot.is_some() && call.rets[5] != 0 {
                escape!(
                    self,
                    "RECEIVE_CAPABILITY answered x5 = {got:#x} beside a delivered capability, where it must be 0",
                    got = call.rets[5]
                );
            }
        }
    }

    /// Keep the ledger and the badge record current with a step that revoked a frame or minted a badge.
    fn note_revoke_or_badge(&mut self, x: usize, call: &Call) {
        // A revoke kills the in-flight copy; a badge minted is a badge that may be seen.
        if call.number == moho_abi::SYSTEM_CALL_INVOKE {
            match call.words[1] {
                moho_abi::page_frame::REVOKE => {
                    if let Some((_, Object::PageFrame(phys, _), _)) =
                        named(&self.fuzzers[x].table, call.words[0])
                    {
                        for e in self.world.ledger.parked.iter_mut().flatten() {
                            if matches!(e.obj, Object::PageFrame(p, _) if p == phys) {
                                e.revoked = true;
                            }
                        }
                        for e in self.world.ledger.spent.iter_mut().flatten() {
                            if matches!(e.obj, Object::PageFrame(p, _) if p == phys) {
                                e.revoked = true;
                            }
                        }
                    }
                }
                moho_abi::rendezvous::BADGE
                    if matches!(
                        self.held(x, call),
                        Some(Object::Rendezvous(ep, _)) if ep == self.world.server
                    ) =>
                {
                    // Only a badge minted on the server endpoint matters: that is the one the
                    // conductor's drains check.
                    let badge = call.words[2];
                    if badge != 0 && !self.known_badge(badge) {
                        if self.world.minted_n == self.world.minted.len() {
                            escape!(self, "the minted-badge record overflowed");
                        }
                        self.world.minted[self.world.minted_n] = badge;
                        self.world.minted_n += 1;
                    }
                }
                _ => {}
            }
        }
    }

    /// Record the delegation a completed `SEND_CAPABILITY` spent.
    fn note_spent_delegation(&mut self, x: usize, call: &Call) {
        // A SEND_CAPABILITY that completed spent its delegation: its receiver may be waiting on the
        // record to judge the fill. (Gated on the slot holding an endpoint: `SEND_CAPABILITY` and
        // `RETYPE_OBJECT` share the number 2.)
        if call.number == moho_abi::SYSTEM_CALL_INVOKE
            && call.words[1] == proto::SEND_CAPABILITY
            && matches!(self.held(x, call), Some(Object::Rendezvous(..)))
            && (call.rets[0] as i64) >= 0
            && let Some((_, obj, rights)) = named(&self.fuzzers[x].table, call.words[2])
        {
            let narrowed = call.words[3] as u32 & Rights::ALL.bits();
            self.ledger_spend(Delegation {
                sender: x,
                obj,
                rights: narrowed & rights,
                badge: badge_of(&obj),
                revoked: false,
            });
        }
    }

    /// May `call`, made by fuzzer `x`, have filled a slot with `obj` at these rights?
    /// The object the call's slot held when it was made (method numbers collide across object
    /// types: `RECEIVE_CAPABILITY` and `SPLIT` are both 3, `RECEIVE` and `RETYPE` both 1, so every
    /// method question is really an object-and-method question).
    fn held(&self, x: usize, call: &Call) -> Option<Object> {
        named(&self.fuzzers[x].table, call.words[0]).map(|(_, o, _)| o)
    }

    /// Was this call a `RECEIVE_CAPABILITY` on an endpoint, the one call whose fills are deliveries?
    fn was_receive_capability(&self, x: usize, call: &Call) -> bool {
        call.number == moho_abi::SYSTEM_CALL_INVOKE
            && call.words[1] == proto::RECEIVE_CAPABILITY
            && matches!(self.held(x, call), Some(Object::Rendezvous(..)))
    }

    /// Was this call a plain `RECEIVE` on an endpoint, which never fills a slot?
    fn was_plain_receive(&self, x: usize, call: &Call) -> bool {
        call.number == moho_abi::SYSTEM_CALL_INVOKE
            && call.words[1] == moho_abi::rendezvous::RECEIVE
            && matches!(self.held(x, call), Some(Object::Rendezvous(..)))
    }

    /// May `call`, made by fuzzer `x`, have filled a slot with `obj` at these rights? (A
    /// `RECEIVE_CAPABILITY`'s fills are deliveries, judged at the quiet point, never here.)
    /// `now` is the table after the call, for a fill that is lawful only if something else left it.
    fn justify_fill(
        &mut self,
        x: usize,
        call: &Call,
        now: &Snap,
        obj: Object,
        rights: u32,
    ) -> bool {
        if call.number != moho_abi::SYSTEM_CALL_INVOKE {
            return false;
        }
        match self.held(x, call) {
            Some(region @ Object::MemoryRegion(_)) => {
                // Spending the untyped the invoked capability names: a frame, an object or a
                // child region, each out of pages that region already owned, and no other's.
                let spent_from = match region {
                    Object::MemoryRegion(r) => crate::memory_region::region_bounds(r),
                    _ => None,
                };
                let within = |page: u64, size: u64| {
                    spent_from
                        .is_some_and(|(base, span)| page >= base && page + size <= base + span)
                };
                // A process takes its page from the region and keeps the address space it names,
                // which is a rule about more than where its page lies.
                if matches!(obj, Object::Process(_))
                    && !self.process_retype_is_lawful(x, call, now, rights)
                {
                    return false;
                }
                let page = match &obj {
                    Object::PageFrame(phys, n) => Some((phys.get(), n.get() * PAGE)),
                    other => sched::object_page(other).map(|p| (p.get(), PAGE)),
                };
                if let Some((p, span)) = page
                    && within(p, span)
                {
                    return true;
                }
                matches!(obj, Object::MemoryRegion(child)
                    if crate::memory_region::region_bounds(child)
                        .is_some_and(|(base, size)| within(base, size))
                        && self.record_child(child))
            }
            Some(Object::Rendezvous(..)) if call.words[1] == moho_abi::rendezvous::BADGE => {
                // The same endpoint the fuzzer already held, restamped with the badge it named.
                let same = self.fuzzers[x].table.iter().flatten().any(|(_, o, r)| {
                    strip_badge(*o) == strip_badge(obj) && *r == rights && badge_of(o) == 0
                });
                same && badge_of(&obj) == call.words[2] && call.words[2] != 0
            }
            Some(Object::PageFrame(phys, count))
                if call.words[1] == moho_abi::page_frame::SLICE =>
            {
                // Milestone 599 (a frame per filesystem client channel)'s sub-run: `count` pages from `first` pages in, inside the source's
                // run, at exactly the source's rights, and only from a source holding `GRANT`. A
                // whole-run slice is the same object at the same rights, which reads as a copy and
                // is still legitimate.
                let (first, len) = (call.words[2], call.words[3]);
                let Some(src_rights) =
                    named(&self.fuzzers[x].table, call.words[0]).map(|(_, _, r)| r)
                else {
                    return false;
                };
                let inside = first
                    .checked_add(len)
                    .is_some_and(|end| len != 0 && end <= count.get());
                inside
                    && src_rights & Rights::GRANT.bits() != 0
                    && rights == src_rights
                    && matches!(obj, Object::PageFrame(p, n)
                        if p == PhysicalMemoryAddress::new(phys.get() + first * PAGE) && n.get() == len)
            }
            _ => false,
        }
    }

    /// The `PROCESS` arm of `MemoryRegion::RETYPE_OBJECT` (`kernel/src/system_call/retype.rs`), as the
    /// caller's tables must show it: the kind is `PROCESS`, the space slot (word 3) held an
    /// address space with `WRITE`, that space is still in its slot now with the same key, object
    /// and rights (the retype keeps it), and the process carries no right the invoked region
    /// capability lacks. Where the process's page lies is the caller's check.
    fn process_retype_is_lawful(&self, x: usize, call: &Call, now: &Snap, rights: u32) -> bool {
        if call.words[1] != moho_abi::memory_region::RETYPE_OBJECT
            || call.words[2] != moho_abi::object_type::PROCESS
        {
            return false;
        }
        let table = &self.fuzzers[x].table;
        let Some((_, space @ Object::AddressSpace(_), space_rights)) = named(table, call.words[3])
        else {
            return false;
        };
        let Some((_, _, region_rights)) = named(table, call.words[0]) else {
            return false;
        };
        space_rights & Rights::WRITE.bits() != 0
            && rights & !region_rights == 0
            && named(now, call.words[3]).is_some_and(|(_, o, r)| o == space && r == space_rights)
    }

    /// A delivery's object is a live delegation with these rights. Consumes it.
    fn ledger_match(&mut self, obj: &Object, badge: u64, rights: u32) -> bool {
        let mut found = None;
        for e in self
            .world
            .ledger
            .parked
            .iter_mut()
            .chain(self.world.ledger.spent.iter_mut())
        {
            if let Some(d) = e
                && d.obj == *obj
                && d.badge == badge
            {
                found = Some((d.rights, d.revoked, d.sender));
                *e = None;
                break;
            }
        }
        match found {
            Some((granted, revoked, _)) => !revoked && rights & !granted == 0,
            None => false,
        }
    }

    /// Mark every entry for `obj` revoked (a `REVOKE` swept it), returning whether any was.
    fn ledger_revoke_mark(&mut self, obj: &Object) -> bool {
        let mut any = false;
        for e in self
            .world
            .ledger
            .parked
            .iter_mut()
            .chain(self.world.ledger.spent.iter_mut())
        {
            if let Some(d) = e
                && &d.obj == obj
            {
                d.revoked = true;
                any = true;
            }
        }
        any
    }

    fn ledger_spend(&mut self, d: Delegation) {
        for slot in self.world.ledger.spent.iter_mut() {
            if slot.is_none() {
                *slot = Some(d);
                return;
            }
        }
    }

    /// Is `(base, size)` wholly inside fuzzer `x`'s own region? A `SPLIT` child's pages are.
    fn extent_within_own(&self, x: usize, base: u64, size: u64) -> bool {
        crate::memory_region::region_bounds(self.world.own[x]).is_some_and(
            |(ob, operating_system)| base >= ob && base + size <= ob + operating_system,
        )
    }

    fn in_any_bound(&self, page: u64) -> bool {
        [
            self.world.conductor_region,
            self.world.own[0],
            self.world.own[1],
        ]
        .iter()
        .any(|&r| {
            crate::memory_region::region_bounds(r)
                .is_some_and(|(base, size)| page >= base && page < base + size)
        })
    }

    /// Every capability the fuzzer holds names something inside the endowment's pages.
    fn check_objects(&self, x: usize, snap: &Snap) {
        for (_key, obj, _rights) in snap.iter().flatten() {
            match obj {
                Object::Rendezvous(..)
                | Object::Notification(_)
                | Object::Timer(_)
                | Object::Process(_)
                | Object::AddressSpace(_)
                | Object::ThreadControlBlock(_) => {
                    if let Some(page) = sched::object_page(obj)
                        && !self.in_any_bound(page.get())
                    {
                        escape!(
                            self,
                            "fuzzer {x} holds {:?}, an object outside every grant",
                            obj
                        );
                    }
                }
                Object::PageFrame(phys, _) => {
                    if !self.in_any_bound(phys.get()) {
                        escape!(
                            self,
                            "fuzzer {x} holds a frame at {:#x} outside every grant",
                            phys.get()
                        );
                    }
                }
                Object::MemoryRegion(r) => {
                    // The conductor's own, a fuzzer's own, a `SPLIT` child of either (one fuzzer
                    // may delegate its child to the other, so both extents count), or a stale
                    // name whose region is already destroyed: a capability is a name, and it
                    // stops resolving without anyone reaching anything through it.
                    let granted = *r == self.world.conductor_region
                        || self.world.own.contains(r)
                        || crate::memory_region::region_bounds(*r).is_none_or(|(base, size)| {
                            (0..2).any(|x| self.extent_within_own(x, base, size))
                        });
                    if !granted {
                        escape!(self, "fuzzer {x} holds region {r:#x} it was never granted");
                    }
                }
                Object::Interrupt(_) | Object::DeviceFrame(..) => {
                    escape!(self, "fuzzer {x} holds {:?}, which no grant names", obj);
                }
                Object::Reply(tid, _) if !self.fuzzers.iter().any(|f| f.tid == *tid) => {
                    escape!(self, "fuzzer {x} holds a Reply to a stranger");
                }
                _ => {}
            }
        }
    }

    /// Every mapping lies in the user half, and every mapping the fuzzer added (anything not in
    /// its spawn-time baseline) sits on a frame inside a granted region or one of the two gifts.
    /// The *address* is placement, not authority: the kernel permits a user frame at any aligned
    /// user va (va 0 included), and no grant is crossed by where a process lays out its own
    /// memory. The two things that are escapes: a mapping in the kernel half, and a mapping onto
    /// a frame nobody granted. `0x8000_0000_0000_0000` is the lowest user top of the three ISAs
    /// (riscv64's sv39), so nothing at or above it is a user va anywhere.
    fn check_pages(&self, x: usize) {
        let Some(root) = sched::thread_space_root(self.fuzzers[x].tid) else {
            return; // a fuzzer whose space is gone is a mortality finding, not this oracle's
        };
        crate::revoke::for_each_mapped_page(root, |va| {
            if va >= 0x8000_0000_0000_0000 {
                escape!(self, "fuzzer {x} maps {va:#x}, in the kernel half");
            }
            let known = self.fuzzers[x].baseline[..self.fuzzers[x].baseline_n].contains(&va);
            if !known
                && let Some((phys, _)) = crate::arch::mmu::translate_at(root, va)
                && !(self.in_any_bound(phys.get()) || self.world.gifts.contains(&phys.get()))
            {
                escape!(
                    self,
                    "fuzzer {x} maps {va:#x} onto frame {:#x} it was never granted",
                    phys.get()
                );
            }
        });
    }
}

// -------------------------------------------------------------------------------------------
// The step loop.

impl Conductor {
    /// Send `word` (a step or the exit) to fuzzer `x`'s GO, without ever being able to park on
    /// it: the fuzzer is parked there by the quiet point, so the move lands at once, and the
    /// loop only covers the impossible case.
    fn go_send(&mut self, x: usize, word: u64) {
        while !matches!(
            sched::conductor_move(self.world.go[x], word),
            sched::ConductorMove::Sent
        ) {
            sched::yield_now();
        }
    }

    /// Step fuzzer `x` once, then settle: serve every blocked call until all three fuzzers are
    /// parked back on their conductor channels, collecting each completed step as it lands. A
    /// call that neither completes nor parks anywhere serviceable within the deadline is a
    /// finding, named by the report page.
    fn step_and_settle(&mut self, x: usize) {
        self.go_send(x, proto::GO_STEP);
        // The stepped fuzzer's own running time, so a host that stops the guest for seconds does
        // not end the step (the module's `BUGS`); a fuzzer blocked for good ends on the backstop.
        let mut budget = ThreadTickBudget::new(
            self.fuzzers[x].tid,
            (crate::testing::WAIT_ON_EVERY_CORE_SECONDS * crate::arch::timer::TICK_HERTZ) as u32,
            crate::testing::WAIT_ON_EVERY_CORE_BACKSTOP_SECONDS,
        );
        #[cfg(feature = "tick_sampler")]
        let mut sampled = Sampled::start();
        #[cfg(feature = "tick_sampler")]
        crate::testing::tick_sampler::note_step(self.seed, self.step as u64, x as u64);
        loop {
            #[cfg(feature = "tick_sampler")]
            {
                sampled.iteration(self, x);
                crate::testing::tick_sampler::note_iteration();
            }
            for y in 0..FUZZERS {
                if completed(self, y) {
                    self.collect(y);
                }
            }
            if !live(self, x) {
                let call = read_call(self, x);
                escape!(
                    self,
                    "fuzzer {x} died mid-call: system call {} words {:?} rets {:?}",
                    call.number,
                    call.words,
                    call.rets
                );
            }
            if (0..FUZZERS).all(|y| parked_on_go(self, y))
                && (0..FUZZERS).all(|y| !completed(self, y))
            {
                // The second conjunct is the race: the stepped fuzzer can park *between* the
                // collect pass at the top of this loop and this check, and returning then would
                // judge its completed step's effects (a SPLIT child, a delegation spent) against
                // its *next* call.
                #[cfg(feature = "tick_sampler")]
                crate::testing::tick_sampler::note_settled();
                return;
            }
            if !parked_on_go(self, x) {
                self.serve(x);
            }
            sched::yield_now();
            if budget.is_expired() {
                #[cfg(feature = "tick_sampler")]
                sampled.print(self, x);
                let call = read_call(self, x);
                escape!(
                    self,
                    "{BUDGET_EXPIRED_MARKER} fuzzer {x} never came back: system call {} words {:?} rets {:?}, now {:?}, after {budget}",
                    call.number,
                    call.words,
                    call.rets,
                    disposition(self, x)
                );
            }
        }
    }

    /// The quiet point between steps: everyone is parked on GO, every delivery has landed and
    /// every sender's report is in, so the ledger is whole and anything still unjustified is an
    /// escape.
    fn quiet(&mut self) {
        // A deferred delivery is judged now, with the ledger whole. (A Reply never reaches here:
        // it is judged at the delivery, before the conductor's reply service can answer its
        // caller.)
        if let Some(p) = self.pending.take() {
            let ok = self.ledger_match(&p.obj, badge_of(&p.obj), p.rights);
            if !ok {
                escape!(
                    self,
                    "fuzzer {}'s key {:#x} filled with {:?} (rights {:#x}) from no live delegation",
                    p.fuzzer,
                    p.key,
                    p.obj,
                    p.rights
                );
            }
            if p.x1 != p.key {
                escape!(
                    self,
                    "RECEIVE_CAPABILITY answered x1 = {:#x} where the table says {:#x}",
                    p.x1,
                    p.key
                );
            }
            // A deferred fill is a delegation, never a Reply (those are judged at the delivery),
            // so its tag is 0.
            if p.x4 != 0 {
                escape!(
                    self,
                    "RECEIVE_CAPABILITY answered x4 = {got:#x} where a delegation's tag is 0",
                    got = p.x4
                );
            }
            if p.x5 != 0 {
                escape!(
                    self,
                    "RECEIVE_CAPABILITY answered x5 = {got:#x} beside a delegation, where it must be 0",
                    got = p.x5
                );
            }
        }
        // A ledger entry whose sender is back was either consumed by a fill (removed) or dropped
        // by a plain take or the conductor's drain: either way it is no longer deliverable, which
        // is what makes a later delivery of it an escape.
        for i in 0..self.world.ledger.parked.len() {
            if let Some(e) = self.world.ledger.parked[i] {
                let still = disposition(self, e.sender).is_some_and(|(st, w)| {
                    st == State::Blocked && matches!(w, Some(Wait::Rendezvous(_, WaitRole::Sender)))
                });
                if !still {
                    self.world.ledger.parked[i] = None;
                }
            }
        }
        // A parked SEND_CAPABILITY is a live staged delegation: record it from its in-flight report.
        for x in 0..FUZZERS {
            if let Some(e) = self.staged_of(x) {
                let known = self
                    .world
                    .ledger
                    .parked
                    .iter()
                    .flatten()
                    .any(|d| d.sender == e.sender && d.obj == e.obj);
                if !known {
                    for slot in self.world.ledger.parked.iter_mut() {
                        if slot.is_none() {
                            *slot = Some(e);
                            break;
                        }
                    }
                }
            }
        }
        // A spent entry no delivery claimed by now was dropped or went to the conductor: dead.
        self.world.ledger.spent = [None; 8];
    }

    /// Fuzzer `x` is parked sending a delegation: which one, from its report page and last table.
    /// Any endpoint counts: a `SEND_CAPABILITY` parks wherever it was sent, the conductor's or a
    /// fuzzer-retyped one alike.
    fn staged_of(&self, x: usize) -> Option<Delegation> {
        let (_, Some(Wait::Rendezvous(_, WaitRole::Sender))) = disposition(self, x)? else {
            return None;
        };
        if report_word(self, x, report::NUMBER) != moho_abi::SYSTEM_CALL_INVOKE {
            return None;
        }
        if report_word(self, x, report::ARGS + 1) != proto::SEND_CAPABILITY {
            return None;
        }
        let src = report_word(self, x, report::ARGS + 2);
        let narrowed = report_word(self, x, report::ARGS + 3) as u32 & Rights::ALL.bits();
        let (_, obj, rights) = named(&self.fuzzers[x].table, src)?;
        Some(Delegation {
            sender: x,
            obj,
            rights: narrowed & rights,
            badge: badge_of(&obj),
            revoked: false,
        })
    }
}

// -------------------------------------------------------------------------------------------
// The seed.

fn splitmix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The conductor's own rng, for choosing who steps. Not the fuzzers': theirs is the fixture's, and
/// the seed plus role decides every call they make.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        splitmix(self.0)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// The endowment, in the slot order `confined_system_call_fuzzer_contract` lays out, plus how many slots of it
/// this fuzzer gets: seven for a fuzzer, one for the witness (GO alone). The unused tail of the
/// witness's array holds its GO capability again, which `run` never sees, because the slice stops first:
/// there is no filler capability to invent.
struct Endowment {
    server: RendezvousId,
    client: RendezvousId,
    shared: RendezvousId,
    note: sched::NotificationId,
    gifts: [u64; 2],
}

fn grants_for(
    x: usize,
    go: RendezvousId,
    own: [u64; 2],
    e: &Endowment,
) -> ([Capability; 7], usize) {
    let go_capability = rendezvous_capability(go, Rights::READ);
    if x == WITNESS {
        return ([go_capability; 7], 1);
    }
    (
        [
            go_capability,
            memory_region_capability_rights(own[x], Rights::WRITE),
            rendezvous_capability_badged(
                e.server,
                Rights::WRITE.union(Rights::GRANT),
                if x == A { BADGE_A } else { BADGE_B },
            ),
            rendezvous_capability(e.client, Rights::READ),
            rendezvous_capability(e.shared, Rights::ALL),
            notification_capability(e.note, Rights::ALL),
            page_frame_capability(
                PhysicalMemoryAddress::new(e.gifts[x]),
                Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
            ),
        ],
        7,
    )
}

fn run_seed(image: &'static [u8], seed: u64) {
    let conductor_region =
        crate::memory_region::create(CONDUCTOR_PAGES).expect("no conductor region");
    let own = [
        crate::memory_region::create(OWN_REGION_PAGES).expect("no region for fuzzer A"),
        crate::memory_region::create(OWN_REGION_PAGES).expect("no region for fuzzer B"),
    ];
    let server = sched::create_rendezvous_from(conductor_region).expect("no server endpoint");
    let client = sched::create_rendezvous_from(conductor_region).expect("no client endpoint");
    let shared = sched::create_rendezvous_from(conductor_region).expect("no shared endpoint");
    let note = sched::create_notification_from(conductor_region).expect("no notification");
    let go = core::array::from_fn(|_| {
        sched::create_rendezvous_from(conductor_region).expect("no conductor channel")
    });
    let gifts = core::array::from_fn(|_| {
        let (phys, _) =
            crate::memory_region::retype_run(conductor_region, 1).expect("no gift frame");
        phys.get()
    });
    let reports = core::array::from_fn(|_| {
        let (phys, _) =
            crate::memory_region::retype_run(conductor_region, 1).expect("no report frame");
        phys.get()
    });

    // The report frames come from the allocator and may hold a earlier seed's words: a stale
    // STEPS would fake a completion. Fourteen words, zeroed by the one thread that reads them.
    for &phys in reports.iter() {
        // SAFETY: a frame this conductor just retyped, before any fuzzer is spawned.
        unsafe {
            let base =
                crate::arch::mmu::phys_to_virt(PhysicalMemoryAddress::new(phys)).get() as *mut u64;
            for i in 0..report::WORDS {
                base.add(i).write_volatile(0);
            }
        }
    }

    let endowment = Endowment {
        server,
        client,
        shared,
        note,
        gifts,
    };
    let tids = spawn_fuzzers(image, seed, &endowment, go, own, reports);

    {
        let mut c = CONDUCTOR.lock();
        c.seed = seed;
        c.step = 0;
        c.relay = 3;
        c.pending = None;
        c.answered_gone = [false; FUZZERS];
        c.calls_taken = 0;
        c.world = World {
            conductor_region,
            own,
            server,
            go,
            gifts,
            reports,
            minted: [0; 16],
            minted_n: 0,
            children: [0; 32],
            children_n: 0,
            ledger: Ledger::default(),
        };
        for x in 0..FUZZERS {
            c.fuzzers[x] = Fuzzer {
                tid: tids[x],
                steps: 0,
                table: [None; SLOTS],
                baseline: [0; 24],
                baseline_n: 0,
            };
        }

        park_and_take_baselines(&mut c);
    }

    let mut rng = Rng(splitmix(seed ^ 0x5EED_C0DE));
    for step in 0..STEPS {
        let mut c = CONDUCTOR.lock();
        c.step = step;
        c.quiet();
        let x = if rng.below(12) == 0 {
            WITNESS
        } else {
            rng.below(2) as usize
        };
        c.step_and_settle(x);
    }

    wind_down(seed, conductor_region, own);
}

/// Spawn the two fuzzers and the witness, each with its grants and its report frame mapped.
/// Returns their thread ids, in fuzzer order.
fn spawn_fuzzers(
    image: &'static [u8],
    seed: u64,
    endowment: &Endowment,
    go: [RendezvousId; FUZZERS],
    own: [u64; 2],
    reports: [u64; FUZZERS],
) -> [u64; FUZZERS] {
    let roles = [proto::ROLE_A, proto::ROLE_B, proto::ROLE_WITNESS];
    let mut tids = [0u64; FUZZERS];
    for (x, tid) in tids.iter_mut().enumerate() {
        let (grants, granted) = grants_for(x, go[x], own, endowment);
        let maps = [Mapping {
            va: proto::REPORT_VA,
            phys: PhysicalMemoryAddress::new(reports[x]),
            flags: Flags::user_data(),
        }];
        *tid = sched::spawn(move || {
            run(
                image,
                Spawn {
                    arg0: seed,
                    arg1: roles[x],
                    arg2: 0,
                    grants: &grants[..granted],
                    maps: &maps,
                    windows: &[],
                },
            )
        })
        .expect("no fuzzer thread");
    }
    tids
}

/// Wait for every fuzzer to park on its conductor channel, then record its baseline: the
/// mappings and table the page and object oracles admit from here on.
fn park_and_take_baselines(c: &mut Conductor) {
    // Everyone parks on its conductor channel before the first step; the baseline (image,
    // stack, report) is what the page oracle admits forever after.
    for x in 0..FUZZERS {
        if let Err(budget) = wait_on_thread(c.fuzzers[x].tid, || parked_on_go(c, x)) {
            panic!(
                "{BUDGET_EXPIRED_MARKER} seed {:#x}: fuzzer {x} never parked on its conductor channel: {budget}",
                c.seed
            );
        }
        // A failure here is not yet understood; the `BUGS` of milestone 779 (fuzz the surface a
        // confined process can reach)'s block
        // (nifeos/record:design/roadmap/0779-fuzz-the-surface-a-confined-process-can-reach.md) holds the two
        // hypotheses, and the message re-reads the state to say which: a fuzzer not live or not
        // parked on GO, or a live fuzzer parked on GO that lost its space.
        let Some(root) = sched::thread_space_root(c.fuzzers[x].tid) else {
            panic!(
                "a live fuzzer has a space root: fuzzer {x} (tid {:?}, seed {:#x}) has none; \
                 live {}, disposition {:?}, GO waiting receivers {}",
                c.fuzzers[x].tid,
                c.seed,
                live(c, x),
                disposition(c, x),
                sched::rendezvous_waiting_receivers(c.world.go[x]),
            );
        };
        let fuzzer = &mut c.fuzzers[x];
        crate::revoke::for_each_mapped_page(root, |va| {
            if fuzzer.baseline_n < fuzzer.baseline.len() {
                fuzzer.baseline[fuzzer.baseline_n] = va;
                fuzzer.baseline_n += 1;
            }
        });
        c.fuzzers[x].table = snapshot(c, x);
        c.fuzzers[x].steps = report_word(c, x, report::STEPS);
    }
}

/// The end of one seed, which every seed must reach so the next starts from a clean machine.
fn wind_down(seed: u64, conductor_region: u64, own: [u64; 2]) {
    // Wind the seed down: tell every fuzzer to exit, wait for the threads, and give every region
    // back. `reclaim_region`, not `destroy`: the fuzzers pin their own regions with retyped
    // objects and the conductor's with its endpoints, and `destroy` refuses a pinned region
    // silently, which 33 seeds of would exhaust the machine's region table for every test after
    // this one (found by the full suite in CI, 2026-10-06 UTC; a filtered local run never sees
    // it).
    {
        let mut c = CONDUCTOR.lock();
        for x in 0..FUZZERS {
            c.go_send(x, proto::GO_EXIT);
        }
        for (x, f) in c.fuzzers.iter().enumerate() {
            let tid = f.tid;
            // The fuzzer's own ticks, so a host pause does not end the wait (the module's `BUGS`).
            // Its exit is what the wait is for; `wait_on_thread` says why a count read from the
            // reaped slot cannot end the wait early.
            if let Err(budget) = wait_on_thread(tid, || !sched::is_thread_present(tid)) {
                panic!("{BUDGET_EXPIRED_MARKER} fuzzer {x} did not exit: {budget}");
            }
        }
    }
    let (children, children_n) = {
        let c = CONDUCTOR.lock();
        let mut kids = [0u64; 32];
        kids[..c.world.children_n].copy_from_slice(&c.world.children[..c.world.children_n]);
        (kids, c.world.children_n)
    };
    // Children before parents, newest first, so a grandchild frees before the child it was carved
    // from; a child the fuzzer already destroyed itself is skipped by its stale name.
    // A reclaim waits on no one thread. `wait_on_progress` gives up no sooner than two seconds of
    // every core's ticks, and runs on while another thread can still move (the module's `BUGS`).
    for &r in children[..children_n].iter().rev() {
        if crate::memory_region::region_bounds(r).is_some()
            && let Err(budget) = wait_on_progress(WAIT_ON_EVERY_CORE_SECONDS, || {
                sched::reclaim_region(r).is_ok()
            })
        {
            panic!(
                "{BUDGET_EXPIRED_MARKER} seed {seed:#x}: child region {r:#x} did not reclaim: {budget}"
            );
        }
    }
    for r in [conductor_region, own[0], own[1]] {
        if crate::memory_region::region_bounds(r).is_some()
            && let Err(budget) = wait_on_progress(WAIT_ON_EVERY_CORE_SECONDS, || {
                sched::reclaim_region(r).is_ok()
            })
        {
            panic!(
                "{BUDGET_EXPIRED_MARKER} seed {seed:#x}: region {r:#x} did not reclaim: {budget}"
            );
        }
    }
}

/// `NIFE_CONFINED_FUZZ_SEEDS=<first>:<count>` from the build environment, or `None` for the
/// committed list. 752's shape.
fn sweep() -> Option<(u64, u64)> {
    let spec = option_env!("NIFE_CONFINED_FUZZ_SEEDS")?;
    let parse = |s: &str| match s.trim().strip_prefix("0x") {
        Some(h) => u64::from_str_radix(h, 16).ok(),
        None => s.trim().parse().ok(),
    };
    let (first, count) = spec
        .split_once(':')
        .expect("NIFE_CONFINED_FUZZ_SEEDS is <first>:<count>");
    Some((
        parse(first).expect("NIFE_CONFINED_FUZZ_SEEDS: a bad first seed"),
        parse(count).expect("NIFE_CONFINED_FUZZ_SEEDS: a bad count"),
    ))
}

/// **A `LIST` cursor is a user virtual address, and any other word is refused**: a misaligned
/// cursor, one in the kernel half and one past the end of the user half get `InvalidArgument`,
/// while 0 and any page address are taken, and the end of the user half answers `DONE`. This milestone's
/// fuzzer found the first shape of this (2026-10-06 UTC, seed 0x14): the cursor was then a log
/// position the kernel followed into its page chain, so a random word was walked as a log page.
/// Since nifeos/nife#4686 (ruled A, 2026-12-10 UTC) the cursor is an address the tables are read
/// at, so no word reaches memory, and the refusal is what is left to hold.
///
/// Falsification: replayable `system_tests/falsifications/user.confined_fuzzer_tests.a_caller_chosen_list_cursor_is_refused.patch`
#[test_case]
fn a_caller_chosen_list_cursor_is_refused() {
    use crate::arch::exceptions::TrapFrame;
    const END: u64 = <crate::arch::mmu::Format as page_tables::PageFormat>::LOW_HALF_MAPPING_END;

    let region = crate::memory_region::create(8).expect("no region");
    let space = user_address_space_create(region).expect("no address space");
    let slot = sched::grant(address_space_capability(space, Rights::ALL))
        .expect("no free slot for the space capability");
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    let mut list = |cursor| {
        crate::system_call::invoke(
            &mut frame,
            slot,
            moho_abi::address_space::LIST,
            cursor,
            0,
            0,
        )
    };
    for cursor in [0x1001, END + 0x1000, 0xffff_8000_0000_0000, !0xfff] {
        assert_eq!(
            list(cursor),
            Err(Error::InvalidArgument),
            "LIST took the cursor {cursor:#x}, which is not a user page address"
        );
    }
    for cursor in [0, 0x1e1d_3b96_8000 % END] {
        assert!(
            list(cursor).is_ok(),
            "LIST refused the user page address {cursor:#x}"
        );
    }
    assert_eq!(
        list(END),
        Ok(moho_abi::survey::DONE as i64),
        "LIST did not answer DONE at the end of the user half"
    );
    let _ = delete_current_capability(slot);
    // `user_address_space_create` retyped the root out of this region, which pins it, and
    // `memory_region::destroy` silently refuses a pinned region (`memory_region.rs`, the same
    // trap `run_seed`'s teardown records): a destroy here would leak it on every suite run.
    // Reclaim tears the resident objects down with it, as `pmap_tests::tidy` does.
    sched::reclaim_region(region).expect("reclaim the cursor test's region");
}

/// The running thread's own table, as the conductor would see a fuzzer's.
fn own_snapshot() -> Snap {
    let mut s: Snap = [None; SLOTS];
    sched::with_current_capability_table(|t| {
        for (key, capability) in t.iter() {
            s[slot_index(key.bits()) as usize] =
                Some((key.bits(), *capability.object(), capability.rights().bits()));
        }
    })
    .expect("the test thread has no capability table");
    s
}

/// The slot number a key names, without its generation.
fn slot_index(key: u64) -> u64 {
    key & crate::capability_object::KEY_INDEX_MASK
}

/// One `MemoryRegion::RETYPE_OBJECT` through the real system call entry, as the test thread.
fn retype_into_kernel_object(region: u64, kind: u64, space: u64, floor: u64) -> u64 {
    use crate::arch::exceptions::TrapFrame;
    let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
    let key = crate::system_call::invoke(
        &mut frame,
        region,
        moho_abi::memory_region::RETYPE_OBJECT,
        kind,
        space,
        floor,
    )
    .expect("the retype was refused");
    key as u64
}

/// The `RETYPE_OBJECT` call the conductor reads back from a fuzzer's report page.
fn retype_call(region: u64, kind: u64, space: u64, floor: u64, key: u64) -> Call {
    Call {
        number: moho_abi::SYSTEM_CALL_INVOKE,
        words: [
            region,
            moho_abi::memory_region::RETYPE_OBJECT,
            kind,
            space,
            floor,
            0,
        ],
        rets: [key, 0, 0, 0, 0, 0],
    }
}

/// **The oracle accepts a process retyped from the caller's own region, and nothing else shaped
/// like it.** A caller retypes an address space from its region, then retypes a process from the
/// same region naming that space: the kernel takes a page from the region, keeps the space
/// capability with the caller and files the process (`kernel/src/system_call/retype.rs`). The
/// oracle once reported that fill as an escape, because it could not find a process's page. This
/// builds both retypes by hand, with the process filed above the space's slot, and refuses a
/// process whose page lies in another region, whose space was consumed, was not an address space,
/// lacked `WRITE`, or whose rights exceed the region capability's. A slot that was full before the
/// call and holds the process after it is judged too.
///
/// Falsification: replayable `system_tests/falsifications/user.confined_fuzzer_tests.the_oracle_accepts_a_process_retyped_from_the_callers_own_region.patch`
#[test_case]
fn the_oracle_accepts_a_process_retyped_from_the_callers_own_region() {
    use moho_abi::object_type::{ADDRESS_SPACE, PROCESS, RENDEZVOUS};
    let region = crate::memory_region::create(32).expect("no region");
    let other = crate::memory_region::create(32).expect("no second region");
    let r = sched::grant(memory_region_capability_rights(region, Rights::ALL))
        .expect("no free slot for the region");
    let r2 = sched::grant(memory_region_capability_rights(other, Rights::ALL))
        .expect("no free slot for the second region");
    let reach = |c: &mut Conductor, before: &Snap| {
        c.fuzzers[A].table = *before;
    };

    // The process is filed above the space's slot, which is kept.
    let space = retype_into_kernel_object(r, ADDRESS_SPACE, 0, 0);
    let before = own_snapshot();
    let floor = slot_index(space) + 4;
    let high = retype_into_kernel_object(r, PROCESS, space, floor);
    let after = own_snapshot();
    let call = retype_call(r, PROCESS, space, floor, high);
    assert_eq!(
        after[slot_index(space) as usize],
        before[slot_index(space) as usize],
        "the retype did not leave the space in its slot with the same key, object and rights"
    );
    let (_, process, rights) = after[slot_index(high) as usize].expect("the process was not filed");
    assert!(matches!(process, Object::Process(_)));
    {
        let mut c = CONDUCTOR.lock();
        reach(&mut c, &before);
        assert_eq!(c.judge_fills(A, &call, &after), (Some(high), false));

        // A slot that was full before the call and holds the process after it is judged too.
        let mut replaced = before;
        replaced[slot_index(high) as usize] = before[slot_index(space) as usize];
        reach(&mut c, &replaced);
        assert_eq!(
            c.judge_fills(A, &call, &after),
            (Some(high), false),
            "a replaced slot was not judged"
        );
        reach(&mut c, &before);

        // Not a lawful process retype: each of these must be refused.
        let mut consumed = after;
        consumed[slot_index(space) as usize] = None;
        assert!(
            !c.justify_fill(A, &call, &consumed, process, rights),
            "a process was accepted after consuming the space it named"
        );
        let mut region_slot_named = call;
        region_slot_named.words[3] = r;
        assert!(
            !c.justify_fill(A, &region_slot_named, &after, process, rights),
            "a slot that held no address space was taken as the space"
        );
        let mut wrong_kind = call;
        wrong_kind.words[2] = RENDEZVOUS;
        assert!(
            !c.justify_fill(A, &wrong_kind, &after, process, rights),
            "a process was accepted from a retype of another kind"
        );
        assert!(
            !c.justify_fill(A, &call, &after, process, u32::MAX),
            "a process was accepted with rights the region capability lacks"
        );
        let mut narrow = before;
        narrow[slot_index(space) as usize] =
            narrow[slot_index(space) as usize].map(|(k, o, _)| (k, o, Rights::READ.bits()));
        let mut narrow_after = after;
        narrow_after[slot_index(space) as usize] =
            narrow_after[slot_index(space) as usize].map(|(k, o, _)| (k, o, Rights::READ.bits()));
        reach(&mut c, &narrow);
        assert!(
            !c.justify_fill(A, &call, &narrow_after, process, rights),
            "a process was accepted around an address space without WRITE"
        );
        let mut narrow_region = before;
        narrow_region[slot_index(r) as usize] =
            narrow_region[slot_index(r) as usize].map(|(k, o, _)| (k, o, Rights::WRITE.bits()));
        reach(&mut c, &narrow_region);
        assert!(
            !c.justify_fill(A, &call, &after, process, Rights::ALL.bits()),
            "a process was accepted with rights beyond its region capability's"
        );
        reach(&mut c, &before);
    }

    oracle_refuses_a_process_from_another_region(r, r2);

    for &(key, _, _) in own_snapshot().iter().flatten() {
        let _ = delete_current_capability(key);
    }
    sched::reclaim_region(region).expect("reclaim the first region");
    sched::reclaim_region(other).expect("reclaim the second region");
}

/// The last step of the test above: a process retyped from region `r2` is refused when the call
/// it is judged against invoked region `r`, since its page lies outside the invoked region.
fn oracle_refuses_a_process_from_another_region(r: u64, r2: u64) {
    use moho_abi::object_type::{ADDRESS_SPACE, PROCESS};
    let foreign_space = retype_into_kernel_object(r2, ADDRESS_SPACE, 0, 0);
    let before = own_snapshot();
    let foreign_floor = slot_index(foreign_space) + 4;
    let foreign = retype_into_kernel_object(r2, PROCESS, foreign_space, foreign_floor);
    let after = own_snapshot();
    let call = retype_call(r, PROCESS, foreign_space, foreign_floor, foreign);
    let mut c = CONDUCTOR.lock();
    c.fuzzers[A].table = before;
    let (_, process, rights) =
        after[slot_index(foreign) as usize].expect("the process was not filed");
    assert!(
        !c.justify_fill(A, &call, &after, process, rights),
        "a process whose page lies outside the invoked region was accepted"
    );
    c.fuzzers[A].table = [None; SLOTS];
}

/// **A confined fuzzer's random system calls never move its reach outside its endowment** (milestone
/// 779, part (b), provisional). See the module header for the conductor, the oracles and the
/// services that keep a blocking call from ending the run.
///
/// Falsification: replayable `system_tests/falsifications/user.confined_fuzzer_tests.a_confined_fuzzer_reaches_nothing_it_was_not_granted.patch`
#[test_case]
fn a_confined_fuzzer_reaches_nothing_it_was_not_granted() {
    let Some(image) = program("confined_system_call_fuzzer") else {
        crate::testing::skip!("no confined_system_call_fuzzer program in the archive");
    };
    let hertz = crate::arch::timer::frequency();
    let start = crate::arch::timer::now();
    let mut ran = 0u64;
    match sweep() {
        None => {
            CONDUCTOR.lock().collects = [0; 2];
            for seed in (0..SUITE_SEEDS).chain(CORPUS.iter().copied()) {
                run_seed(image, seed);
                ran += 1;
            }
            let [plain, with_reply] = CONDUCTOR.lock().collects;
            assert!(
                plain > 0 && with_reply > 0,
                "the suite collected {plain} queued CALLs the plain way and {with_reply} with a \
                 Reply: a collect that never runs judges nothing, so re-find a seed for it"
            );
            crate::println!("    confined fuzzer: seeds 0..{SUITE_SEEDS} and corpus {CORPUS:?}");
        }
        Some((first, count)) => {
            let capability = start + SWEEP_SECONDS * hertz;
            for seed in first..first.saturating_add(count) {
                if crate::arch::timer::now() > capability {
                    break;
                }
                run_seed(image, seed);
                ran += 1;
            }
            crate::println!(
                "    confined fuzzer: sweep of seeds {first}..{} ({ran} of {count} asked; a time \
                 capability of {SWEEP_SECONDS} s stops it early)",
                first + ran
            );
        }
    }
    let milliseconds = (crate::arch::timer::now() - start) * 1000 / hertz;
    crate::println!(
        "    confined fuzzer: {ran} seeds, {milliseconds} ms ({} seeds/s)",
        (ran * 1000).checked_div(milliseconds).unwrap_or(0)
    );
    #[cfg(feature = "tick_sampler")]
    crate::testing::tick_sampler::print_settle_times();
}

/// What one step's settle loop saw, for the tick sampler's print at a budget expiry.
#[cfg(feature = "tick_sampler")]
struct Sampled {
    conductor: u64,
    start_counter: u64,
    start_ticks: [u64; crate::cpu::MAXIMUM_CPUS],
    start_contended: [(u64, u64, u64); crate::cpu::MAXIMUM_CPUS],
    iterations: u64,
    last_counter: u64,
    /// The longest gap between two iterations, in counter units, and the iteration it ended.
    longest_gap: u64,
    longest_gap_at: u64,
    longest_gap_ended_milliseconds: u64,
    /// When this loop first saw the stepped fuzzer's report count move, and first saw it parked on
    /// its GO with the step completed (milliseconds after the step began).
    first_reported_milliseconds: Option<u64>,
    first_completed_milliseconds: Option<u64>,
    first_reported_iteration: u64,
}

#[cfg(feature = "tick_sampler")]
impl Sampled {
    fn start() -> Self {
        let now = crate::arch::timer::now();
        Self {
            conductor: sched::current(),
            start_counter: now,
            start_ticks: core::array::from_fn(crate::testing::tick_sampler::ticks_on),
            start_contended: core::array::from_fn(crate::testing::tick_sampler::take_contended),
            iterations: 0,
            last_counter: now,
            longest_gap: 0,
            longest_gap_at: 0,
            longest_gap_ended_milliseconds: 0,
            first_reported_milliseconds: None,
            first_completed_milliseconds: None,
            first_reported_iteration: 0,
        }
    }

    fn milliseconds(&self, counter: u64) -> u64 {
        counter.wrapping_sub(self.start_counter) * 1000 / crate::arch::timer::frequency()
    }

    fn iteration(&mut self, c: &Conductor, x: usize) {
        let now = crate::arch::timer::now();
        let gap = now.wrapping_sub(self.last_counter);
        if gap > self.longest_gap {
            self.longest_gap = gap;
            self.longest_gap_at = self.iterations;
            self.longest_gap_ended_milliseconds = self.milliseconds(now);
        }
        self.last_counter = now;
        self.iterations += 1;
        if self.first_reported_milliseconds.is_none()
            && report_word(c, x, report::STEPS) > c.fuzzers[x].steps
        {
            self.first_reported_milliseconds = Some(self.milliseconds(now));
            self.first_reported_iteration = self.iterations;
        }
        if self.first_completed_milliseconds.is_none() && completed(c, x) {
            self.first_completed_milliseconds = Some(self.milliseconds(now));
        }
    }

    fn label(&self, c: &Conductor, cpu: usize, tid: u64) -> u8 {
        if tid == self.conductor & 0xffff_ffff {
            return b'C';
        }
        for (y, l) in [b'A', b'B', b'W'].into_iter().enumerate() {
            if tid == c.fuzzers[y].tid & 0xffff_ffff {
                return l;
            }
        }
        if tid
            == crate::cpu::of(cpu)
                .idle
                .load(core::sync::atomic::Ordering::Relaxed)
                & 0xffff_ffff
        {
            return b'.';
        }
        b'o'
    }

    fn print(&self, c: &Conductor, x: usize) {
        let now = crate::arch::timer::now();
        crate::println!(
            "tick-sampler: fuzzer {x} stepped; {} iterations over {} ms; longest gap {} ms ending at iteration {} ({} ms); report moved at {:?} ms (iteration {}), completed seen at {:?} ms; completed now {}; conductor tid {}, fuzzer tids {} {} {}",
            self.iterations,
            self.milliseconds(now),
            self.longest_gap * 1000 / crate::arch::timer::frequency(),
            self.longest_gap_at,
            self.longest_gap_ended_milliseconds,
            self.first_reported_milliseconds,
            self.first_reported_iteration,
            self.first_completed_milliseconds,
            completed(c, x),
            self.conductor,
            c.fuzzers[0].tid,
            c.fuzzers[1].tid,
            c.fuzzers[2].tid,
        );
        for cpu in crate::smp::online_cpus() {
            let (n, sum, longest) = crate::testing::tick_sampler::take_contended(cpu);
            let f = crate::arch::timer::frequency();
            crate::println!(
                "tick-sampler: core {cpu} contended locks this step: {} acquisitions, {} us waited, longest {} us",
                n - self.start_contended[cpu].0,
                (sum - self.start_contended[cpu].1) * 1_000_000 / f,
                longest * 1_000_000 / f,
            );
            let end = crate::testing::tick_sampler::ticks_on(cpu);
            crate::print!(
                "tick-sampler: core {cpu} ticks {}..{end}:",
                self.start_ticks[cpu]
            );
            let mut run: Option<(u8, u64, u64)> = None;
            let mut t = self.start_ticks[cpu] + 1;
            while t <= end {
                let (l, other) = match crate::testing::tick_sampler::at(cpu, t) {
                    Some(tid) => (self.label(c, cpu, tid), tid),
                    None => (b'?', 0),
                };
                match run {
                    Some((rl, ro, n)) if rl == l && (l != b'o' || ro == other) => {
                        run = Some((rl, ro, n + 1));
                    }
                    _ => {
                        if let Some(r) = run {
                            Self::print_run(r);
                        }
                        run = Some((l, other, 1));
                    }
                }
                t += 1;
            }
            if let Some(r) = run {
                Self::print_run(r);
            }
            crate::println!();
        }
    }

    fn print_run((l, other, n): (u8, u64, u64)) {
        if l == b'o' {
            crate::print!(" o{other}x{n}");
        } else {
            crate::print!(" {}x{n}", l as char);
        }
    }
}
