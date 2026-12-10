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

//! # BUGS
//!
//! - **At most eight hubs** at once, and five deep, the most a route names. A hub found with no
//!   device page to spare is refused, so the last page is always free for a keyboard.
//! - **USB 3 hubs are served through their USB 2 half.** A USB 3 hub descriptor is refused,
//!   so a USB 3 speed device behind one is not found; a USB 2 keyboard behind it is.
//! - **A hub with a translator per port runs with one** (alternate setting 0), which serves a
//!   keyboard and only shares the translator's time between ports.
//! - **One keyboard.** The first found is served; a second is ignored until the first is unplugged.
//!   A device that arrives on a hub port while a keyboard is served has its port disabled, and one
//!   already present when the keyboard leaves is not looked at until it is replugged.
//! - **A hub port the hub or the driver disabled, or that lost power,** is not tried again: its
//!   device is found when it, or the hub, is replugged. One failed port request is enough. A hub
//!   whose interrupt endpoint cannot be recovered is likewise ignored until it is replugged.
//! - **A hub that goes silent after resetting a port** can leave that port's device at address 0,
//!   since no hub is left to ask to disable it. A device enumerated next could share the address.
//! - **Hub power is not budgeted.** A bus-powered hub's ports are powered whatever they draw.
//! - **Caps Lock is the only lock key**, and its light the only one lit: the keymap has no keypad
//!   and the console no scroll lock.
//! - **A keyboard that never answers a lights request** keeps typing and shows no light until it is
//!   replugged. One that refuses it is asked again at each change.
//! - **Bring-up polls the event ring**, with bounds from the specification (nifeos/record:notes/usb.md).
//!   A wait that reaches its bound fails the step it was in; it never hangs.
//! - **A key pressed while a hub's ports are brought up is typed when that ends.** The driver takes
//!   no other work meanwhile, and the keyboard holds what does not fit in the reads queued.
//! - **Every changed hub port is served in turn**, a tenth of a second if empty and about four at
//!   most, so a hub that claims 255 unstable ports can hold up boot or typing for 17 minutes.
//! - **A slot the controller refuses to disable** has its page used again all the same.
//! - **A hub whose port status replies are refused** names the port again at each interval, and
//!   the driver asks again each time.
//! - **A lying controller can silence the keyboard.** A transfer event naming a TRB or a buffer
//!   this driver never queued is dropped without queuing a report buffer again, so a few of them
//!   use up the queue. It could do that anyway by staying silent.
//!
//! Name: ratified 2026-10-17 (calef, a program-naming session). Kept, with the acronym, because
//! "USB" is the everyday word and the expansion adds nothing a newcomer can use. He weighed
//! `universal_serial_bus_keyboard_driver`, then answered "`usb_keyboard_driver`". Refused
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

use components::usb_key_repeat::KeyRepeat;
use components::usb_keyboard_lights::KeyboardLights;
use driver_process_contract::extensible_host_controller_interface::{
    self as report, BringUpStep, Handoff, direct_memory_access,
};
use extensible_host_controller_interface::context::{SlotContext, TransactionTranslatorThinkTime};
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
    BootKeyboard, BootKeyboardError, BootReport, KeyAction, REPORT_BYTES, changes, evdev_code,
    find_boot_keyboard, set_boot_protocol, set_idle_forever,
};
use universal_serial_bus_host::descriptor::{
    self, ConfigurationHeader, DescriptorError, DeviceDescriptor,
};
use universal_serial_bus_host::hub::{
    HubChange, HubDescriptor, HubError, HubStatus, MAXIMUM_HUB_DESCRIPTOR_BYTES, PortAction,
    PortConnection, PortConnectionError, PortProgress, StatusChange, StatusReplyError,
    clear_hub_change, clear_port_enable, find_hub, get_hub_descriptor, get_hub_status,
    power_on_all_ports,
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

use enumeration::*;
use refusal_codes::*;
use state::*;

user_mode_runtime::panic_handler!();
