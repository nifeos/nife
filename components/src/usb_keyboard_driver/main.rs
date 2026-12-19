//! **The USB keyboard driver** (milestone 242 (USB host and HID, because on commodity hardware the
//! keyboard is not a UART); nifeos/record:notes/usb.md): a confined userspace xHCI driver that finds a boot
//! keyboard on a root port or behind hubs and turns its reports into the bytes a terminal
//! understands.
//! ```text
//!   a USB keyboard ──xHCI (PCIe, behind the IOMMU)──► usb_keyboard_driver ──Operation::BYTES, CALL──► line_editor
//! ```
//! It is milestone 192 (a keyboard on real silicon)'s option B: a third keystroke source beside
//! `input` (the UART) and `keyboard_driver` (virtio-input), in the same `Operation::BYTES` framing
//! to the same terminal endpoint, so nothing downstream can tell which source a key came from.
//! What it does, in order, is nifeos/record:notes/usb.md, "What the driver does, in order".

//! # Its whole authority
//!
//! - slot 0, the controller's **interrupt** (`Interrupt`);
//! - slot 1, an **attach** endpoint (READ): one message ever arrives, carrying `WRITE` on the
//!   terminal endpoint from the progenitor, the only destination this program can name;
//! - slot 2, a **report** endpoint (WRITE): one bring-up report to the kernel;
//! - slot 3, a **timer** (WRITE), and slot 4, the **notification** it signals (WRITE), bound to this
//!   thread so the interrupt wait also ends when a held key is due to repeat;
//! - mapped: the xHCI register file **less the MSI-X pages**, and the work pages of its DMA
//!   region, a device page for each hub and the keyboard among them. The IOMMU confines the controller to the region and any firmware-reserved region (an
//!   RMRR) VT-d requires mapped, so an address written into a ring reaches nothing else.
//! - denied: the matching list is in `kernel/src/user/usb_keyboard_service.rs`.

#![doc = include_str!("main.md")]
//! Name: ratified 2026-10-17 (a program-naming session). Kept, with the acronym, because
//! "USB" is the everyday word and the expansion adds nothing a newcomer can use. The ruling weighed
//! `universal_serial_bus_keyboard_driver` and chose `usb_keyboard_driver`. Refused
//! `universal_serial_bus_keyboard_driver` (the expansion). It is the `<device>_driver` shape of
//! `keyboard_driver` and `block_driver`; the controller crate's name
//! (`extensible_host_controller_interface`, 36 bytes) does not fit `nifefs`'s 32-byte program name,
//! and the program is for a keyboard rather than for the controller in general.

#![no_std]
// A program entry point, not the crates/ library surface milestone 68 (code-quality gates: one lint
// policy)'s ratchet tracks (DECISIONS §107 (`missing_docs` moves to `workspace.lints.rust`)).
#![allow(missing_docs)]
#![no_main]

use core::num::NonZeroU8;

use components::usb_hub_bring_up::{
    HUB_PORT_TIMED_OUT, HubPortConnection, HubPortProgress, disable_port_request,
    hub_depth_request, hub_descriptor_request, hub_on_bus, hub_power_good_milliseconds,
    hub_status_endpoint_context, port_failure, port_failure_request, port_failure_status_request,
    port_speed, slot_context_hub,
};
use components::usb_key_repeat::KeyRepeat;
use components::usb_keyboard_lights::KeyboardLights;
use driver_process_contract::extensible_host_controller_interface::{
    self as report, BringUpStep, Handoff, direct_memory_access,
};
use extensible_host_controller_interface::context::SlotContext;
use extensible_host_controller_interface::{
    COMMAND_COMPLETION_TIMEOUT_MILLISECONDS, CONTROLLER_RESET_TIMEOUT_MILLISECONDS, Capabilities,
    CompletionCode, DeviceContextIndex, Event, EventRing, HALT_TIMEOUT_MILLISECONDS, PortNumber,
    PortSpeed, ProducerRing, SlotId, TransferByteCount, TransferRequestBlock,
    TransferRequestBlockPlacement, context, port, registers,
};
use moho_abi::layout::PAGE_BYTES;
use moho_abi::terminal as proto;
use startup_page_contract::StartupWindow;
use universal_serial_bus_host::boot_keyboard::{
    BootKeyboard, BootKeyboardError, BootReport, KeyAction, REPORT_BYTES, changes,
    find_boot_keyboard, set_boot_protocol, set_idle_forever,
};
use universal_serial_bus_host::descriptor::{
    self, ConfigurationHeader, DescriptorError, DeviceDescriptor,
};
use universal_serial_bus_host::hub::{
    HubChange, HubDescriptors, HubError, HubStatus, PortAction, StatusChange, SuperSpeedPort,
    clear_hub_change, get_hub_status, parse_hub_descriptor, power_on_all_ports,
    power_on_all_super_speed_ports,
};
use universal_serial_bus_host::request::{self, Recipient, RequestKind, RequestType, SetupPacket};
use user_mode_runtime::mapped_window::MappedWindow;
use user_mode_runtime::{
    call, counter_hertz, counter_ticks, exit, interrupt_acknowledge, interrupt_wait,
    monotonic_nanoseconds, receive_capability, send, timer_arm, timer_cancel,
};
use video_terminal::keymap::{EV_KEY, Keyboard};

// **The driver is a directory of modules, and this file is their index** (§282 (when a file is
// split, the parent becomes an index)). The globs are how a module names what a sibling lends it
// with `pub(super)`.
mod entry;
mod enumeration;
mod hubs;
mod keyboard;
mod lights;
#[cfg(feature = "xhci_port_probe")]
mod probe;
mod refusal_codes;
mod rings;
mod root_ports;
mod state;

use refusal_codes::*;
use state::*;

user_mode_runtime::panic_handler!();
