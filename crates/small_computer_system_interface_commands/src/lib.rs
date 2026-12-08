//! **SCSI commands as bytes, and the device's replies as checked values.** The small computer
//! system interface (SCSI) command set that a universal serial bus (USB) stick or drive implements,
//! the "SCSI transparent command set" of the USB mass storage class: build each command descriptor
//! block (CDB), and parse each reply totally, so that no byte the device chooses can make the
//! parser read past the buffer, panic, or answer a field the device did not send.
//!
//! Sans I/O. This crate never moves a byte: a transport (USB bulk-only transport, USB Attached
//! SCSI, virtio-scsi, a target emulator under test) carries the command block out and the reply
//! back, and hands the received bytes here. No allocation, no `unsafe`, no dependency.
//!
//! - [`command`] builds the command descriptor blocks: `INQUIRY`, `TEST UNIT READY`,
//!   `REQUEST SENSE`, `READ CAPACITY (10)` and `(16)`, `READ` and `WRITE`, each `(10)` and `(16)`,
//!   `MODE SENSE (6)` and `(10)`, `SYNCHRONIZE CACHE (10)`, `START STOP UNIT` and
//!   `PREVENT ALLOW MEDIUM REMOVAL`.
//! - [`StandardInquiryData`], [`ReadCapacity10Data`] and [`Capacity`], [`SenseData`] and
//!   [`ModeParameterHeader`] parse the replies.
//!
//! Every parser takes the bytes the device actually sent (the transfer's length less its residue),
//! checks that length before it reads, and refuses with a [`ParseError`] naming what was wrong. The
//! layouts are the T10 drafts': SCSI Primary Commands (`SPC-4`, `SPC-5`) for `INQUIRY`,
//! `REQUEST SENSE`, `MODE SENSE` and the rest of the shared commands, and SCSI Block Commands
//! (`SBC-3`, `SBC-4`) for `READ`, `WRITE`, `READ CAPACITY` and `SYNCHRONIZE CACHE`. A Kani harness
//! bounds each parser over arbitrary input.
//!
//! Name: provisional. Considered `scsi` and `scsi_commands` (the bare abbreviation, which the
//! naming rule spells out, and `scsi` is already a crates.io name),
//! `small_computer_system_interface` (claims the whole standard, where this holds the command set
//! and no transport), and `scsi_transparent_command_set` (the USB class specification's term, which
//! ties a transport-free crate to USB). Chosen: the spelled-out standard plus `commands`, which
//! says what it holds.

#![no_std]
#![forbid(unsafe_code)]

pub mod command;
mod error;
mod inquiry;
mod mode;
mod read_capacity;
mod reply;
mod sense;

pub use error::ParseError;
pub use inquiry::{PeripheralDeviceType, PeripheralQualifier, StandardInquiryData, Version};
pub use mode::ModeParameterHeader;
pub use read_capacity::{Capacity, ReadCapacity10Data};
pub use sense::{AdditionalSense, SenseData, SenseFormat, SenseKey};

#[cfg(test)]
mod tests;

#[cfg(kani)]
mod verification;
