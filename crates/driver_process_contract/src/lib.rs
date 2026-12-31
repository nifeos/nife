//! **What the kernel and a device-driver process agree on**: where the process finds each window
//! the kernel maps for it, and the spawn words that say what it may touch. Most modules serve one
//! driver; [`compositor_input`] names the windows over the compositor's input rings. [`display`]
//! holds the size of the screen surface, its digest and the graphics drivers' status words.
//!
//! The device crates hold only device logic and ship on their own; the process layout around them
//! is nife's, so it lives here, linked by the kernel that spawns each driver and by the component
//! that is the driver. Ruled 2026-10-25 (UTC), recorded in milestone 857 (crates released on
//! their own).
//!
//! Name: ratified 2026-10-26 (UTC), on #2749, for now: it is expected to break up as components
//! move into programs and crates of their own.

#![cfg_attr(not(test), no_std)]

pub mod block;
pub mod clock;
pub mod compositor_input;
pub mod designware_ethernet;
pub mod designware_mobile_storage;
pub mod device_hand_off;
pub mod display;
pub mod e1000e;
pub mod entropy;
pub mod extensible_host_controller_interface;
pub mod extensible_host_controller_interface_probe;
pub mod jh7110_audio_output;
pub mod jh7110_clock_and_reset;
pub mod network_bench_report;
pub mod non_volatile_memory_express;
pub mod power_management_chip_route;
#[doc(alias = "virtio")]
pub mod virtual_io;
pub mod window_kinds;
