//! **What the kernel and the virtio entropy service agree on** beyond the program's own spawn
//! convention: the word that says the service was given no interrupt line.
//!
//! Name: provisional, minted 2026-12-01 (UTC) by milestone/1065-interrupt-bind-refusal, after the
//! component it serves (`components/src/entropy.rs`).

/// **`Spawn::arg2` of a virtio entropy service that polls**: the spawner routed no interrupt to
/// it, because the device's line is shared with other functions or already has a driver
/// (`sched::bind_interrupt` refuses a second, step 1 of milestone 1065 (MSI replaces the interrupt
/// lines on aarch64 and riscv64)). Slot 1 then holds no `Interrupt`, and the service yields between
/// looks at the used ring, for a bounded time, instead of waiting. Zero is the interrupt-driven
/// service, which every spawner builds but the kernel's one for Peripheral Component Interconnect
/// Express (PCIe).
///
/// Name: provisional, minted 2026-12-01 (UTC) by milestone/1065-interrupt-bind-refusal.
pub const POLL_WITHOUT_INTERRUPT: u64 = 1;
