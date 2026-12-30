//! **A seeded system call driver with a shadow model** (milestone 752 (a seeded system call driver with a
//! shadow model), provisional; part (b) of
//! `nifeos/record:design/roadmap/0779-fuzz-the-surface-a-confined-process-can-reach.md`).
//!
//! From a seed, seven actor threads issue random capability operations through `system_call::invoke`.
//! The conductor models every capability table, rendezvous queue and the notification's word,
//! predicts each answer and each actor's whole table, and fails on the first mismatch. The witness,
//! actor 6, holds nothing: its every call must be refused `NoSuchSlot`, its table stay empty.
//! A seed always replays the same calls; `NIFE_SYSTEM_CALL_FUZZ_SEEDS=<first>:<count>` at build time
//! (`option_env!`) replaces the committed seeds. See nifeos/record:notes/fuzzing/the-system-call-driver.md.

//! # What the generator reaches
//!
//! Objects: two rendezvous, one notification, two single-page frames, and the Reply capabilities
//! `CALL` mints. Methods: `SEND`, `RECEIVE`, `SEND_CAPABILITY`, `RECEIVE_CAPABILITY`, `CALL`, `BADGE` on a
//! rendezvous; `REPLY`; `SIGNAL`, `WAIT`, `POLL`, `BIND` on the notification; `REVOKE` on a frame;
//! an unknown method on each; and `SYSTEM_CALL_CAPABILITY_DELETE`. The actors are kernel threads, not an EL0
//! program, so the trap entry is not exercised here.

//! # BUGS
//!
//! - `SYSTEM_CALL_CAPABILITY_DELETE` is driven through `sched::delete_current_capability`, not `system_call::dispatch`.
//! - Not generated: `REAP`, `SURVEY`, `MemoryRegion`, `AddressSpace`, `ThreadControlBlock`,
//!   `Timer`, `Interrupt`, `PageFrame::MAP` and `SLICE`, a bound notification, and death messages.
//! - An unexpected wake is caught, but possibly some steps after the operation that caused it.
//! - A kernel change that re-rolls a corpus seed's walk can leave it green with its defect still
//!   reachable.
//! - A seed replayed alone starts every slot at generation zero; in the suite it starts at the
//!   generations the seeds before it left. The calls are the same and only the keys differ, so a
//!   defect that needs a particular generation may not replay alone.
//!
//! Each is told in full in nifeos/record:notes/fuzzing/the-system-call-driver.md.

use core::sync::atomic::{AtomicU64, Ordering};

use memory_address_kinds::PhysicalMemoryAddress;
use moho_abi::Error;

use crate::arch::exceptions::TrapFrame;
use crate::capability_object::{Capability, Object, Rights};
use crate::sched::{self, RendezvousId};
use crate::testing::{
    BUDGET_EXPIRED_MARKER, EveryCoreTickBudget, WAIT_ON_EVERY_CORE_BACKSTOP_SECONDS,
    WAIT_ON_EVERY_CORE_SECONDS, wait_on_progress, wait_on_thread,
};
use crate::thread::{State, ThreadId, Wait, WaitRole};

const SLOTS: usize = moho_abi::CAPABILITY_TABLE_SLOTS as usize;
/// Six actors that are endowed, and the witness.
const ACTORS: usize = 7;
const WITNESS: usize = ACTORS - 1;
const EPS: usize = 2;
const FRAMES: usize = 2;
/// Operations per seed. A seed also ends early when every endowed actor is parked.
const STEPS: usize = 96;
/// The committed seeds: `0..SUITE_SEEDS`, each mixed through `splitmix` before use, then [`CORPUS`].
/// Chosen from the measured wall time (see the roadmap block); the weekly sweep runs thousands.
const SUITE_SEEDS: u64 = 32;
/// **Seeds kept because they found something**, syzkaller's corpus in one line. Seed 180 is the
/// first a 5,000-seed sweep found red under milestone 633 (an outside agent attacks the
/// confinement claim)'s patch, and seed 559 the first under the revocation-in-flight patch. A
/// change to `pick_op` or `endow`, or to any answer the model predicts, re-rolls every seed, and
/// the corpus is re-found with the roadmap block's replay table. A new finding's seed belongs here
/// with its reason. See nifeos/record:notes/fuzzing/the-system-call-driver.md.
const CORPUS: &[u64] = &[180, 559];
/// The sweep's guest-time cap: it stops between seeds once this has passed and says how far it
/// got, so a weekly run with a large count fits under the per-test budget
/// (`test_times::DEFAULT_BUDGET_SECONDS`, 90 s).
const SWEEP_SECONDS: u64 = 60;
const NO_CAPABILITY: u64 = moho_abi::rendezvous::NO_CAPABILITY;
/// A method number no object answers. `system_call::invoke` answers it `WrongObject`, as it does
/// another kind's method; through the dispatcher it would fault the caller (decision 1128 step 10).
const NO_METHOD: u64 = 99;

// ---------------------------------------------------------------------------------------------
// The generator.

fn splitmix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        splitmix(self.0)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
    /// A data word: mostly small, sometimes a value a receiver could misread (`NO_CAPABILITY`, an error
    /// code, the `BOUND` and `REPLY_DELIVERED` tags).
    fn word(&mut self) -> u64 {
        match self.below(8) {
            0 => NO_CAPABILITY,
            1 => (Error::NoSuchSlot as i64) as u64,
            2 => moho_abi::notification::BOUND,
            3 => moho_abi::rendezvous::REPLY_DELIVERED,
            4 => self.next(),
            _ => self.below(64),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The model.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Obj {
    Ep(usize),
    Note,
    Frame(usize),
    /// A Reply naming this actor.
    Reply(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct ModelCapability {
    obj: Obj,
    rights: u32,
    badge: u64,
}

impl ModelCapability {
    fn allows(&self, r: Rights) -> bool {
        self.rights & r.bits() == r.bits()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Park {
    Idle,
    Send {
        ep: usize,
        msg: [u64; 3],
        badge: u64,
    },
    SendCapability {
        ep: usize,
        data: u64,
        capability: Option<ModelCapability>,
        badge: u64,
    },
    /// Queued as a sender with its Reply staged.
    Call {
        ep: usize,
        msg: [u64; 2],
        badge: u64,
    },
    /// Collected; waiting for a `REPLY` that may never come (the server deleted the Reply). Only
    /// teardown ends that.
    AwaitReply,
    Recv {
        ep: usize,
        capability: bool,
    },
    Wait,
}

/// What an actor's call returns: `x0` as the system call layer's `Result`, and the registers the method
/// writes (`n` of `x1..x4`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Answer {
    r: Result<i64, Error>,
    regs: [u64; 4],
    n: usize,
}

impl Answer {
    const fn ok(v: i64) -> Self {
        Answer {
            r: Ok(v),
            regs: [0; 4],
            n: 0,
        }
    }
    const fn err(e: Error) -> Self {
        Answer {
            r: Err(e),
            regs: [0; 4],
            n: 0,
        }
    }
    /// A receive's five words, as `RECEIVE` and `RECEIVE_CAPABILITY` return them.
    fn msg(m: [u64; 5]) -> Self {
        Answer {
            r: Ok(m[0] as i64),
            regs: [m[1], m[2], m[3], m[4]],
            n: 4,
        }
    }
    fn matches(&self, real: &Answer) -> bool {
        self.r == real.r && self.regs[..self.n] == real.regs[..self.n]
    }
}

#[derive(Clone, Copy)]
struct Queue {
    v: [usize; ACTORS],
    n: usize,
}

impl Queue {
    const fn new() -> Self {
        Queue {
            v: [0; ACTORS],
            n: 0,
        }
    }
    fn push(&mut self, a: usize) {
        self.v[self.n] = a;
        self.n += 1;
    }
    fn pop(&mut self) -> Option<usize> {
        if self.n == 0 {
            return None;
        }
        let a = self.v[0];
        self.v.copy_within(1..self.n, 0);
        self.n -= 1;
        Some(a)
    }
}

struct Model {
    tables: [[Option<ModelCapability>; SLOTS]; ACTORS],
    /// Each slot's generation, as the kernel's table keeps it: every removal from the slot
    /// advances it, and a key names the slot only at the generation it holds now. The actors
    /// live for the whole test, so this outlives a seed; [`Model::start_over`] zeroes it for a
    /// fresh set of actors.
    generations: [[u64; SLOTS]; ACTORS],
    park: [Park; ACTORS],
    senders: [Queue; EPS],
    receivers: [Queue; EPS],
    word: u64,
    waiters: Queue,
    census: Census,
}

/// What a run reached, counted from the model, so a green run can say it went somewhere.
#[derive(Clone, Copy, Default, Debug)]
struct Census {
    calls: u64,
    refused: u64,
    parked: u64,
    delegated: u64,
    replied: u64,
    revoked: u64,
    /// A frame revoked while a copy of it was staged in a parked `SEND_CAPABILITY`.
    staged_frame_revoked: u64,
    /// A `SEND_CAPABILITY` or `CALL` that met a plain `RECEIVE`, on either order. Since §246 it installs
    /// nothing; the count says the case was reached.
    capability_to_plain_receive: u64,
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Invoke { slot: u64, method: u64, a: [u64; 3] },
    Delete { slot: u64 },
}

/// The model's verdict on one call: the caller's own answer (or `None`: it parks), and the answers
/// of the parked actors it wakes.
struct Verdict {
    me: Option<Answer>,
    woken: [Option<Answer>; ACTORS],
}

/// **The model lives in a static, not in `run_seed`'s frame** (milestone 754 (the capability table grows to 64 slots)). Its tables are
/// `ACTORS` times `SLOTS` capabilities, so doubling the kernel's table doubled it, and an unoptimised
/// build keeps a copy per by-value hop: with the model in `run_seed`'s frame the x86_64 boot stack's
/// high-water went from the suite's usual margin to 64,912 of 65,504 bytes, past the 61,440 gate in
/// `kernel/src/stack.rs`. One seed runs at a time, so one model is enough. Name provisional.
static FUZZ_MODEL: test_and_set_lock::SpinLock<Model> =
    test_and_set_lock::SpinLock::new(Model::new());

impl Model {
    const fn new() -> Self {
        Model {
            tables: [[None; SLOTS]; ACTORS],
            generations: [[0; SLOTS]; ACTORS],
            park: [Park::Idle; ACTORS],
            senders: [Queue::new(); EPS],
            receivers: [Queue::new(); EPS],
            word: 0,
            waiters: Queue::new(),
            census: Census {
                calls: 0,
                refused: 0,
                parked: 0,
                delegated: 0,
                replied: 0,
                revoked: 0,
                staged_frame_revoked: 0,
                capability_to_plain_receive: 0,
            },
        }
    }

    /// Back to [`Model::new`] for the next seed, in place: `*self = Model::new()` would build the
    /// value in this frame first. Every field is named so a new one cannot be left out. Each slot
    /// still occupied is emptied as the actors' [`Cmd::Clear`] empties it, so its generation
    /// advances; the generations themselves carry over, as the actors' tables do.
    fn reset(&mut self) {
        for a in 0..ACTORS {
            for s in 0..SLOTS {
                self.empty(a, s);
            }
        }
        let Model {
            tables,
            generations: _,
            park,
            senders,
            receivers,
            word,
            waiters,
            census,
        } = self;
        for t in tables.iter_mut() {
            t.fill(None);
        }
        park.fill(Park::Idle);
        senders.fill(Queue::new());
        receivers.fill(Queue::new());
        *word = 0;
        *waiters = Queue::new();
        *census = Census::default();
    }

    /// Every table empty at generation zero, for a fresh set of actors: the start of a test.
    fn start_over(&mut self) {
        for t in self.tables.iter_mut() {
            t.fill(None);
        }
        for g in self.generations.iter_mut() {
            g.fill(0);
        }
        self.reset();
    }

    /// The key actor `a`'s slot `s` answers to now.
    fn key(&self, a: usize, s: usize) -> u64 {
        key_of(self.generations[a][s], s)
    }

    /// The slot `key` names in actor `a`'s table, if it is occupied at the key's generation. A key
    /// from before the slot's last removal names nothing, as the kernel answers it `NoSuchSlot`.
    fn resolve(&self, a: usize, key: u64) -> Option<usize> {
        let s = (key & KEY_INDEX_MASK) as usize;
        (s < SLOTS
            && self.tables[a][s].is_some()
            && key >> KEY_INDEX_BITS == self.generations[a][s])
            .then_some(s)
    }

    /// Empty actor `a`'s slot `s`; a removal advances the slot's generation, an empty slot keeps it.
    fn empty(&mut self, a: usize, s: usize) {
        if self.tables[a][s].take().is_some() {
            self.generations[a][s] += 1;
        }
    }

    fn insert(&mut self, a: usize, c: ModelCapability) -> u64 {
        match self.tables[a].iter().position(Option::is_none) {
            Some(s) => {
                self.tables[a][s] = Some(c);
                self.key(a, s)
            }
            None => NO_CAPABILITY,
        }
    }

    fn capability(&self, a: usize, key: u64) -> Option<ModelCapability> {
        self.resolve(a, key).and_then(|s| self.tables[a][s])
    }

    /// File a capability an IPC delivered in actor `a`'s table: the first free slot at or above
    /// slot 1, because the kernel never files a delivery in slot 0 (nifeos/nife#4828,
    /// `deliver_capability`), so word 1 of a capability receive is never 0. A table with only
    /// slot 0 free is full for a delivery.
    fn deliver(&mut self, a: usize, c: ModelCapability) -> u64 {
        match self.tables[a][1..].iter().position(Option::is_none) {
            Some(s) => {
                let s = s + 1;
                self.tables[a][s] = Some(c);
                self.key(a, s)
            }
            None => NO_CAPABILITY,
        }
    }

    fn step(&mut self, a: usize, op: Op) -> Verdict {
        let mut v = Verdict {
            me: None,
            woken: [None; ACTORS],
        };
        match op {
            Op::Delete { slot } => {
                if let Some(s) = self.resolve(a, slot) {
                    self.empty(a, s);
                }
                v.me = Some(Answer::ok(0));
            }
            Op::Invoke {
                slot,
                method,
                a: args,
            } => {
                let capability = self.capability(a, slot);
                v.me = match capability {
                    None => Some(Answer::err(Error::NoSuchSlot)),
                    Some(capability) => {
                        self.invoke(a, slot, capability, method, args, &mut v.woken)
                    }
                };
                if matches!(capability, Some(c) if matches!(c.obj, Obj::Ep(_)))
                    && method == moho_abi::rendezvous::SEND_CAPABILITY
                    && !matches!(v.me, Some(Answer { r: Err(_), .. }))
                {
                    self.census.delegated += 1;
                }
            }
        }
        self.census.calls += 1;
        match v.me {
            None => self.census.parked += 1,
            Some(Answer { r: Err(_), .. }) => self.census.refused += 1,
            Some(_) => {}
        }
        v
    }

    fn invoke(
        &mut self,
        a: usize,
        slot: u64,
        capability: ModelCapability,
        method: u64,
        [a0, a1, a2]: [u64; 3],
        woken: &mut [Option<Answer>; ACTORS],
    ) -> Option<Answer> {
        match capability.obj {
            Obj::Ep(ep) => self.invoke_endpoint(a, ep, capability, method, [a0, a1, a2], woken),
            Obj::Reply(caller) => match method {
                moho_abi::reply::REPLY => {
                    if !capability.allows(Rights::WRITE) {
                        return refuse(Error::NotPermitted);
                    }
                    if self.park[caller] == Park::AwaitReply {
                        self.census.replied += 1;
                        self.park[caller] = Park::Idle;
                        // x2 is `NO_CAPABILITY`: a plain REPLY carries no capability, and since
                        // `REPLY_CAPABILITY` (§255 (each socket is its own capability)) every CALL
                        // returns x2, so the model holds the kernel to it.
                        woken[caller] = Some(Answer {
                            r: Ok(a0 as i64),
                            regs: [a1, moho_abi::rendezvous::NO_CAPABILITY, 0, 0],
                            n: 2,
                        });
                    }
                    // One-shot. The slot resolved to be invoked at all.
                    self.empty(a, (slot & KEY_INDEX_MASK) as usize);
                    Some(Answer::ok(0))
                }
                _ => refuse(Error::WrongObject),
            },
            Obj::Note => self.invoke_notification(a, capability, method, a0, woken),
            Obj::Frame(fr) => self.invoke_frame(fr, capability, method),
        }
    }

    /// An endpoint's methods: the rendezvous itself.
    fn invoke_endpoint(
        &mut self,
        a: usize,
        ep: usize,
        capability: ModelCapability,
        method: u64,
        [a0, a1, a2]: [u64; 3],
        woken: &mut [Option<Answer>; ACTORS],
    ) -> Option<Answer> {
        use moho_abi::rendezvous as r;
        match method {
            r::SEND => {
                if !capability.allows(Rights::WRITE) {
                    return refuse(Error::NotPermitted);
                }
                let msg = [a0, a1, a2, capability.badge, 0];
                match self.receivers[ep].pop() {
                    Some(receiver) => {
                        woken[receiver] = Some(self.deliver_plain(receiver, msg));
                        Some(Answer::ok(0))
                    }
                    None => {
                        self.senders[ep].push(a);
                        self.park[a] = Park::Send {
                            ep,
                            msg: [a0, a1, a2],
                            badge: capability.badge,
                        };
                        None
                    }
                }
            }
            r::RECEIVE | r::RECEIVE_CAPABILITY => {
                if !capability.allows(Rights::READ) {
                    return refuse(Error::NotPermitted);
                }
                let with_capability = method == r::RECEIVE_CAPABILITY;
                let Some(sender) = self.senders[ep].pop() else {
                    self.receivers[ep].push(a);
                    self.park[a] = Park::Recv {
                        ep,
                        capability: with_capability,
                    };
                    return None;
                };
                Some(self.collect(a, sender, with_capability, woken))
            }
            r::SEND_CAPABILITY => self.send_capability(a, ep, capability, [a0, a1, a2], woken),
            r::CALL => self.call(a, ep, capability, [a0, a1], woken),
            r::BADGE => {
                if !capability.allows(Rights::GRANT) {
                    return refuse(Error::NotPermitted);
                }
                if a0 == 0 {
                    return refuse(Error::InvalidArgument);
                }
                if capability.badge != 0 {
                    return refuse(Error::WrongState);
                }
                match self.insert(
                    a,
                    ModelCapability {
                        badge: a0,
                        ..capability
                    },
                ) {
                    NO_CAPABILITY => refuse(Error::TableFull),
                    s => Some(Answer::ok(s as i64)),
                }
            }
            _ => refuse(Error::WrongObject),
        }
    }

    /// `SEND_CAPABILITY`: delegate the capability in slot `a0`, narrowed to rights `a1`, with data word `a2`.
    fn send_capability(
        &mut self,
        a: usize,
        ep: usize,
        capability: ModelCapability,
        [a0, a1, a2]: [u64; 3],
        woken: &mut [Option<Answer>; ACTORS],
    ) -> Option<Answer> {
        if !capability.allows(Rights::WRITE) {
            return refuse(Error::NotPermitted);
        }
        let Some(src) = self.capability(a, a0) else {
            return refuse(Error::NoSuchSlot);
        };
        if !src.allows(Rights::GRANT) {
            return refuse(Error::NotPermitted);
        }
        let narrowed = (a1 as u32) & crate::capability_object::INTERFACE_RIGHTS.bits();
        if narrowed & !src.rights != 0 {
            return refuse(Error::NotPermitted);
        }
        let delegated = ModelCapability {
            obj: src.obj,
            rights: narrowed,
            badge: src.badge,
        };
        match self.receivers[ep].pop() {
            // Receiver-first: only a RECEIVE_CAPABILITY takes the capability (§246, see
            // `plain_receive`).
            Some(receiver) => {
                let s = match self.plain_receive(receiver) {
                    false => self.deliver(receiver, delegated),
                    true => 0,
                };
                self.park[receiver] = Park::Idle;
                woken[receiver] = Some(Answer::msg([a2, s, 0, capability.badge, 0]));
                Some(Answer::ok(0))
            }
            None => {
                self.senders[ep].push(a);
                self.park[a] = Park::SendCapability {
                    ep,
                    data: a2,
                    capability: Some(delegated),
                    badge: capability.badge,
                };
                None
            }
        }
    }

    /// `CALL`: words `a0` and `a1`, and a reply capability for the receiver.
    fn call(
        &mut self,
        a: usize,
        ep: usize,
        capability: ModelCapability,
        [a0, a1]: [u64; 2],
        woken: &mut [Option<Answer>; ACTORS],
    ) -> Option<Answer> {
        if !capability.allows(Rights::WRITE) {
            return refuse(Error::NotPermitted);
        }
        match self.receivers[ep].pop() {
            Some(receiver) if self.plain_receive(receiver) => {
                // §246: the words arrive and the caller is answered Gone.
                self.park[receiver] = Park::Idle;
                woken[receiver] = Some(Answer::msg([a0, a1, 0, capability.badge, 0]));
                return refuse(Error::Gone);
            }
            Some(receiver) => {
                let s = self.deliver(receiver, reply_of(a));
                self.park[receiver] = Park::Idle;
                woken[receiver] = Some(Answer::msg([a0, s, a1, capability.badge, reply_tag(s)]));
                self.park[a] = Park::AwaitReply;
            }
            None => {
                self.senders[ep].push(a);
                self.park[a] = Park::Call {
                    ep,
                    msg: [a0, a1],
                    badge: capability.badge,
                };
            }
        }
        None
    }

    /// A notification's methods. Only `SIGNAL` and `BIND` read an argument, `a0`.
    fn invoke_notification(
        &mut self,
        a: usize,
        capability: ModelCapability,
        method: u64,
        a0: u64,
        woken: &mut [Option<Answer>; ACTORS],
    ) -> Option<Answer> {
        use moho_abi::notification as n;
        match method {
            n::SIGNAL => {
                if !capability.allows(Rights::WRITE) {
                    return refuse(Error::NotPermitted);
                }
                if a0 != 0 {
                    match self.waiters.pop() {
                        Some(w) => {
                            self.park[w] = Park::Idle;
                            woken[w] = Some(Answer::ok(a0 as i64));
                        }
                        None => self.word |= a0,
                    }
                }
                Some(Answer::ok(0))
            }
            n::WAIT => {
                if !capability.allows(Rights::READ) {
                    return refuse(Error::NotPermitted);
                }
                if self.word != 0 {
                    Some(Answer::ok(core::mem::take(&mut self.word) as i64))
                } else {
                    self.waiters.push(a);
                    self.park[a] = Park::Wait;
                    None
                }
            }
            n::POLL => {
                if !capability.allows(Rights::READ) {
                    return refuse(Error::NotPermitted);
                }
                Some(Answer::ok(core::mem::take(&mut self.word) as i64))
            }
            n::BIND => {
                if !capability.allows(Rights::WRITE) {
                    return refuse(Error::NotPermitted);
                }
                // No actor holds a thread capability, so BIND reaches only its refusals.
                match self.capability(a, a0) {
                    None => refuse(Error::NoSuchSlot),
                    Some(_) => refuse(Error::WrongObject),
                }
            }
            _ => refuse(Error::WrongObject),
        }
    }

    /// A page frame's one method, `REVOKE`.
    fn invoke_frame(
        &mut self,
        fr: usize,
        capability: ModelCapability,
        method: u64,
    ) -> Option<Answer> {
        use moho_abi::page_frame as f;
        match method {
            f::REVOKE => {
                if !capability.allows(Rights::GRANT) {
                    return refuse(Error::NotPermitted);
                }
                // Every copy in every table goes, the invoker's too, and so does a copy staged
                // in a parked SEND_CAPABILITY.
                self.empty_every(|o| o == Obj::Frame(fr));
                self.census.revoked += 1;
                for p in self.park.iter_mut() {
                    if let Park::SendCapability { capability: c, .. } = p
                        && matches!(c, Some(c) if c.obj == Obj::Frame(fr))
                    {
                        *c = None;
                        self.census.staged_frame_revoked += 1;
                    }
                }
                Some(Answer::ok(0))
            }
            _ => refuse(Error::WrongObject),
        }
    }

    /// **Is the parked `receiver` in a plain `RECEIVE`?** The model's one statement of §246 (a
    /// plain `RECEIVE` never takes a capability), PROVISIONAL number, calef's ruling A of
    /// 2026-10-04 UTC: a `SEND_CAPABILITY` or `CALL` that meets a plain `RECEIVE` installs nothing,
    /// whichever side parked first. The sender-first half is in `collect`. Counted, so a green run
    /// says it was reached.
    fn plain_receive(&mut self, receiver: usize) -> bool {
        let plain = matches!(
            self.park[receiver],
            Park::Recv {
                capability: false,
                ..
            }
        );
        self.census.capability_to_plain_receive += u64::from(plain);
        plain
    }

    /// A plain `SEND` reaching a parked receiver of either kind.
    fn deliver_plain(&mut self, receiver: usize, m: [u64; 5]) -> Answer {
        let Park::Recv { capability, .. } = self.park[receiver] else {
            unreachable!("a queued receiver is parked receiving")
        };
        self.park[receiver] = Park::Idle;
        if capability {
            // Milestone 634 (a plain SEND received by RECEIVE_CAP never hands the receiver a sender-chosen
            // slot): x1 is NO_CAPABILITY unless a capability was installed.
            Answer::msg([m[0], NO_CAPABILITY, m[1], m[3], 0])
        } else {
            Answer::msg(m)
        }
    }

    /// Receiver `a` collects the parked `sender`.
    fn collect(
        &mut self,
        a: usize,
        sender: usize,
        with_capability: bool,
        woken: &mut [Option<Answer>; ACTORS],
    ) -> Answer {
        match self.park[sender] {
            Park::Send { msg, badge, .. } => {
                self.park[sender] = Park::Idle;
                woken[sender] = Some(Answer::ok(0));
                if with_capability {
                    Answer::msg([msg[0], NO_CAPABILITY, msg[1], badge, 0])
                } else {
                    Answer::msg([msg[0], msg[1], msg[2], badge, 0])
                }
            }
            Park::SendCapability {
                data,
                capability,
                badge,
                ..
            } => {
                self.park[sender] = Park::Idle;
                woken[sender] = Some(Answer::ok(0));
                if with_capability {
                    let s = match capability {
                        Some(c) => self.deliver(a, c),
                        None => NO_CAPABILITY,
                    };
                    Answer::msg([data, s, 0, badge, 0])
                } else {
                    // Milestone 633: a plain RECEIVE takes the data and drops the staged capability.
                    self.census.capability_to_plain_receive += 1;
                    Answer::msg([data, 0, 0, badge, 0])
                }
            }
            Park::Call { msg, badge, .. } => {
                self.park[sender] = Park::AwaitReply;
                if with_capability {
                    let s = self.deliver(a, reply_of(sender));
                    Answer::msg([msg[0], s, msg[1], badge, reply_tag(s)])
                } else {
                    // §246: a plain RECEIVE answers the caller Gone (see `plain_receive`).
                    self.census.capability_to_plain_receive += 1;
                    self.park[sender] = Park::Idle;
                    woken[sender] = Some(Answer::err(Error::Gone));
                    Answer::msg([msg[0], msg[1], 0, badge, 0])
                }
            }
            p => unreachable!("a queued sender is parked sending, not {p:?}"),
        }
    }

    /// Teardown: every parked actor is woken `Gone`, and the Replies naming a stranded caller are
    /// swept from every table (`sched::strand_reply_caller`).
    fn teardown(&mut self) -> [Option<Answer>; ACTORS] {
        let mut woken = [None; ACTORS];
        for a in 0..ACTORS {
            if self.park[a] != Park::Idle {
                woken[a] = Some(Answer::err(Error::Gone));
                if matches!(self.park[a], Park::Call { .. } | Park::AwaitReply) {
                    self.empty_every(|o| o == Obj::Reply(a));
                }
                self.park[a] = Park::Idle;
            }
        }
        woken
    }

    /// Empty every slot, in every table, whose object `matches`.
    fn empty_every(&mut self, matches: impl Fn(Obj) -> bool) {
        for a in 0..ACTORS {
            for s in 0..SLOTS {
                if self.tables[a][s].is_some_and(|c| matches(c.obj)) {
                    self.empty(a, s);
                }
            }
        }
    }
}

/// The bits of a key that hold its slot index, below the generation: the kernel's own mask.
const KEY_INDEX_MASK: u64 = crate::capability_object::KEY_INDEX_MASK;
const KEY_INDEX_BITS: u32 = KEY_INDEX_MASK.count_ones();

/// The key of slot `s` at `generation`, as the table mints it.
const fn key_of(generation: u64, s: usize) -> u64 {
    generation << KEY_INDEX_BITS | s as u64
}

/// The model's answer for a refused invocation, shared by every object's methods.
fn refuse(e: Error) -> Option<Answer> {
    Some(Answer::err(e))
}

fn reply_of(caller: usize) -> ModelCapability {
    ModelCapability {
        obj: Obj::Reply(caller),
        rights: Rights::WRITE.bits(),
        badge: 0,
    }
}

fn reply_tag(slot: u64) -> u64 {
    if slot == NO_CAPABILITY {
        0
    } else {
        moho_abi::rendezvous::REPLY_DELIVERED
    }
}

// ---------------------------------------------------------------------------------------------
// The actors.

#[derive(Clone, Copy)]
enum Cmd {
    Grant(Capability),
    Op(Op),
    /// Read back the table only.
    Look,
    /// Empty every slot, between seeds.
    Clear,
    Exit,
}

#[derive(Clone, Copy)]
struct Mail {
    seq: u64,
    cmd: Cmd,
    answer: Answer,
    /// The actor's table by slot number, each occupied slot with the key it answers to.
    table: [Option<(u64, Capability)>; SLOTS],
}

static MAIL: [test_and_set_lock::SpinLock<Mail>; ACTORS] = [const {
    test_and_set_lock::SpinLock::new(Mail {
        seq: 0,
        cmd: Cmd::Look,
        answer: Answer::ok(0),
        table: [None; SLOTS],
    })
}; ACTORS];
static DONE: [AtomicU64; ACTORS] = [const { AtomicU64::new(0) }; ACTORS];

fn actor(i: usize, doorbell: RendezvousId) {
    loop {
        let _ = sched::ipc_receive(doorbell);
        let (seq, cmd) = {
            let m = MAIL[i].lock();
            (m.seq, m.cmd)
        };
        let answer = match cmd {
            Cmd::Exit => {
                DONE[i].store(seq, Ordering::SeqCst);
                return;
            }
            Cmd::Grant(c) => match sched::grant(c) {
                Ok(s) => Answer::ok(s as i64),
                Err(_) => Answer::err(Error::OutOfMemory),
            },
            Cmd::Look => Answer::ok(0),
            Cmd::Clear => {
                // By each occupied slot's key, lowest first: a slot past generation zero does not
                // answer to its bare number.
                while let Some(key) = sched::with_current_capability_table(|t| {
                    t.iter().next().map(|(key, _)| key.bits())
                })
                .flatten()
                {
                    let _ = sched::delete_current_capability(key);
                }
                Answer::ok(0)
            }
            Cmd::Op(Op::Delete { slot }) => {
                // `system_call::dispatch`'s SYSTEM_CALL_CAPABILITY_DELETE arm, which ignores the result.
                let _ = sched::delete_current_capability(slot);
                Answer::ok(0)
            }
            Cmd::Op(Op::Invoke { slot, method, a }) => {
                let mut frame = TrapFrame::for_user_entry(0, 0, [0; 4]);
                let r = crate::system_call::invoke(&mut frame, slot, method, a[0], a[1], a[2]);
                Answer {
                    r,
                    regs: [frame.arg(1), frame.arg(2), frame.arg(3), frame.arg(4)],
                    n: 4,
                }
            }
        };
        // Written straight into the mail: a local copy of the table is several KiB in this
        // thread-stack frame, and an unoptimized build's copies of it reach past the guard page.
        {
            let mut m = MAIL[i].lock();
            m.answer = answer;
            m.table.fill(None);
            let table = &mut m.table;
            sched::with_current_capability_table(|t| {
                for (key, c) in t.iter() {
                    table[crate::capability_object::slot_index(key) as usize] =
                        Some((key.bits(), *c));
                }
            });
        }
        DONE[i].store(seq, Ordering::SeqCst);
    }
}

/// The objects one seed runs against, by their kernel names, so a real capability can be read back
/// as a model one.
struct World {
    region: u64,
    eps: [RendezvousId; EPS],
    note: sched::NotificationId,
    frames: [u64; FRAMES],
}

struct Stage {
    tids: [ThreadId; ACTORS],
    doorbells: [RendezvousId; ACTORS],
    seq: u64,
    /// The seed being run, for a wait that runs out before a [`Run`] holds it.
    seed: u64,
}

impl Stage {
    fn post(&mut self, a: usize, cmd: Cmd) -> u64 {
        self.seq += 1;
        {
            let mut m = MAIL[a].lock();
            m.seq = self.seq;
            m.cmd = cmd;
        }
        sched::ipc_send(self.doorbells[a], [0, 0, 0]);
        self.seq
    }

    fn finished(a: usize, seq: u64) -> bool {
        DONE[a].load(Ordering::SeqCst) == seq
    }

    /// Parked in a fuzzed operation, as opposed to idle on its doorbell.
    fn parked(&self, a: usize) -> bool {
        sched::thread_death_disposition(self.tids[a]).is_some_and(|d| {
            d.state == State::Blocked
                && !matches!(d.wait_on, Some(Wait::Rendezvous(ep, WaitRole::Receiver)) if ep == self.doorbells[a])
        })
    }

    /// The answer actor `a` last posted. Its table stays in [`MAIL`] and is read there, because a
    /// returned table is a copy of several KiB in every frame that holds it (milestone 754 (the capability table grows to 64 slots)).
    fn answer(a: usize) -> Answer {
        MAIL[a].lock().answer
    }

    /// Actor `a`'s scheduler state, `None` once it is gone.
    fn state(&self, a: usize) -> Option<State> {
        sched::thread_death_disposition(self.tids[a]).map(|d| d.state)
    }

    /// Wait until `done`, as [`crate::testing::wait_on_every_core`] does, except that a tick budget
    /// that runs out while actor `a` is runnable (`Ready` or `Running`) waits on to the backstop. A
    /// runnable actor was woken and is on its way; a lost wake leaves it `Blocked`, which still
    /// fails at the budget. Ticks are not an actor's progress: on a busy host both cores take their
    /// two seconds of ticks while a runnable actor reads back a few of its 64 slots, and it answers
    /// some seconds later.
    fn wait_on(&self, a: usize, mut done: impl FnMut() -> bool) -> Result<(), Expired> {
        let mut budget = EveryCoreTickBudget::new(
            (WAIT_ON_EVERY_CORE_SECONDS * crate::arch::timer::TICK_HERTZ) as u32,
            WAIT_ON_EVERY_CORE_BACKSTOP_SECONDS,
        );
        loop {
            if done() {
                return Ok(());
            }
            if budget.is_expired() {
                let state = self.state(a);
                if budget.is_past_backstop()
                    || !matches!(state, Some(State::Ready | State::Running))
                {
                    // One more look: the actor may have answered during the sample.
                    return if done() {
                        Ok(())
                    } else {
                        Err(Expired { budget, state })
                    };
                }
            }
            sched::yield_now();
        }
    }

    /// Run `cmd` on idle actor `a` and wait for it to finish (`Some`) or park (`None`).
    fn run(&mut self, a: usize, cmd: Cmd) -> Option<Answer> {
        let seq = self.post(a, cmd);
        if let Err(budget) = self.wait_on(a, || Self::finished(a, seq) || self.parked(a)) {
            panic!(
                "{BUDGET_EXPIRED_MARKER} seed {:#x}: actor {a} neither finished nor parked within the budget: {budget}",
                self.seed
            );
        }
        Self::finished(a, seq).then(|| Self::answer(a))
    }
}

/// A [`Stage::wait_on`] that ran out: the budget's last sample and the state the actor was in.
struct Expired {
    budget: EveryCoreTickBudget,
    state: Option<State>,
}

impl core::fmt::Display for Expired {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}; the actor was {:?}", self.budget, self.state)
    }
}

fn abstract_capability(
    c: &Capability,
    w: &World,
    tids: &[ThreadId; ACTORS],
) -> Option<ModelCapability> {
    let obj = match *c.object() {
        Object::Rendezvous(id, _) => Obj::Ep(w.eps.iter().position(|&e| e == id)?),
        Object::Notification(id) if id == w.note => Obj::Note,
        Object::PageFrame(phys, n) if n.get() == 1 => {
            Obj::Frame(w.frames.iter().position(|&f| f == phys.get())?)
        }
        Object::Reply(tid, _) => Obj::Reply(tids.iter().position(|&t| t == tid)?),
        _ => return None,
    };
    let badge = match *c.object() {
        Object::Rendezvous(_, b) => b,
        _ => 0,
    };
    Some(ModelCapability {
        obj,
        rights: c.rights().bits(),
        badge,
    })
}

fn real_capability(m: ModelCapability, w: &World) -> Capability {
    let rights = Rights::from_bits_truncate(m.rights);
    match m.obj {
        Obj::Ep(e) => {
            crate::capability_object::rendezvous_capability_badged(w.eps[e], rights, m.badge)
        }
        Obj::Note => crate::capability_object::notification_capability(w.note, rights),
        Obj::Frame(f) => crate::capability_object::page_frame_capability(
            PhysicalMemoryAddress::new(w.frames[f]),
            rights,
        ),
        Obj::Reply(_) => unreachable!("a Reply is never endowed"),
    }
}

/// One seed's run. `Err` is the first disagreement, worded for the failure message.
struct Run<'a> {
    seed: u64,
    step: usize,
    model: &'a mut Model,
    world: World,
    stage: &'a mut Stage,
}

macro_rules! mismatch {
    ($run:expr, $($arg:tt)*) => {
        panic!(
            "system call fuzzer: seed {:#x} step {}: {} (replay: NIFE_SYSTEM_CALL_FUZZ_SEEDS={}:1)",
            $run.seed, $run.step, format_args!($($arg)*), $run.seed
        )
    };
}

impl Run<'_> {
    /// [`check_table`](Self::check_table) on the table actor `a` last posted, read where it sits.
    fn check_mail_table(&self, a: usize, what: &dyn core::fmt::Debug) {
        let mail = MAIL[a].lock();
        self.check_table(a, &mail.table, what);
    }

    fn check_table(
        &self,
        a: usize,
        real: &[Option<(u64, Capability)>; SLOTS],
        what: &dyn core::fmt::Debug,
    ) {
        for s in 0..SLOTS {
            let got = real[s]
                .map(|(key, c)| (key, abstract_capability(&c, &self.world, &self.stage.tids)));
            let want = self.model.tables[a][s];
            let same = match (got, want) {
                (None, None) => true,
                (Some((key, Some(g))), Some(w)) => g == w && key == self.model.key(a, s),
                _ => false,
            };
            if !same {
                mismatch!(
                    self,
                    "after {what:?}, actor {a}'s slot {s} holds {:?} and the model says {want:?} at key {:#x}",
                    real[s],
                    self.model.key(a, s)
                );
            }
        }
    }

    fn check_woken(&mut self, woken: &[Option<Answer>; ACTORS], what: &dyn core::fmt::Debug) {
        for (b, want) in woken.iter().enumerate() {
            let Some(want) = want else { continue };
            let seq = MAIL[b].lock().seq;
            if let Err(budget) = self.stage.wait_on(b, || Stage::finished(b, seq)) {
                mismatch!(
                    self,
                    "{BUDGET_EXPIRED_MARKER} {what:?} should have woken actor {b} with {want:?}; it did not answer ({budget})"
                );
            }
            let got = Stage::answer(b);
            if !want.matches(&got) {
                mismatch!(
                    self,
                    "{what:?} woke actor {b} with {got:?}; the model says {want:?}"
                );
            }
            self.check_mail_table(b, what);
        }
    }

    /// It parked, and on the queue the model says: the right object, in the right role.
    fn check_parked_where(&self, a: usize, op: Op) {
        let e = |ep: usize| self.world.eps[ep];
        let want = match self.model.park[a] {
            Park::Send { ep, .. } | Park::SendCapability { ep, .. } => {
                Some(Wait::Rendezvous(e(ep), WaitRole::Sender))
            }
            Park::Call { ep, .. } => Some(Wait::Rendezvous(e(ep), WaitRole::Reply)),
            Park::Recv { ep, .. } => Some(Wait::Rendezvous(e(ep), WaitRole::Receiver)),
            Park::Wait => Some(Wait::Notification(self.world.note)),
            // Reply-parked on whichever rendezvous it called; the role is what is checkable.
            Park::AwaitReply => None,
            Park::Idle => unreachable!("a parked verdict leaves the actor parked"),
        };
        let got = sched::thread_death_disposition(self.stage.tids[a]).and_then(|d| d.wait_on);
        let ok = match want {
            Some(w) => got == Some(w),
            None => matches!(got, Some(Wait::Rendezvous(_, WaitRole::Reply))),
        };
        if !ok {
            mismatch!(
                self,
                "actor {a} {op:?} parked on {got:?}; the model has it as {:?}",
                self.model.park[a]
            );
        }
    }

    /// No actor the model holds parked may have answered.
    fn check_still_parked(&self) {
        for b in 0..ACTORS {
            if self.model.park[b] != Park::Idle {
                let seq = MAIL[b].lock().seq;
                if Stage::finished(b, seq) {
                    let got = Stage::answer(b);
                    mismatch!(
                        self,
                        "actor {b} answered {got:?} while the model holds it parked as {:?}",
                        self.model.park[b]
                    );
                }
            }
        }
    }

    fn one(&mut self, a: usize, op: Op) {
        let verdict = self.model.step(a, op);
        let what = (a, op);
        match (self.stage.run(a, Cmd::Op(op)), verdict.me) {
            (Some(got), Some(want)) => {
                if !want.matches(&got) {
                    mismatch!(
                        self,
                        "actor {a} {op:?} answered {got:?}; the model says {want:?}"
                    );
                }
                self.check_mail_table(a, &what);
            }
            (Some(got), None) => mismatch!(
                self,
                "actor {a} {op:?} answered {got:?}; the model says it parks as {:?}",
                self.model.park[a]
            ),
            (None, Some(want)) => {
                mismatch!(
                    self,
                    "actor {a} {op:?} parked; the model says it answers {want:?}"
                )
            }
            (None, None) => self.check_parked_where(a, op),
        }
        self.check_woken(&verdict.woken, &what);
        self.check_still_parked();
    }

    fn teardown(&mut self) {
        // Every idle actor's table, once more, before reclaiming the objects it names.
        for a in 0..ACTORS {
            if self.model.park[a] == Park::Idle {
                self.stage
                    .run(a, Cmd::Look)
                    .expect("an idle actor parked on a look");
                self.check_mail_table(a, &"the look before teardown");
            }
        }
        let woken = self.model.teardown();
        let region = self.world.region;
        // A reclaim waits on no one thread. No actor lives in the region, so the reclaim succeeds
        // or is refused for good. `wait_on_progress` gives up no sooner than two seconds of every
        // core's ticks, as `wait_on_every_core` did, and runs on while another thread can still
        // move.
        if let Err(budget) = wait_on_progress(WAIT_ON_EVERY_CORE_SECONDS, || {
            sched::reclaim_region(region).is_ok()
        }) {
            panic!(
                "{BUDGET_EXPIRED_MARKER} seed {:#x}: the fuzz region could not be reclaimed: {budget}",
                self.seed
            );
        }
        // Frames go with their region; the model forgets them so the comparison is about the rest.
        // Each frame capability leaves its slot once, by the reclaim or by the clear after it, so
        // its slot's generation advances once either way.
        self.model.empty_every(|o| matches!(o, Obj::Frame(_)));
        self.check_woken_after_teardown(&woken);
        for a in 0..ACTORS {
            let _ = self
                .stage
                .run(a, Cmd::Clear)
                .expect("an idle actor parked on a clear");
        }
    }

    fn check_woken_after_teardown(&mut self, woken: &[Option<Answer>; ACTORS]) {
        for (b, want) in woken.iter().enumerate() {
            let Some(want) = want else { continue };
            let seq = MAIL[b].lock().seq;
            if let Err(budget) = self.stage.wait_on(b, || Stage::finished(b, seq)) {
                mismatch!(
                    self,
                    "{BUDGET_EXPIRED_MARKER} teardown should have woken actor {b} with {want:?} ({budget})"
                );
            }
            let got = Stage::answer(b);
            if !want.matches(&got) {
                mismatch!(
                    self,
                    "teardown woke actor {b} with {got:?}; the model says {want:?}"
                );
            }
            // A frame cap may or may not survive its region's reclaim; that is not this oracle's.
            // The mail is rewritten by the actor's next command, so editing it in place is safe.
            let mut mail = MAIL[b].lock();
            for t in mail.table.iter_mut() {
                if matches!(t, Some((_, c)) if matches!(*c.object(), Object::PageFrame(..))) {
                    *t = None;
                }
            }
            self.check_table(b, &mail.table, &"teardown");
        }
    }
}

fn pick_op(rng: &mut Rng, m: &Model, a: usize) -> Op {
    use moho_abi::{notification as n, page_frame as f, rendezvous as r};
    // The key of the `k`th occupied slot, at its generation now. A bare number drawn below is a
    // key at generation zero, so once a slot has been emptied it is a stale key to that slot.
    let held = |k: usize| {
        let s = (0..SLOTS)
            .filter(|&s| m.tables[a][s].is_some())
            .nth(k)
            .unwrap();
        m.key(a, s)
    };
    let held_n = m.tables[a].iter().filter(|c| c.is_some()).count();
    let slot = if held_n > 0 && rng.chance(88) {
        held(rng.below(held_n as u64) as usize)
    } else if rng.chance(50) {
        rng.below(SLOTS as u64 + 4)
    } else {
        rng.next()
    };
    if rng.chance(4) {
        return Op::Delete { slot };
    }
    let any_slot = |rng: &mut Rng| {
        if held_n > 0 && rng.chance(80) {
            held(rng.below(held_n as u64) as usize)
        } else {
            rng.below(SLOTS as u64 + 2)
        }
    };
    let rights = |rng: &mut Rng| {
        if rng.chance(85) {
            rng.below(16)
        } else {
            rng.next()
        }
    };
    let unknown = rng.chance(4);
    let (method, a) = match m.capability(a, slot).map(|c| c.obj) {
        _ if unknown => (
            if rng.chance(50) {
                NO_METHOD
            } else {
                rng.next()
            },
            [0; 3],
        ),
        Some(Obj::Ep(_)) => match rng.below(13) {
            0..=2 => (r::SEND, [rng.word(), rng.word(), rng.word()]),
            3 | 4 => (r::RECEIVE, [0; 3]),
            5 | 6 => (r::SEND_CAPABILITY, [any_slot(rng), rights(rng), rng.word()]),
            7..=9 => (r::RECEIVE_CAPABILITY, [0; 3]),
            10 | 11 => (r::CALL, [rng.word(), rng.word(), 0]),
            _ => (
                r::BADGE,
                [
                    if rng.chance(15) {
                        0
                    } else {
                        1 + rng.below(1000)
                    },
                    0,
                    0,
                ],
            ),
        },
        Some(Obj::Reply(_)) => (moho_abi::reply::REPLY, [rng.word(), rng.word(), 0]),
        Some(Obj::Note) => match rng.below(8) {
            0..=2 => (
                n::SIGNAL,
                [
                    if rng.chance(15) {
                        0
                    } else {
                        1 << rng.below(64)
                    },
                    0,
                    0,
                ],
            ),
            3 | 4 => (n::WAIT, [0; 3]),
            5 | 6 => (n::POLL, [0; 3]),
            _ => (n::BIND, [any_slot(rng), 0, 0]),
        },
        Some(Obj::Frame(_)) => (f::REVOKE, [0; 3]),
        // An empty or out-of-range slot: any method, which must not matter.
        None => (rng.below(8), [rng.word(), rng.word(), rng.word()]),
    };
    Op::Invoke { slot, method, a }
}

fn endow(rng: &mut Rng, model: &mut Model, a: usize) -> [Option<ModelCapability>; 8] {
    let mut out = [None; 8];
    let mut k = 0;
    // Half the endowment is whole, so most calls get past the rights check and reach the
    // rendezvous; the other half is any non-empty subset, so every refusal is still reached.
    let rights = |rng: &mut Rng| {
        let r = rng.below(16) as u32;
        if r == 0 || rng.chance(50) {
            crate::capability_object::INTERFACE_RIGHTS.bits()
        } else {
            r
        }
    };
    for e in 0..EPS {
        for _ in 0..1 + rng.below(2) {
            let badge = if rng.chance(25) { 1 + rng.below(9) } else { 0 };
            out[k] = Some(ModelCapability {
                obj: Obj::Ep(e),
                rights: rights(rng),
                badge,
            });
            k += 1;
        }
    }
    if rng.chance(80) {
        out[k] = Some(ModelCapability {
            obj: Obj::Note,
            rights: rights(rng),
            badge: 0,
        });
        k += 1;
    }
    for f in 0..FRAMES {
        if rng.chance(45) {
            out[k] = Some(ModelCapability {
                obj: Obj::Frame(f),
                rights: rights(rng),
                badge: 0,
            });
            k += 1;
        }
    }
    for c in out.iter().flatten() {
        model.insert(a, *c);
    }
    out
}

fn run_seed(stage: &mut Stage, seed: u64) -> Census {
    stage.seed = seed;
    let mut rng = Rng(splitmix(seed));
    let region = crate::memory_region::create(8).expect("no region for the fuzz objects");
    let eps = [
        sched::create_rendezvous_from(region).expect("rendezvous 0"),
        sched::create_rendezvous_from(region).expect("rendezvous 1"),
    ];
    let note = sched::create_notification_from(region).expect("notification");
    let frames = core::array::from_fn(|_| {
        crate::memory_region::retype_run(region, 1)
            .expect("frame")
            .0
            .get()
    });
    let mut model = FUZZ_MODEL.lock();
    model.reset();
    let mut run = Run {
        seed,
        step: 0,
        model: &mut model,
        world: World {
            region,
            eps,
            note,
            frames,
        },
        stage,
    };

    for a in 0..WITNESS {
        let capabilities = endow(&mut rng, run.model, a);
        for c in capabilities.iter().flatten() {
            let capability = real_capability(*c, &run.world);
            let got = run
                .stage
                .run(a, Cmd::Grant(capability))
                .expect("a grant parked");
            assert!(got.r.is_ok(), "seed {seed:#x}: endowing actor {a} failed");
        }
    }

    let mut steps = 0;
    while steps < STEPS {
        let idle: [bool; ACTORS] = core::array::from_fn(|a| run.model.park[a] == Park::Idle);
        if !idle[..WITNESS].iter().any(|&i| i) {
            break; // every endowed actor is parked; only teardown moves them now
        }
        let a = if rng.chance(8) {
            WITNESS
        } else {
            let k = rng.below(idle[..WITNESS].iter().filter(|&&i| i).count() as u64) as usize;
            (0..WITNESS).filter(|&a| idle[a]).nth(k).unwrap()
        };
        let op = pick_op(&mut rng, run.model, a);
        run.step = steps;
        run.one(a, op);
        steps += 1;
    }
    run.step = steps;
    run.teardown();
    run.model.census
}

/// `NIFE_SYSTEM_CALL_FUZZ_SEEDS=<first>:<count>` from the build environment (the weekly sweep, or one
/// seed replayed), or `None` for the committed list.
fn sweep() -> Option<(u64, u64)> {
    let spec = option_env!("NIFE_SYSTEM_CALL_FUZZ_SEEDS")?;
    let parse = |s: &str| {
        let s = s.trim();
        match s.strip_prefix("0x") {
            Some(h) => u64::from_str_radix(h, 16).ok(),
            None => s.parse().ok(),
        }
    };
    let (first, count) = spec
        .split_once(':')
        .expect("NIFE_SYSTEM_CALL_FUZZ_SEEDS is <first>:<count>");
    Some((
        parse(first).expect("NIFE_SYSTEM_CALL_FUZZ_SEEDS: a bad first seed"),
        parse(count).expect("NIFE_SYSTEM_CALL_FUZZ_SEEDS: a bad count"),
    ))
}

fn tally(total: &mut Census, c: Census) {
    total.calls += c.calls;
    total.refused += c.refused;
    total.parked += c.parked;
    total.delegated += c.delegated;
    total.replied += c.replied;
    total.revoked += c.revoked;
    total.staged_frame_revoked += c.staged_frame_revoked;
    total.capability_to_plain_receive += c.capability_to_plain_receive;
}

/// **A seeded run of random system calls agrees with the shadow model on every answer and every
/// table** (milestone 752, provisional). See the module header for the oracle, the witness and the
/// replay.
///
/// Name: provisional (milestone 752's lane), as are the module's and `NIFE_SYSTEM_CALL_FUZZ_SEEDS`.
///
/// Falsification: replayable `system_tests/falsifications/user.system_call_fuzzer_tests.seeded_system_calls_agree_with_the_shadow_model.patch`
#[test_case]
fn seeded_system_calls_agree_with_the_shadow_model() {
    let cmd_region = crate::memory_region::create(ACTORS as u64 + 1).expect("no doorbell region");
    let doorbells: [RendezvousId; ACTORS] =
        core::array::from_fn(|_| sched::create_rendezvous_from(cmd_region).expect("doorbell"));
    for d in &DONE {
        d.store(0, Ordering::SeqCst);
    }
    let tids: [ThreadId; ACTORS] = core::array::from_fn(|i| {
        let bell = doorbells[i];
        sched::spawn(move || actor(i, bell)).expect("no actor thread")
    });
    FUZZ_MODEL.lock().start_over();
    let mut stage = Stage {
        tids,
        doorbells,
        seq: 0,
        seed: 0,
    };

    let hertz = crate::arch::timer::frequency();
    let start = crate::arch::timer::now();
    let mut total = Census::default();
    let mut ran = 0u64;
    match sweep() {
        None => {
            for seed in (0..SUITE_SEEDS).chain(CORPUS.iter().copied()) {
                tally(&mut total, run_seed(&mut stage, seed));
                ran += 1;
            }
            crate::println!("    system call fuzzer: seeds 0..{SUITE_SEEDS} and corpus {CORPUS:?}");
        }
        Some((first, count)) => {
            let cap = start + SWEEP_SECONDS * hertz;
            for seed in first..first.saturating_add(count) {
                if crate::arch::timer::now() > cap {
                    break;
                }
                tally(&mut total, run_seed(&mut stage, seed));
                ran += 1;
            }
            crate::println!(
                "    system call fuzzer: sweep of seeds {first}..{} ({ran} of {count} asked; a time cap \
                 of {SWEEP_SECONDS} s stops it early)",
                first + ran
            );
        }
    }
    let milliseconds = (crate::arch::timer::now() - start) * 1000 / hertz;
    crate::println!(
        "    system call fuzzer: {ran} seeds, {milliseconds} ms ({} seeds/s), {total:?}",
        (ran * 1000).checked_div(milliseconds).unwrap_or(0)
    );

    // A wait on one actor counts that actor's own ticks, which a host pause that stops the whole
    // guest does not advance. An actor blocked for good takes none and is reported at the 20 s
    // backstop.
    for (a, &t) in tids.iter().enumerate() {
        let seq = stage.post(a, Cmd::Exit);
        if let Err(budget) = wait_on_thread(t, || Stage::finished(a, seq)) {
            panic!("{BUDGET_EXPIRED_MARKER} actor {a} did not exit: {budget}");
        }
    }
    // Each thread's exit is what the wait is for; `wait_on_thread` says why a count read from the
    // reaped slot cannot end the wait early.
    for (a, &t) in tids.iter().enumerate() {
        if let Err(budget) = wait_on_thread(t, || !sched::is_thread_present(t)) {
            panic!("{BUDGET_EXPIRED_MARKER} actor {a}'s thread outlived the run: {budget}");
        }
    }
    // As the fuzz region's reclaim in `teardown`.
    if let Err(budget) = wait_on_progress(WAIT_ON_EVERY_CORE_SECONDS, || {
        sched::reclaim_region(cmd_region).is_ok()
    }) {
        panic!("{BUDGET_EXPIRED_MARKER} the doorbell region could not be reclaimed: {budget}");
    }
}
