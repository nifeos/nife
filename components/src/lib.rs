#![no_std]
// A library test build for a bare-metal target has no libtest and no C runtime to call `main`, so it
// takes the kernel's way out: a runner that has nothing to run, because the host tests are gated off.
#![cfg_attr(all(test, target_os = "none"), no_main)]
#![cfg_attr(all(test, target_os = "none"), feature(custom_test_frameworks))]
#![cfg_attr(
    all(test, target_os = "none"),
    test_runner(crate::bare_metal_test_image::bare_metal_runner)
)]
#![cfg_attr(
    all(test, target_os = "none"),
    reexport_test_harness_main = "test_main"
)]
//! The one library target of the `components` package: the logic of programs that has host tests
//! and proofs, kept out of the program's own binary because a binary of this package builds with
//! `test = false` and cannot carry them.
//!
//! Name: provisional.

mod block_device_configuration;
pub mod block_driver_roles;
mod block_server_table;
pub mod block_server_window;
pub mod graphics_answer;
pub mod jh7110_clock_and_reset_answer;

// The virtio 1.2 tables and the recording device the handshake tests share.
#[cfg(all(test, not(target_os = "none")))]
mod virtual_io_specification;

pub mod usb_control_transfer;
pub mod usb_host_probe;
pub mod usb_hub_bring_up;
pub mod usb_key_repeat;
pub mod usb_keyboard_key_codes;
pub mod usb_keyboard_lights;
pub mod usb_transfer_service;
pub mod virtual_io_direct_transport;
pub mod virtual_io_net_registers;

#[cfg(all(test, target_os = "none"))]
mod bare_metal_test_image;
