//! **What `usb_host_prober` may send and what it may log**, kept here so host tests can hold the
//! probe's three promises to whoever plugged a device in (milestone 1209 (the USB host crate runs
//! on silicon)):
//!
//! - a storage device is sent one `INQUIRY` and nothing else ([`inquiry`]);
//! - a serial adapter is never set to 1200 baud, and its control lines are never driven
//!   ([`permitted`]);
//! - a serial-number string never reaches the log ([`log`]).
//!
//! Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.

pub mod inquiry;
pub mod log;
pub mod permitted;
pub mod settle;
