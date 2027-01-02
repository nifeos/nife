//! **The benchmarks measured from EL0**, through the `os_primitives_benchmarker` program: a null
//! system call, a switch, IPC, the call/reply round trip, pipe throughput, mapping and spawning.
//!
//! Name: provisional (lane `maintainer/last-three-over-2000`, 2026-10-12 UTC), for the module and
//! the file.

use super::*;
use crate::user::report_watch::{self, Watched};

// Roles for the `os_primitives_benchmarker` EL0 program, chosen through `arg0`; they must match
// fixtures/src/os_primitives_benchmarker.rs.
const EL_YIELDER: u64 = 1;
const EL_CTX_SWITCH: u64 = 2;
const EL_IPC_SERVER: u64 = 3;
const EL_IPC_CLIENT: u64 = 4;
const EL_SPAWN: u64 = 6;
const EL_CALL_REPLY_SERVER: u64 = 7;
const EL_CALL_REPLY_CLIENT: u64 = 8;

/// `arg1` for the IPC client when it holds the cycle-counter grant: it reads the counter across its
/// timed loop and sends a second report. It must equal `IPC_CLIENT_READS_CYCLES` in
/// `fixtures/src/os_primitives_benchmarker.rs`; the two crates share no header.
const IPC_CLIENT_READS_CYCLES: u64 = 1;

/// The spawner's untyped budget, in pages: one child plus the shared code frame and scratch tables,
/// since children are destroyed LIFO and return their pages (§16 (object revocation: reclaim the
/// objects a process built)). See nifeos/record:notes/benchmarks/kernel-bench-harness.md.
const SPAWN_EL0_BUDGET: u64 = 64;

/// Spawn `os_primitives_benchmarker` in `role`, granting it `report` (slot 0) to answer on, and
/// supervised on `report` when `watched` so its death reaches the row ([`report_watch`]). Returns
/// its thread, or `None` if the initial ramdisk has no such program, and the row is skipped.
fn spawn_os_primitives_benchmarker(
    role: u64,
    report: sched::RendezvousId,
    watched: bool,
) -> Option<crate::thread::ThreadId> {
    let image = crate::trust::require_program("os_primitives_benchmarker")?;
    let tid = sched::spawn(move || {
        if watched {
            sched::supervise_current_thread(report, 0);
        }
        crate::user::run(
            image,
            crate::user::Spawn {
                arg0: role,
                arg1: 0,
                arg2: 0,
                grants: &[rendezvous_capability(report, Rights::WRITE)],
                maps: &[],
                windows: &[],
            },
        )
    })
    .expect("bench: could not spawn os_primitives_benchmarker");
    Some(tid)
}

/// Null system call latency, measured from EL0: the program self-times the cheapest `svc` and reports
/// `[ticks, iters]`. This is what lmbench measures. See
/// `fixtures/src/os_primitives_benchmarker.rs`.
/// What a shell-runnable bench program holds in slot 1, after its output in slot 0.
#[derive(Clone, Copy)]
enum SlotOne {
    /// Nothing.
    Empty,
    /// The read end of a pipe, as a stage of a pipeline holds its input.
    Input(sched::RendezvousId),
    /// A memory region the program builds from, as the shell's `--mem` hands one over.
    Budget(u64),
}

/// Spawn one of the programs a production shell also runs (`null_system_call`, `sink_producer`,
/// `sink_consumer`, `map_el0`), with the quiet-boot startup word so its row reads `bench: ...`.
/// Slot 0 is its output (`WRITE`), the layout the shell builds. It is supervised on `report`, the
/// rendezvous its row is relayed from, so a death before its end of stream fails the row
/// ([`report_watch`]); `report` is also its output unless it writes a pipe. Returns what the row
/// watches, or `None` when the initial ramdisk lacks the program.
fn spawn_shell_runnable_program(
    name: &'static str,
    output: sched::RendezvousId,
    report: sched::RendezvousId,
    slot_one: SlotOne,
) -> Option<Watched> {
    let image = crate::trust::require_program(name)?;
    let tid = sched::spawn(move || {
        sched::supervise_current_thread(report, 0);
        let output = rendezvous_capability(output, Rights::WRITE);
        let both = match slot_one {
            SlotOne::Empty => None,
            SlotOne::Input(input) => Some([output, rendezvous_capability(input, Rights::READ)]),
            SlotOne::Budget(region) => Some([
                output,
                crate::capability_object::memory_region_lending_capability(region),
            ]),
        };
        let only_output = [output];
        crate::user::run(
            image,
            crate::user::Spawn {
                arg0: primitive_benchmark_contract::QUIET_BOOT_STARTUP_WORD,
                arg1: 0,
                arg2: 0,
                grants: match &both {
                    Some(both) => both,
                    None => &only_output,
                },
                maps: &[],
                windows: &[],
            },
        )
    })
    .expect("bench: could not spawn a shell-runnable bench program");
    Some(Watched::new(name, tid))
}

/// Print the sink-contract text a bench program writes on `report` until its end of stream.
///
/// The program formats its own row (`bench: null_system_call <ticks> <iters>`); the kernel only
/// relays the bytes, so the row and the line a person gets at the shell cannot differ. A watched
/// program that dies first fails the bench, naming it ([`receive_or_fail`]).
fn relay_row(row: &str, report: sched::RendezvousId, watched: &mut [Watched]) {
    loop {
        let [w0, w1, w2, ..] = receive_or_fail(row, report, watched);
        let mut bytes = [0u8; moho_abi::byte_sink::MAXIMUM_INLINE_BYTES];
        match moho_abi::byte_sink::Message::decode(
            moho_abi::byte_sink::MessageWords::new(w0, w1, w2),
            &mut bytes,
        ) {
            Ok(moho_abi::byte_sink::Message::Bytes(n)) => {
                for &b in &bytes[..n] {
                    crate::print!("{}", b as char);
                }
            }
            Ok(moho_abi::byte_sink::Message::EndOfStream) | Err(_) => {
                return;
            }
        }
    }
}

/// The next message on `report`, or a panic naming the watched program that faulted or exited
/// before sending it. A panic is how a bench row fails: the run stops at once with the reason,
/// rather than waiting for a message no program is left to send until the job's time limit.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/bench-relay-dead-program.
fn receive_or_fail(row: &str, report: sched::RendezvousId, watched: &mut [Watched]) -> [u64; 5] {
    report_watch::receive(report, watched).unwrap_or_else(|died| panic!("bench: {row}: {died}"))
}

/// Wait, after the row's window has closed, for each watched program to exit, and free it; a
/// fault after the row was printed still fails the bench.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/bench-relay-dead-program.
fn collect_or_fail(row: &str, report: sched::RendezvousId, watched: &mut [Watched]) {
    if let Err(died) = report_watch::collect_exits(report, watched) {
        panic!("bench: {row}: {died}");
    }
}

pub(super) fn null_system_call_el0() {
    let report = sched::create_rendezvous();
    let window = TickWindow::open("null_system_call");
    let Some(program) =
        spawn_shell_runnable_program("null_system_call", report, report, SlotOne::Empty)
    else {
        window.close();
        println!("bench: null_system_call skipped (no null_system_call in the initial ramdisk)");
        return;
    };
    let watched = &mut [program];
    relay_row("null_system_call", report, watched);
    window.close();
    collect_or_fail("null_system_call", report, watched);
}

/// Returns once both programs have exited when `collect_peer` is true, because a peer left running
/// would take turns with the programs of the next row. With `collect_peer` false the yielder is
/// spawned unsupervised and not watched, as the bench boot had it before nifeos/nife#5619, which
/// the `behind_the_yielder` passes keep: a supervised thread that nobody collects would wait on
/// the report rendezvous.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5619-context-switch-peer-exits.
fn ctx_switch_row(collect_peer: bool) {
    let report = sched::create_rendezvous();
    // The peer first, so the timer always has something to switch to.
    let window = TickWindow::open("ctx_switch");
    let Some(yielder) = spawn_os_primitives_benchmarker(EL_YIELDER, report, collect_peer) else {
        window.close();
        println!("bench: ctx_switch skipped (no os_primitives_benchmarker in the initial ramdisk)");
        return;
    };
    let Some(switcher) = spawn_os_primitives_benchmarker(EL_CTX_SWITCH, report, true) else {
        window.close();
        return;
    };
    let mut watched = [
        Watched::new("os_primitives_benchmarker (yielder)", yielder),
        Watched::new("os_primitives_benchmarker (ctx_switch)", switcher),
    ];
    let watched: &mut [Watched] = if collect_peer {
        &mut watched
    } else {
        &mut watched[1..]
    };
    let [ticks, iters, ..] = receive_or_fail("ctx_switch", report, watched);
    window.close();
    println!("bench: ctx_switch {ticks} {iters}");
    collect_or_fail("ctx_switch", report, watched);
}

/// `ctx_switch_row` with the yielder collected: returns once both programs have exited, because a
/// peer left running would take turns with the programs of the next row.
pub(super) fn ctx_switch_el0() {
    ctx_switch_row(true);
}

/// `ctx_switch_row` leaving its peer running, the order the bench boot had before nifeos/nife#5619,
/// which the figures recorded before it carry: the `behind_the_yielder` passes use it.
///
/// Name: provisional, minted 2027-01-02 (UTC) by lane/5619-context-switch-peer-exits.
#[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
pub(super) fn ctx_switch_el0_leaving_peer() {
    ctx_switch_row(false);
}

/// IPC round-trip latency, measured from EL0 (lmbench's `lat_pipe`): a server and a client that
/// self-times SEND-then-RECEIVE. The server is spawned first so a request meets a waiting receiver.
/// Its gap to `ipc_rtt` is roughly the four `svc` traps per round trip.
///
/// Under `cycle_counter_grant` the client is also granted the cycle counter and reads it across the
/// same loop, and a `bench-probe: ipc_rtt_el0_cycles` line follows the row: the round trip in the
/// counter's own units, read rather than converted (milestone 101 (the L4 calibration)). The row itself does not change.
pub(super) fn ipc_rtt_el0() {
    let Some(image) = crate::trust::require_program("os_primitives_benchmarker") else {
        println!("bench: ipc_rtt skipped (no os_primitives_benchmarker in the initial ramdisk)");
        return;
    };
    let request = sched::create_rendezvous();
    let reply = sched::create_rendezvous();
    let report = sched::create_rendezvous();

    // Decided before anything is spawned: a granted read that traps kills the client, and the
    // report this function waits for would never come.
    #[cfg(feature = "cycle_counter_grant")]
    let cycle_refusal = el0_cycle_counter_refusal();
    #[cfg(feature = "cycle_counter_grant")]
    let reads_cycles = cycle_refusal.is_none();
    #[cfg(not(feature = "cycle_counter_grant"))]
    let reads_cycles = false;

    let window = TickWindow::open("ipc_rtt_el0");
    // Both are supervised on `report`: a dead server would leave the client blocked on its reply.
    // The server never exits, so only the client is collected once the row is printed.
    let server = sched::spawn(move || {
        sched::supervise_current_thread(report, 0);
        crate::user::run(
            image,
            crate::user::Spawn {
                arg0: EL_IPC_SERVER,
                arg1: 0,
                arg2: 0,
                grants: &[
                    rendezvous_capability(request, Rights::READ), // slot 0: RECEIVE requests
                    rendezvous_capability(reply, Rights::WRITE),  // slot 1: SEND replies
                ],
                maps: &[],
                windows: &[],
            },
        )
    })
    .expect("bench: could not spawn the ipc server");

    let client = sched::spawn(move || {
        sched::supervise_current_thread(report, 0);
        #[cfg(feature = "cycle_counter_grant")]
        if reads_cycles {
            sched::grant_cycle_counter_to_current();
        }
        crate::user::run(
            image,
            crate::user::Spawn {
                arg0: EL_IPC_CLIENT,
                arg1: if reads_cycles {
                    IPC_CLIENT_READS_CYCLES
                } else {
                    0
                },
                arg2: 0,
                grants: &[
                    rendezvous_capability(report, Rights::WRITE), // slot 0: report the result
                    rendezvous_capability(request, Rights::WRITE), // slot 1: SEND requests
                    rendezvous_capability(reply, Rights::READ),   // slot 2: RECEIVE replies
                ],
                maps: &[],
                windows: &[],
            },
        )
    })
    .expect("bench: could not spawn the ipc client");

    let watched = &mut [
        Watched::new("os_primitives_benchmarker (ipc client)", client),
        Watched::new("os_primitives_benchmarker (ipc server)", server),
    ];
    let [ticks, iters, ..] = receive_or_fail("ipc_rtt_el0", report, watched);
    window.close();
    println!("bench: ipc_rtt_el0 {ticks} {iters}");

    #[cfg(feature = "cycle_counter_grant")]
    match cycle_refusal {
        Some(why) => println!("bench-probe: ipc_rtt_el0_cycles unavailable ({why})"),
        None => {
            let [cycles, meaning, ..] = receive_or_fail("ipc_rtt_el0", report, watched);
            print_ipc_rtt_el0_cycles(cycles, meaning, ticks, iters);
        }
    }
    collect_or_fail("ipc_rtt_el0", report, &mut watched[..1]);
}

/// Call/reply round-trip latency, measured from EL0: a server and a client that self-times a
/// `CALL` and its `REPLY`, the service shape seL4's `Call` and `ReplyRecv` compare with (three
/// `svc` traps per round trip: the client's `CALL`, the server's `RECEIVE_CAPABILITY` and its
/// `REPLY`). The server is spawned first so a call meets a waiting receiver. Both programs are
/// supervised on `report`, since a dead server would leave the client blocked on its call; the
/// server never exits, so only the client is collected once the row is printed.
///
/// Name: provisional, minted 2026-12-31 (UTC) by lane/5568-call-reply-el0, for the function and the row.
pub(super) fn call_reply_el0() {
    let Some(image) = crate::trust::require_program("os_primitives_benchmarker") else {
        println!(
            "bench: call_reply_el0 skipped (no os_primitives_benchmarker in the initial ramdisk)"
        );
        return;
    };
    let endpoint = sched::create_rendezvous();
    let report = sched::create_rendezvous();
    let window = TickWindow::open("call_reply_el0");

    let server = sched::spawn(move || {
        sched::supervise_current_thread(report, 0);
        crate::user::run(
            image,
            crate::user::Spawn {
                arg0: EL_CALL_REPLY_SERVER,
                arg1: 0,
                arg2: 0,
                grants: &[rendezvous_capability(endpoint, Rights::READ)], // slot 0: RECEIVE requests
                maps: &[],
                windows: &[],
            },
        )
    })
    .expect("bench: could not spawn the call/reply server");

    let client = sched::spawn(move || {
        sched::supervise_current_thread(report, 0);
        crate::user::run(
            image,
            crate::user::Spawn {
                arg0: EL_CALL_REPLY_CLIENT,
                arg1: 0,
                arg2: 0,
                grants: &[
                    rendezvous_capability(report, Rights::WRITE), // slot 0: report the result
                    rendezvous_capability(endpoint, Rights::WRITE), // slot 1: CALL the server
                ],
                maps: &[],
                windows: &[],
            },
        )
    })
    .expect("bench: could not spawn the call/reply client");

    let watched = &mut [
        Watched::new("os_primitives_benchmarker (call/reply client)", client),
        Watched::new("os_primitives_benchmarker (call/reply server)", server),
    ];
    let [ticks, iters, ..] = receive_or_fail("call_reply_el0", report, watched);
    window.close();
    println!("bench: call_reply_el0 {ticks} {iters}");
    collect_or_fail("call_reply_el0", report, &mut watched[..1]);
}

/// Why the `ipc_rtt_el0` client cannot be given a cycle counter whose difference means anything,
/// or `None` when it can.
///
/// One core only, because aarch64 and riscv64 counters are per core and the client may move
/// between reads on a machine with more; `--real` and `board-image --bench` boot one. On aarch64
/// the core must have a running `PMCCNTR_EL0`. On riscv64 the kernel's counter must be the `cycle`
/// CSR itself, which proves firmware lets a lower mode read it. `x86_64`'s TSC is ambient.
#[cfg(feature = "cycle_counter_grant")]
pub(super) fn el0_cycle_counter_refusal() -> Option<&'static str> {
    if crate::smp::online_cpus().count() != 1 {
        return Some("more than one core online, and the cycle counters are per core");
    }
    #[cfg(target_arch = "aarch64")]
    if !crate::arch::timer::is_cycle_counter_grantable()
        || crate::arch::pmu::outcome() != crate::arch::pmu::CycleCounter::Running
    {
        return Some("this core has no running PMCCNTR_EL0 to grant");
    }
    #[cfg(target_arch = "riscv64")]
    if !crate::arch::pmu::counts_through_the_cycle_csr() {
        return Some(
            "the kernel's cycle counter is not the `cycle` CSR a granted U-mode read uses",
        );
    }
    None
}

/// Print the `ipc_rtt_el0` client's own cycle count: per round trip in hundredths, the raw inputs,
/// and cycles per tick over the same window, which should agree with the `cycles_per_tick` probe
/// earlier in the boot. A disagreement means the core's clock moved between the two (frequency
/// scaling), and this line, read across the loop itself, is the one to believe. A second line says
/// what the client's counter counts, as the client reported it. See
/// nifeos/record:notes/benchmarks/kernel-bench-harness.md.
#[cfg(feature = "cycle_counter_grant")]
fn print_ipc_rtt_el0_cycles(cycles: u64, meaning: u64, ticks: u64, iters: u64) {
    if cycles == 0 || cycles > u64::MAX / 200 {
        println!(
            "bench-probe: ipc_rtt_el0_cycles unavailable (the counter read {cycles} across the loop)"
        );
        return;
    }
    let per_iter = (cycles * 100).checked_div(iters).unwrap_or(0);
    let per_tick = (cycles * 100).checked_div(ticks).unwrap_or(0);
    println!(
        "bench-probe: ipc_rtt_el0_cycles {}.{:02} per round trip ({cycles} cycles over {iters} \
         iters; {}.{:02} per tick across the same {ticks} ticks)",
        per_iter / 100,
        per_iter % 100,
        per_tick / 100,
        per_tick % 100,
    );
    let means = match moho_abi::cycle_counter::CycleMeaning::from_word(meaning) {
        Some(moho_abi::cycle_counter::CycleMeaning::CoreCyclesUserAndKernel) => {
            "core cycles at EL0 and EL1 (PMCCNTR_EL0, PMCCFILTR_EL0 0)"
        }
        Some(moho_abi::cycle_counter::CycleMeaning::CoreCyclesEveryMode) => {
            "core cycles in every mode (the `cycle` CSR)"
        }
        Some(moho_abi::cycle_counter::CycleMeaning::ConstantRateReferenceCycles) => {
            "constant-rate reference cycles (the TSC), not core cycles"
        }
        None => "nothing: the client reported no meaning",
    };
    println!("bench-probe: ipc_rtt_el0_cycles_means {means}");
}

/// `a | b` throughput, measured from EL0: a producer with `WRITE` and a consumer with `READ` on one
/// endpoint, sixteen bytes a message, reported as `[ticks, bytes]`.
///
/// See notes/pipes.md, and nifeos/record:notes/benchmarks/kernel-bench-harness.md for the Unix comparison.
pub(super) fn sink_throughput() {
    let pipe = sched::create_rendezvous();
    let report = sched::create_rendezvous();

    let window = TickWindow::open("sink_throughput");
    // The producer is done before the consumer has relayed its last bytes, so its exit is
    // expected first; a fault in it still fails the row, as the consumer would wait on it forever.
    let Some(producer) =
        spawn_shell_runnable_program("sink_producer", pipe, report, SlotOne::Empty)
    else {
        window.close();
        println!("bench: sink_throughput skipped (no sink_producer in the initial ramdisk)");
        return;
    };
    let Some(consumer) =
        spawn_shell_runnable_program("sink_consumer", report, report, SlotOne::Input(pipe))
    else {
        window.close();
        println!("bench: sink_throughput skipped (no sink_consumer in the initial ramdisk)");
        return;
    };
    let watched = &mut [
        Watched::may_exit_first(producer.name, producer.tid),
        consumer,
    ];
    relay_row("sink_throughput", report, watched);
    window.close();
    collect_or_fail("sink_throughput", report, watched);
}

pub(super) fn map_el0() {
    let Some(region) = crate::memory_region::create(primitive_benchmark_contract::MAP_BUDGET_PAGES)
    else {
        println!("bench: map_el0 skipped (no budget)");
        return;
    };
    let report = sched::create_rendezvous();
    let window = TickWindow::open("map_el0");
    let Some(program) =
        spawn_shell_runnable_program("map_el0", report, report, SlotOne::Budget(region))
    else {
        window.close();
        println!("bench: map_el0 skipped (no map_el0 in the initial ramdisk)");
        return;
    };
    let watched = &mut [program];
    relay_row("map_el0", report, watched);
    window.close();
    collect_or_fail("map_el0", report, watched);
}

pub(super) fn spawn_el0() {
    let Some(image) = crate::trust::require_program("os_primitives_benchmarker") else {
        println!("bench: spawn_el0 skipped (no os_primitives_benchmarker in the initial ramdisk)");
        return;
    };
    let Some(region) = crate::memory_region::create(SPAWN_EL0_BUDGET) else {
        println!("bench: spawn_el0 skipped (no budget)");
        return;
    };
    let report = sched::create_rendezvous();
    let child_done = sched::create_rendezvous();
    let window = TickWindow::open("spawn_el0");
    let spawner = sched::spawn(move || {
        sched::supervise_current_thread(report, 0);
        crate::user::run(
            image,
            crate::user::Spawn {
                arg0: EL_SPAWN,
                arg1: 0,
                arg2: 0,
                grants: &[
                    rendezvous_capability(report, Rights::WRITE), // slot 0: report the result home
                    crate::capability_object::memory_region_lending_capability(region), // slot 1: the spawner's whole budget
                    rendezvous_capability(
                        child_done,
                        Rights::READ.union(Rights::WRITE).union(Rights::GRANT),
                    ), // slot 2: children signal done; spawner receives and delegates WRITE
                ],
                maps: &[],
                windows: &[],
            },
        )
    })
    .expect("bench: could not spawn the spawner");
    let watched = &mut [Watched::new("os_primitives_benchmarker (spawner)", spawner)];
    let [ticks, iters, ..] = receive_or_fail("spawn_el0", report, watched);
    window.close();
    println!("bench: spawn_el0 {ticks} {iters}");
    collect_or_fail("spawn_el0", report, watched);
}
