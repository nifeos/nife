//! **The progenitor: the first process, on all three architectures.**
//!
//! The kernel loads this as the boot process, maps the initial ramdisk into it, and grants it the
//! capabilities [`GRANTS`] names. From those alone it builds the interactive system out of its own
//! budget (the console server, the input driver, the line discipline, the shell, the terminal's
//! sink adapter and the job undertaker), then stays alive as the spawn service. All of that is
//! `crates/system_initializer` (milestone 96 (one init)); this file is the boot entry, one program
//! with one `GRANTS` table and no `cfg` on every architecture (nifeos/record:notes/progenitor-and-loading.md,
//! "One program and one grant table on every architecture").
//!
//! Name: ratified 2026-09-08 (calef, milestone 266). `progenitor` replaces `init` as the archive
//! entry and `system_initializer` as this program's name. `init` is a truncated verb where the rule
//! asks for a noun, and the thing is the first process rather than an action. Refused `prime` (reads
//! as *chief* in English and as number theory in a systems tree), `origin` (not an agent noun) and
//! `first` (generic enough to name anything). The crate this program is a boot entry for keeps the
//! name `system_initializer`, ratified 2026-08-01; see this milestone's `## Follow-on`.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68's ratchet tracks
// (DECISIONS §107): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use system_initializer::BootEndowment;

/// **What `kernel::user::boot_progenitor` grants, in order, on every architecture** (milestone 166).
/// The kernel inserts these into this process's capability table before it starts, and the numbers
/// below are that function's `assert_eq!`s read from the other side. Slots 5 and 6 hold nothing when
/// this boot attached no RedoxFS disk, which is what `fs_rights` (0 for no disk) says.
///
/// The clock and the inert-configuration page are both granted ahead of the filesystem pair on
/// purpose, so their slots are the same on every boot whether or not a disk was attached.
const GRANTS: BootEndowment = BootEndowment {
    untyped: 0,
    // The boot information page (milestone 1190 (the progenitor reads its devices from a boot
    // information page)), `READ` alone, granted on every boot. No device has a slot here: the
    // kernel places each device's capabilities first-free, around every slot this table names,
    // and the page says which slots they landed in.
    boot_information_page: 1,
    clock_page: 3,
    config_page: 4,
    fs_ep: 5,
    fs_page: 6,
    // A terminal on the firmware's screen (milestone 198 (a package manager)'s rung 1b): a boot
    // whose console has no screen leaves both empty.
    disp_term_ep: 10,
    disp_term_page: 11,
    // An entropy service the kernel built on the CPU's seed instruction (milestone 595
    // (provisional)), granted only on a boot with no virtio-rng.
    entropy_ep: 16,
    // The machine statistics page (milestone 126 (the `procps` package), DECISIONS §225 (`free`
    // sees the machine and your share)), granted on every boot.
    machine_page: 23,
    // The kernel's ring, its cursor page and its notification (milestone 342 (the kernel and the
    // `console` server drive one UART from two address spaces)), past the machine page. Empty on a
    // boot whose kernel could not allocate them; `system_initializer::boot` probes.
    kernel_ring: 24,
    kernel_ring_cursor: 25,
    kernel_ring_notification: 26,
    // A USB keyboard driver's attach endpoint (milestone 242 (USB host and HID)), past the kernel
    // ring's floor. Empty on a machine with no xHCI controller; `system_initializer::boot` probes.
    usb_keyboard_attach: 27,
    // This process's own address space (§249 (a running address space stays nameable), its
    // 2026-10-05 amendment), `WRITE` alone and no `GRANT`, granted on every boot: what lets the
    // loader `UNMAP` each scratch page once it is in the child (milestone 95 (an unmap primitive)).
    own_space: 28,
    // A network stack the kernel built on an `e1000e` NIC (milestone 198 (a package manager)), its
    // endpoint and the endpoint its lease arrives on, past `own_space`. Empty on a boot with a
    // virtio-net NIC and on one with no NIC the kernel may drive;
    // `system_initializer::boot` probes.
    net_stack_ep: 29,
    net_stack_report: 30,
    // The reboot object (milestone 805 (`reboot` at the prompt), DECISIONS §251 (restarting the
    // machine is a kernel object the progenitor hands out)), granted on every boot past the e1000e
    // stack's pair. Kept by the spawn service for the one program that declares it.
    reboot: 31,
    // The base digest page (milestone 695 (the kernel trusts two digests from the loader), part 1),
    // `READ` alone, granted on every boot past the disk tree's pair (32 and 33), so no slot moves.
    // `system_initializer::boot` checks the measurement table against it before reading the table.
    base_digest_page: 34,
    // The boot self-test's userspace half (milestone 1063 (the boot self-test's spawning checks run
    // from userspace)): the kernel's half on every boot, then the JH7110 TRNG service when the
    // machine has one, past the base digest; then the kernel's screen endpoint.
    self_test_page: 35,
    self_test_random_number_generator: 36,
    // The kernel's endpoint for painting the self-test verdict on a screen it still holds.
    self_test_screen: 40,
    // The board's PMIC route (milestone 1062 (the device control planes leave the kernel), step 5),
    // granted only on a board whose tree names the power controller's bus, past the self-test's
    // screen endpoint so no slot moves. Kept by the spawn service beside the reboot object.
    power_management_chip_route: 41,
    // Nothing. Since milestone 166 the boot loader is not shared with milestone 19d's test roles on
    // any architecture, so the kernel grants exactly what the interactive system uses. aarch64 once
    // carried a report endpoint (slot 1) and the 19d.2b test interrupt (slot 3) here.
    for_test_roles: &[],
};

user_mode_runtime::program_entry!(start);

fn start(uart_shape: u64, initial_ramdisk_len: u64, fs_rights: u64, kernel_version: u64) -> ! {
    // `uart_shape` is the console UART's register shape as `moho_abi::uart` encodes it, read from the
    // device tree by the kernel, which this process cannot read; `boot` hands it to the console and
    // input drivers, the two programs that map the UART.
    //
    // **The second mounted tree is the disk tree** (milestone 834 (ioping on nife and Linux)): the
    // whole NVMe namespace as one read-only, uncached file at `/disk`. DECISIONS §126 (a real,
    // single, moving `cwd`) left the second subtree to an architect, and calef ruled it on
    // nifeos/nife#2371, 2026-10-18 21:36 UTC: "Yes, read-only at prompt". The kernel grants slots
    // 32 and 33 only on a machine with an NVMe disk, and `boot` probes them.
    //
    // **Start word 3 is the kernel's version pair** (decision 1128 step 9), one `u32` in the low
    // half of the word, laid out as `moho_abi::VERSION` is. `boot`'s spawn service judges each
    // program's `INTERFACES` note against it, so the kernel this runs on decides, not the copy of
    // `moho_abi` this was built with. The high half carries nothing, so the cut drops nothing.
    let kernel_version = kernel_version as u32;
    system_initializer::boot(
        &GRANTS,
        initial_ramdisk_len,
        fs_rights,
        uart_shape,
        Some(system_initializer::MountedTreeGrant { ep: 32, pool: 33 }),
        kernel_version,
    )
}

user_mode_runtime::panic_handler!();
