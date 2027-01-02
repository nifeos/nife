//! **The bench boot**: every benchmark, in the fixed order a baseline is read in, then a halt.
//!
//! Name: provisional (lane `maintainer/last-three-over-2000`, 2026-10-12 UTC), for the module and
//! the file.

use super::*;

/// Run the benchmarks and halt: every one, or with `filesystem_rows_only` the filesystem rows alone
/// (milestone 1133 (filesystem operations on one ext4 volume, through nife and through Linux)),
/// which is the instrument of the comparison with Linux and needs none of the primitives.
pub fn run() -> ! {
    #[cfg(all(feature = "round_trip_division", target_arch = "riscv64"))]
    if core::hint::black_box(true) {
        division()
    }
    // A `const`, not a `cfg` on the other path, so every row stays compiled and referenced.
    if cfg!(feature = "filesystem_rows_only") {
        filesystem_rows();
    }
    every_row()
}

/// The filesystem rows: `fs_read` wires the service the other two reuse.
fn filesystem_rows() -> ! {
    println!();
    println!("bench: cntfrq {}", crate::arch::timer::frequency());
    fs_read();
    fs_throughput();
    fs_operations();
    println!("bench: done");
    crate::arch::halt(crate::arch::HaltReason::measurement_boot());
}

/// Run every benchmark and halt. Never returns, never semihosts (see the module doc).
///
/// `ipc_stack_depth` runs first, so nothing earlier in the suite is on a stack it reads; it is off
/// in every timing build, and the rows after it are not results with it on.
fn every_row() -> ! {
    println!();
    println!("bench: cntfrq {}", crate::arch::timer::frequency());
    // Which E3 image this is; nothing else on a card says. A probe, never a row.
    #[cfg(feature = "fastpath_pad")]
    {
        let [units, shift] = *core::hint::black_box(&crate::fastpath_pad::BUILD);
        println!("bench-probe: fastpath_pad units {units} shift {shift}");
    }

    #[cfg(feature = "ipc_stack_depth")]
    {
        let bad =
            crate::ipc_stack_depth::kernel_thread_shapes() + crate::ipc_stack_depth::el0_shapes();
        println!("ipc-stack-depth: done ({bad} series were not measurements)");
    }

    yield_switch();
    #[cfg(target_arch = "x86_64")]
    tss_iomap_switch();
    #[cfg(target_arch = "x86_64")]
    tss_iomap_lazy_switch();
    #[cfg(target_arch = "x86_64")]
    tss_iomap_lazy_nop();
    ipc_rtt();
    relay_rtt();
    call_reply();
    broker_rtt();
    spawn_reap();
    map_new();
    #[cfg(target_arch = "riscv64")]
    rfence_self();
    cycles_per_tick();
    coremark_compute();
    null_system_call_el0();
    ctx_switch_el0();
    ipc_rtt_el0();
    call_reply_el0();
    #[cfg(any(target_arch = "aarch64", target_arch = "riscv64"))]
    ipc_thread_scaling();
    #[cfg(any(target_arch = "aarch64", target_arch = "riscv64"))]
    app_displacement();
    sink_throughput();
    map_el0();
    spawn_el0();
    smp_throughput();
    fs_read();
    fs_throughput();
    fs_operations();
    fs_walk();
    fs_walk_bound();
    rg_search();
    // Last, so an ordinary boot's search for a keyboard that is not there moves no row above.
    keyboard();
    // Only in a `--virtual-io` build, after every gated row.
    #[cfg(feature = "virtual_io_doorbell")]
    virtual_io_doorbell();

    println!("bench: done");
    crate::arch::halt(crate::arch::HaltReason::measurement_boot());
}
