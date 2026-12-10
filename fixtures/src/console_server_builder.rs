//! Builds the real console server and then plays its client (step 19d.2b of milestone 19d (run a
//! real workload)). `kernel::user::spawn_elf_child_builder` enters it holding a building budget
//! (slot 0), a report endpoint (slot 1) and the console UART's registers as a device capability
//! (slot 2). It builds `console` from the archive with a request endpoint, a reply endpoint, a
//! shared page and the UART, all from its own budget, writes
//! [`capability_witness_contract::CONSOLE_SERVER_BUILDER_LINE`] into the page, sends its length,
//! and reports the length the server acknowledges: a driver it built, on a channel it created,
//! driving hardware it delegated. A failed lookup, parse or build reports word 0.

//! # BUGS
//!
//! The child is loaded unmeasured (nifeos/record:notes/trusted-init.md). On `x86_64` the UART is port-mapped
//! and there is no device page to delegate, so the kernel's test skips there.
//!
//! Name: ratified 2026-10-18 (calef), as `CONSOLE_SERVER_BUILDER`, written here in program form.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68's ratchet tracks
// (DECISIONS §107): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use process_builder::{
    build_child, retype_into_kernel_object_from, retype_into_page_frame_from, start_child,
};
use supervision_contract::{ChildEndowment, Retention};
use user_mode_runtime::{exit, map_page_frame, receive, require, send};

const MEMORY_REGION: u64 = 0;
const REPORT: u64 = 1;
const UART_DEVICE: u64 = 2;
const CHILD: &str = "console";
/// Must match the console server's `SHARED_VA`.
const SHARED_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0060_0000))
    .start()
    .get();
/// Must match the console server's `UART_VA`.
const CHILD_UART_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0070_0000))
    .start()
    .get();

user_mode_runtime::program_entry!(start);

fn start(_arg0: u64, initial_ramdisk_len: u64, _arg2: u64) -> ! {
    // SAFETY: forwarded from user_mode_runtime::initial_ramdisk::bytes's own contract: the kernel
    // mapped the archive at INITIAL_RAMDISK_VIRTUAL_ADDRESS and passed its length in x1.
    let archive = unsafe { user_mode_runtime::initial_ramdisk::bytes(initial_ramdisk_len) };
    let Some(elf) = nifefs::Fs::parse(archive)
        .ok()
        .and_then(|fs| fs.read(CHILD))
        .and_then(|bytes| static_elf::Elf::parse(bytes).ok())
    else {
        refuse()
    };

    let Ok(request) =
        retype_into_kernel_object_from(MEMORY_REGION, moho_abi::object_type::RENDEZVOUS)
    else {
        refuse()
    };
    let Ok(reply) =
        retype_into_kernel_object_from(MEMORY_REGION, moho_abi::object_type::RENDEZVOUS)
    else {
        refuse()
    };
    let Ok(shared) = retype_into_page_frame_from(MEMORY_REGION) else {
        refuse()
    };
    // Read/write here, where this program writes the line; read-only in the server.
    if !map_page_frame(shared, SHARED_VA, true, MEMORY_REGION) {
        refuse();
    }

    // The server receives on slot 0 and acknowledges on slot 1.
    let grants = [
        (request, moho_abi::rights::READ),
        (reply, moho_abi::rights::WRITE),
    ];
    let maps = [
        (SHARED_VA, shared, moho_abi::address_space::MAP_READ_ONLY),
        (
            CHILD_UART_VA,
            UART_DEVICE,
            moho_abi::address_space::MAP_READ_WRITE,
        ),
    ];
    let endowment = ChildEndowment {
        capabilities: &grants,
        maps: &maps,
        stack_pages: system_initializer::CHILD_STACK_PAGES,
        // `Retention::Nothing`: nothing here ever stops the server, and this program exits once
        // it has its answer (DECISIONS §142 (what a spawner retains over a child after `START`)).
        ..ChildEndowment::new(Retention::Nothing)
    };
    let Ok(child) = build_child(MEMORY_REGION, MEMORY_REGION, &elf, &endowment) else {
        refuse()
    };
    require(start_child(child, 0, 0, 0));

    let line = capability_witness_contract::CONSOLE_SERVER_BUILDER_LINE;
    // SAFETY: the shared page was mapped read/write at SHARED_VA above, and the line is shorter
    // than a page.
    unsafe {
        core::slice::from_raw_parts_mut(SHARED_VA as *mut u8, line.len()).copy_from_slice(line);
    }
    require(send(request, line.len() as u64, 0, 0) == 0);
    let (acked, _, _) = receive(reply);
    send(REPORT, acked, 0, 0);
    exit();
}

/// Report word 0, which no server acknowledges for a line this long, and exit.
fn refuse() -> ! {
    send(REPORT, 0, 0, 0);
    exit();
}

user_mode_runtime::panic_handler!();
