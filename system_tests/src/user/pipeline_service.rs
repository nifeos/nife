use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::*;
use crate::capability_object::{
    Capability, Rights, memory_region_lending_capability, page_frame_capability,
    rendezvous_capability, rendezvous_capability_badged,
};
use crate::sched::RendezvousId;

/// The `swish` binary's pipeline role (`components/src/swish.rs`).
const ROLE_PIPELINE: u64 = 3;

/// The VAs the shell hardcodes for its terminal pages. Must match components/src/swish.rs.
const OUT_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_00c0_0000,
    ))
    .start()
    .get();
const LINE_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_00b0_0000,
    ))
    .start()
    .get();

/// The budget the shell mints its pipes out of, and the region of the job it holds (milestone 933 (every job is built the way a supervised job is)).
/// Each pipeline and each job splits a region off this and gives it back, so one number covers a
/// script of several lines. A scripted shell is never reclaimed, so every page here is a frame the
/// suite keeps, which is why this is still near the 128 the boot once granted and not the boot's
/// `spawn_protocol::SHELL_BUDGET_PAGES`.
///
/// The pipeline and redirection roles use 208 (128 plus 80): the shell's heap and exit endpoint,
/// the pipe region, a fed line's relay and two held 60-page stage regions need about 202 to 204
/// pages, and 208 holds them. The timing role holds at most one native job and keeps its 128.
const SH_BUDGET_PAGES: u64 = 208;

/// The budget [`ROLE_TIMING`] creates: it holds at most one native job, so it keeps 128.
const TIMING_BUDGET_PAGES: u64 = 128;

/// Pages of stack below the one `run` maps: a shell needs more than a hand-sized program for
/// `spawn_fs_client`'s measured reason, and milestone 50 (pipes and redirection) added an array of
/// planned endowments it carries by value. It must stay level with `system_initializer`'s
/// `SHELL_STACK_PAGES`, twenty-eight, which that constant's own comment measures: a test wiring with
/// less headroom finds faults the boot does not have (nifeos/record:notes/pipes/the-boot.md).
const SHELL_EXTRA_STACK: usize = 27;

/// What the kernel holds of a scripted shell.
pub struct Wiring {
    /// The terminal rendezvous the shell `CALL`s. The test serves it.
    pub term: RendezvousId,
    /// Where the shell's printed bytes land, so the test can read them out.
    pub out_phys: u64,
}

/// The collected transcript. A static because the terminal service and the assertions are the
/// same thread and the buffer outlives one call; sized for the whole script with room to spare,
/// so a transcript that ran long is truncated rather than overrunning.
///
/// Eight kilobytes because scripts share shells rather than wire more: every scripted shell is a
/// live process whose frames are never reclaimed, and one more put `time_tests` over the frame
/// pool intermittently. Kernel `.bss` costs no frames.
static TRANSCRIPT: test_and_set_lock::SpinLock<[u8; 8192]> =
    test_and_set_lock::SpinLock::new([0; 8192]);
static WRITTEN: AtomicUsize = AtomicUsize::new(0);

/// Set while a scripted shell's [`transcript`] is being collected; [`watch_for_a_killed_stage`]
/// runs while it is.
static SCRIPT_RUNNING: AtomicBool = AtomicBool::new(false);

/// **Fail the test the moment a user thread dies under a scripted shell**, instead of a minute
/// later as a watchdog "lost-wakeup hang".
///
/// In the real boot `job_undertaker` sends `JOB_FAULTED` and the shell ends the line;
/// [`spawn_service_stub`] has no undertaker, so the line's other stages and the shell would wait
/// forever on a stage that will never write. No script here expects a fault, so any rise in
/// `USER_FAULTS` while a script runs is the failure, and the kill report above the panic names the
/// thread. A `yield_now` loop, as the kernel has no timed wait a test can take; it ends when the
/// transcript is collected or after `GIVE_UP_SECONDS`, so it never outlives the script into a test
/// that faults on purpose.
fn watch_for_a_killed_stage() {
    use crate::arch::exceptions::USER_FAULTS;
    const GIVE_UP_SECONDS: u64 = 300;
    let before = USER_FAULTS.load(Ordering::Acquire);
    let deadline = crate::arch::timer::now() + GIVE_UP_SECONDS * crate::arch::timer::frequency();
    while SCRIPT_RUNNING.load(Ordering::Acquire) && crate::arch::timer::now() < deadline {
        if USER_FAULTS.load(Ordering::Acquire) != before {
            // The count rises before the kill report prints, on the dying thread's core. A fifth of
            // a second lets the report finish, so the two do not interleave on the console.
            let quiet = crate::arch::timer::now() + crate::arch::timer::frequency() / 5;
            while crate::arch::timer::now() < quiet {
                crate::sched::yield_now();
            }
            panic!(
                "a user thread was killed while a scripted shell ran (its kill report is above). \
                 This stub progenitor has no undertaker to tell the shell, so the line would hang."
            );
        }
        crate::sched::yield_now();
    }
}

/// **Wire a scripted shell and the progenitor service behind it.**
///
/// The endowment is deliberately the interactive one, slot for slot, because a witness with a
/// wider endowment would be proving something about a shell nobody runs.
pub fn start() -> Option<Wiring> {
    start_with(ROLE_PIPELINE, 0, None, None)
}

/// **The same shell, told to time what it runs** (milestone 86): [`start`]'s four slots plus, when
/// `clock` is `Some`, a `PageFrame` with `READ` at slot 4 and a read-only mapping of it. Three
/// capability tables, not three code paths: a published page (`time` reports a duration), a blank
/// page (reads `UNKNOWN`, as on a machine with no believable RTC), and `None` (no capability and no
/// mapping, so the shell answers without touching the address a clock would be at). `READ` and no
/// `GRANT`, as the progenitor hands it: a witness with wider rights than the boot wiring would be
/// proving something about a shell nobody runs.
pub fn start_timing(clock: Option<u64>) -> Option<Wiring> {
    start_with(ROLE_TIMING, 0, None, clock)
}

/// The shell's timing role (`components/src/swish.rs`).
const ROLE_TIMING: u64 = 5;

/// Where the shell maps its own clock page, read-only. Must match `components/src/swish.rs`'s
/// `SH_CLOCK_VA` and `crates/system_initializer`'s. **Not** `date`'s `CLOCK_VA`: that is where a
/// *child* maps one, and the shell already has the terminal's output frame at that address.
const SH_CLOCK_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_00d0_0000,
    ))
    .start()
    .get();

/// **The same shell, one capability wider**: a directory at slot 4 and the page it shares with
/// the FS server (milestone 50's `>` and `<`).
///
/// This is what makes the pair of witnesses worth having. [`start`] and this call spawn the same
/// ELF from the same archive with the same four slots, and the only difference between a
/// `date > report.txt` that is refused and one that writes a file is whether slot 4 is
/// occupied. Neither behaviour is a branch in the program; both are facts about a capability table.
///
/// `dir` is `(the narrowed directory rendezvous, the physical frame it shares with the FS server)`,
/// which is what `fs_service::narrow_dir` hands back.
pub fn start_redirecting(dir: (RendezvousId, u64), rights: u64) -> Option<Wiring> {
    start_with(ROLE_REDIRECT, rights, Some(dir), None)
}

/// The shell's redirection role (`components/src/swish.rs`).
const ROLE_REDIRECT: u64 = 4;

/// Where an FS client maps the page it shares with the FS server (`fs_service`'s
/// `FILE_VA_CLIENT`, and `components/src/swish.rs`'s `FS_VA`).
const FS_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0060_0000,
    ))
    .start()
    .get();

fn start_with(
    role: u64,
    arg: u64,
    dir: Option<(RendezvousId, u64)>,
    clock: Option<u64>,
) -> Option<Wiring> {
    let Some(image) = program("swish") else {
        crate::println!("start_with: no swish in the archive");
        return None;
    };
    // **Kept for the boot, deliberately.** `spawn_service_stub` below is a kernel thread that loops
    // on `spawn_ep` forever, and nothing ends it, so reclaiming these would turn it into a busy
    // loop on a stale endpoint. They come from a region of their own so the three pages are charged
    // to the test that called this, rather than from the kernel's pool, whose 32-page chunk is
    // charged to whichever later test crosses its boundary.
    let Some(endpoints) = crate::memory_region::create(3) else {
        crate::println!("start_with: memory_region::create(3) for the endpoints refused");
        return None;
    };
    let term = crate::sched::create_rendezvous_from(endpoints).expect("no terminal rendezvous");
    let spawn_ep = crate::sched::create_rendezvous_from(endpoints).expect("no spawn rendezvous");
    let result = crate::sched::create_rendezvous_from(endpoints).expect("no result rendezvous");
    let budget_pages = if role == ROLE_TIMING {
        TIMING_BUDGET_PAGES
    } else {
        SH_BUDGET_PAGES
    };
    let Some(budget) = crate::memory_region::create(budget_pages) else {
        crate::println!("start_with: memory_region::create({budget_pages}) refused");
        return None;
    };
    // Both zeroed, so neither page starts with somebody else's bytes in it.
    let out_phys = match crate::memory::alloc_zeroed() {
        Some(f) => f,
        None => {
            crate::println!("start_with: memory::alloc_zeroed (out) refused");
            return None;
        }
    }
    .physical_address()
    .get();
    let line_phys = match crate::memory::alloc_zeroed() {
        Some(f) => f,
        None => {
            crate::println!("start_with: memory::alloc_zeroed (line) refused");
            return None;
        }
    }
    .physical_address()
    .get();
    WRITTEN.store(0, Ordering::SeqCst);
    SCRIPT_RUNNING.store(true, Ordering::Release);
    if crate::sched::spawn(watch_for_a_killed_stage).is_none() {
        crate::println!("start_with: spawn(watch_for_a_killed_stage) refused");
        return None;
    }

    // The progenitor first, so a shell that spawns before the service is listening merely blocks in
    // a rendezvous rather than failing.
    if crate::sched::spawn(move || spawn_service_stub(spawn_ep, result)).is_none() {
        crate::println!("start_with: spawn(spawn_service_stub) refused");
        return None;
    }

    let shell = crate::sched::spawn(move || {
        let (maps, n) = shell_mappings(out_phys, line_phys, dir, clock);
        let (grants, g, clock_slot) = shell_grants(term, spawn_ep, result, budget, dir, clock);
        run(
            image,
            Spawn {
                arg0: role,
                arg1: arg,
                arg2: clock_slot,
                grants: &grants[..g],
                maps: &maps[..n],
                windows: &[],
            },
        )
    });

    // Say why it was refused rather than return a bare `None`: only `sched::MAXIMUM_THREADS` can
    // refuse this spawn.
    // `dump_threads` goes with the line because the table is the whole diagnosis: a leak and a boot
    // that legitimately wants more threads are indistinguishable from the refusal alone. See
    // `sched::MAXIMUM_THREADS`, whose doc carries the measurement and the coupled constants.
    if shell.is_none() {
        crate::println!(
            "start_with: spawn(swish) refused; the thread table is full ({} of {} live). \
             See sched::MAXIMUM_THREADS.",
            crate::sched::thread_count(),
            crate::sched::MAXIMUM_THREADS,
        );
        crate::sched::dump_threads();
        return None;
    }

    Some(Wiring { term, out_phys })
}

/// The shell's mappings: its output and line pages, its extra stack, then the FS page and the
/// clock page when this wiring has them. Returns the array and how many entries are in use.
fn shell_mappings(
    out_phys: u64,
    line_phys: u64,
    dir: Option<(RendezvousId, u64)>,
    clock: Option<u64>,
) -> ([Mapping; 4 + SHELL_EXTRA_STACK], usize) {
    // The extra stack goes in as ordinary mappings below the one `run` maps, which is the
    // shape `spawn_fs_client` uses and for the same measured reason: a shell carries a path
    // stack, a parsed line and now an array of planned endowments, all by value.
    let mut maps = [Mapping {
        va: OUT_VA,
        phys: out_phys,
        flags: Flags::user_data(),
    }; 4 + SHELL_EXTRA_STACK];
    maps[1] = Mapping {
        va: LINE_VA,
        phys: line_phys,
        flags: Flags::user_read_only_data(),
    };
    for (k, m) in maps[2..2 + SHELL_EXTRA_STACK].iter_mut().enumerate() {
        m.va = USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES;
        m.phys = crate::memory::alloc()
            .expect("no frame for the shell's stack")
            .physical_address()
            .get();
        m.flags = Flags::user_data();
    }
    // The optional pages last, so a shell wired without either maps exactly what it did before
    // and the count is the only difference between the wirings.
    let mut n = 2 + SHELL_EXTRA_STACK;
    if let Some((_, file_shared)) = dir {
        maps[n] = Mapping {
            va: FS_VA,
            phys: file_shared,
            flags: Flags::user_data(),
        };
        n += 1;
    }
    if let Some(phys) = clock {
        // **`user_read_only_data`, and that is the read rung of DECISIONS §43 (reading the clock is a page) rather than tidiness**: a
        // shell that could write this page could set the wall clock, and the whole argument for
        // it holding one at all is that reading is not that.
        maps[n] = Mapping {
            va: SH_CLOCK_VA,
            phys,
            flags: Flags::user_read_only_data(),
        };
        n += 1;
    }
    (maps, n)
}

/// The shell's capability table, in slot order. Returns the array, how many slots are in use,
/// and the clock's slot (0 for none).
fn shell_grants(
    term: RendezvousId,
    spawn_ep: RendezvousId,
    result: RendezvousId,
    budget: u64,
    dir: Option<(RendezvousId, u64)>,
    clock: Option<u64>,
) -> ([Capability; 6], usize, u64) {
    // Filled in the order the shell's own constants name, because a `Spawn` fills a capability
    // table from zero: slot 0 the terminal, 1 the spawn channel, 2 the result channel, 3 the
    // budget, then whichever of the directory and the clock this wiring has.
    let mut grants = [rendezvous_capability(term, Rights::WRITE); 6];
    grants[1] = rendezvous_capability(spawn_ep, Rights::WRITE);
    grants[2] = rendezvous_capability(result, Rights::READ);
    grants[3] = memory_region_lending_capability(budget);
    let mut g = 4;
    if let Some((dir_ep, _)) = dir {
        grants[g] = rendezvous_capability(dir_ep, Rights::WRITE);
        g += 1;
    }
    // **The slot the clock landed in, handed over in `arg2`**, which is the same thing both
    // inits do and for the same reason: the number moves with what else this wiring granted, and
    // a shell that guessed would probe some other object and map a page that is not a clock.
    // Zero means none, and zero can never be a clock because slot 0 is the terminal everywhere.
    let mut clock_slot = 0u64;
    if let Some(phys) = clock {
        grants[g] = page_frame_capability(phys, Rights::READ);
        clock_slot = g as u64;
        g += 1;
    }
    (grants, g, clock_slot)
}

/// **Serve the terminal until the shell says it is finished**, collecting everything it printed.
///
/// One `Operation::WRITE` at a time, replied the way the real line discipline replies (the byte
/// count), because the shell blocks on that reply and a test that answered differently would be
/// testing a terminal nobody has.
pub fn transcript(w: &Wiring, sentinel: &[u8], out: &mut [u8]) -> usize {
    loop {
        let m = crate::sched::inter_process_communication_receive_capability(w.term);
        let (w0, slot) = (m[0], m[1]);
        let crate::capability_object::Object::Reply(..) = *crate::sched::current_capability(slot)
            .expect("the shell's terminal write carried no reply capability")
            .object()
        else {
            panic!("the shell sent the terminal something that was not a CALL");
        };
        let n = moho_abi::terminal::len(w0);
        if moho_abi::terminal::operation(w0) == moho_abi::terminal::Operation::WRITE {
            let mut buf = TRANSCRIPT.lock();
            let at = WRITTEN.load(Ordering::SeqCst);
            let n = n.min(buf.len().saturating_sub(at));
            for i in 0..n {
                // SAFETY: the shell's output page, mapped read/write into it and named here
                // through the direct map; `n` is bounded by the page and by the buffer.
                buf[at + i] = unsafe {
                    core::ptr::read_volatile(
                        (mmu::phys_to_virt(w.out_phys) + i as u64) as *const u8,
                    )
                };
            }
            WRITTEN.store(at + n, Ordering::SeqCst);
        }
        crate::sched::ipc_reply(slot, [n as u64, 0]).expect("consume the one-shot reply");

        let done = {
            let buf = TRANSCRIPT.lock();
            let len = WRITTEN.load(Ordering::SeqCst);
            len >= sentinel.len() && buf[len - sentinel.len()..len] == *sentinel
        };
        if done {
            SCRIPT_RUNNING.store(false, Ordering::Release);
            let buf = TRANSCRIPT.lock();
            let len = WRITTEN.load(Ordering::SeqCst).min(out.len());
            out[..len].copy_from_slice(&buf[..len]);
            return len;
        }
    }
}

/// **The text the shell printed in response to `line`**, up to but not including the next
/// prompt.
///
/// The transcript is echoed prompts and answers, so slicing it this way is what lets an
/// assertion name the command it is about instead of counting lines. It lives here rather than
/// in one test module because both witnesses (the pipeline script and the redirection script)
/// read their transcripts the same way, and a second copy would be a second thing to keep true.
pub fn answer<'a>(t: &'a [u8], line: &[u8]) -> &'a [u8] {
    let mut needle = [0u8; 64];
    needle[0] = b'$';
    needle[1] = b' ';
    needle[2..2 + line.len()].copy_from_slice(line);
    needle[2 + line.len()] = b'\n';
    let needle = &needle[..3 + line.len()];
    let start = t
        .windows(needle.len())
        .position(|w| w == needle)
        .unwrap_or_else(|| {
            panic!(
                "the shell never ran {:?}. transcript:\n{}",
                core::str::from_utf8(line).unwrap(),
                core::str::from_utf8(t).unwrap_or("<not utf-8>"),
            )
        })
        + needle.len();
    let rest = &t[start..];
    let end = rest
        .windows(2)
        .position(|w| w == b"$ ")
        .unwrap_or(rest.len());
    &rest[..end]
}

/// Parse `wc`'s three numbers out of what the shell printed for it. `wc` prints
/// `lines words bytes` and a newline; the caller strips the shell's two-space prefix.
pub fn counts(said: &[u8]) -> (u64, u64, u64) {
    let text = core::str::from_utf8(said).expect("wc printed non-UTF-8");
    let mut it = text.split_ascii_whitespace().map(|w| {
        w.parse::<u64>()
            .unwrap_or_else(|_| panic!("wc printed {text:?}, which is not three numbers"))
    });
    let (l, w, b) = (
        it.next().expect("no line count"),
        it.next().expect("no word count"),
        it.next().expect("no byte count"),
    );
    assert!(
        it.next().is_none(),
        "wc printed more than three numbers: {text:?}"
    );
    (l, w, b)
}

/// **The progenitor, as the shell sees it**: the spawn protocol, including milestone 50's two
/// delegated capabilities.
///
/// The operators add only this: receive a rendezvous, and put it where the result rendezvous would
/// have gone. Nothing decides what is behind it, because nothing here can find out. A declared
/// second stream is received with its badge and placed at `moho_abi::grant::DIAGNOSTICS_SLOT` by
/// `grant_at`, and a held job with no sink gets a badged copy of its exit endpoint under its own
/// label on slot 0, so a relay's READY reaches the shell with the relay's badge. Not
/// implemented: a directory grant (`Wiring::directory_grant`, milestone 31 (a capability shell:
/// designation is authorization) phase 3), whose two data messages and grant page this stub does
/// not drain, so a line setting that bit would desync the count of delegated capabilities;
/// `script/swish-check` covers it. A pipeline tail's `Wiring::screen` bit is a quiet-output flag on
/// a held job, and no capability follows it.
///
/// # BUGS
///
/// - A held job (milestone 933) is supervised on the shell's endpoint, and this stub cannot reap
///   its corpse: the thread is a kernel one, outside any region the shell destroys. Each keeps its
///   address space and stack for the boot (`SUITE_PAGE_FRAME_BUDGET`'s comment).
fn spawn_service_stub(spawn_ep: RendezvousId, result: RendezvousId) -> ! {
    loop {
        let m = crate::sched::ipc_receive(spawn_ep);
        let (w0, w1, w2) = (m[0], m[1], m[2]);
        // The shell says a job it held is gone (milestone 933). The stub kept no window for it and
        // answers nothing, as the real progenitor does.
        if program_table::spawn_protocol::released_label(w0, w2).is_some() {
            continue;
        }
        let prog = program_table::Program::from_id(program_table::spawn_protocol::program_id(w0));
        let arg = program_table::spawn_protocol::program_argument(w1);
        let wiring = program_table::spawn_protocol::wiring(w2);

        // In the protocol's order. A capability received but never expected, or expected and
        // never sent, deadlocks both sides, which is why the order is the contract.
        //
        let held_exit = wiring.held.then(|| take_held(spawn_ep)).flatten();
        let label = NEXT_LABEL.fetch_add(1, Ordering::Relaxed);
        let sink = if wiring.sink {
            take_rendezvous(spawn_ep)
        } else {
            None
        };
        let source = if wiring.source {
            take_rendezvous(spawn_ep)
        } else {
            None
        };
        // A declared second stream is received with its badge and placed in the child at
        // `DIAGNOSTICS_SLOT` by its own thread's `grant_at`, since a `Spawn` fills from zero and
        // cannot name slot eight. Receiving keeps the two sides in lockstep.
        let diagnostics = if wiring.diagnostics {
            take_rendezvous(spawn_ep)
        } else {
            None
        };
        // A `--mem` grant is received and dropped: no stage of the pipeline script asks for
        // one, and receiving it anyway is what keeps the two sides in lockstep if one ever
        // does. `user/src/system_initializer.rs` is where a budget actually reaches a child.
        if program_table::spawn_protocol::memory_grant_pages(w2) > 0 {
            let m = crate::sched::inter_process_communication_receive_capability(spawn_ep);
            let _ = crate::sched::delete_current_capability(m[1]);
        }

        let image = prog.and_then(|p| program(p.name()));
        let started = match image {
            Some(image) => {
                // The argument goes in `arg1`, not `arg0`, where both real inits put it
                // (`thread_control_block_start(tcb, 0, arg, 0, 0)`) and where
                // `components/src/least_authority_demo.rs` reads it.
                crate::sched::spawn(move || {
                    // Supervised on the shell's exit endpoint with this job's label, so its exit
                    // reaches the shell as a death message, as a held job's does at the prompt.
                    if let Some(exit) = held_exit {
                        crate::sched::supervise_current_thread(exit, label);
                    }
                    if let Some((ep, badge)) = diagnostics {
                        crate::sched::grant_at(
                            moho_abi::grant::DIAGNOSTICS_SLOT,
                            endpoint_capability(ep, badge, Rights::WRITE),
                        )
                        .expect("the diagnostic slot was already occupied");
                    }
                    // Slot 0 is the output: the sink the shell delegated, a badged copy of the
                    // held exit endpoint under this job's label when a held job has no sink, or the
                    // result rendezvous. Slot 1 is the input source when there is one.
                    let out = match (sink, held_exit) {
                        (Some((ep, badge)), _) => endpoint_capability(ep, badge, Rights::WRITE),
                        (None, Some(exit)) => {
                            rendezvous_capability_badged(exit, Rights::WRITE, label)
                        }
                        (None, None) => rendezvous_capability(result, Rights::WRITE),
                    };
                    let src = source
                        .map(|(ep, badge)| endpoint_capability(ep, badge, Rights::READ));
                    match src {
                        Some(src) => run(
                            image,
                            Spawn {
                                arg0: 0,
                                arg1: arg,
                                arg2: 0,
                                grants: &[out, src],
                                maps: &[],
                                windows: &[],
                            },
                        ),
                        None => run(
                            image,
                            Spawn {
                                arg0: 0,
                                arg1: arg,
                                arg2: 0,
                                grants: &[out],
                                maps: &[],
                                windows: &[],
                            },
                        ),
                    }
                })
                .is_some()
            }
            None => false,
        };

        // A redirected child's answer goes somewhere else, so the shell has nothing to read and the
        // progenitor owes it an ack. Unredirected, the child's own message is the shell's single
        // read.
        if wiring.held {
            answer_held(result, started.then_some(label));
        } else if wiring.sink {
            crate::sched::ipc_send(
                result,
                [
                    if started {
                        program_table::spawn_protocol::SPAWN_OK
                    } else {
                        program_table::spawn_protocol::SPAWN_FAILED
                    },
                    0,
                    0,
                ],
            );
        } else if !started {
            crate::sched::ipc_send(result, [program_table::spawn_protocol::SPAWN_FAILED, 0, 0]);
        }
    }
}

/// **Take a held job's region and exit** (milestone 933) and answer with the exit endpoint. The
/// region is dropped, since the stub builds nothing from it and the shell destroys an empty one; the
/// exit endpoint is what the job answers on and dies on, so the shell reads it as it does at the
/// prompt.
fn take_held(spawn_ep: RendezvousId) -> Option<RendezvousId> {
    let region = crate::sched::inter_process_communication_receive_capability(spawn_ep);
    let _ = crate::sched::delete_current_capability(region[1]);
    take_rendezvous(spawn_ep).map(|(id, _)| id)
}

/// **A capability for `ep` with `rights`, carrying `badge` when it is not zero**: the stub's copy
/// of the real progenitor's badged delegation, for a sink or source the shell delegated and for a
/// declared second stream placed at `DIAGNOSTICS_SLOT`.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5385-swish-feed-relay.
fn endpoint_capability(ep: RendezvousId, badge: u64, rights: Rights) -> Capability {
    if badge == 0 {
        rendezvous_capability(ep, rights)
    } else {
        rendezvous_capability_badged(ep, rights, badge)
    }
}

/// **A held job's one answer**: the label and then a capability standing in for the thread control
/// block, which a foreground shell deletes unread; or the failure sentinel when it did not start.
fn answer_held(result: RendezvousId, label: Option<u64>) {
    match label {
        Some(label) => {
            crate::sched::ipc_send(result, [program_table::spawn_protocol::SPAWN_OK, label, 0]);
            crate::sched::inter_process_communication_send_capability(
                result,
                0,
                rendezvous_capability(result, Rights::WRITE),
                0,
            );
        }
        None => crate::sched::ipc_send(result, [program_table::spawn_protocol::SPAWN_FAILED, 0, 0]),
    }
}

/// The label the next held job's death carries. Never `0`, which is "not a death".
static NEXT_LABEL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);

/// Take one delegated capability and read the rendezvous and its badge out of it. The slot is
/// dropped straight away: what the progenitor needs is the *name* of the rendezvous and, for a
/// diagnostics copy, its badge, and holding the capability afterwards would fill a capability table
/// over a long session for nothing.
fn take_rendezvous(ep: RendezvousId) -> Option<(RendezvousId, u64)> {
    let m = crate::sched::inter_process_communication_receive_capability(ep);
    let slot = m[1];
    let capability = crate::sched::current_capability(slot).ok()?;
    let _ = crate::sched::delete_current_capability(slot);
    match *capability.object() {
        crate::capability_object::Object::Rendezvous(id, badge) => Some((id, badge)),
        _ => None,
    }
}
