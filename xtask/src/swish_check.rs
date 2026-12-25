//! The `cargo xtask swish-check` command: boot the shell, type at it, and check what it
//! answered.
//!
//! The script is a table of (command, expected substrings), so adding a line to the check is
//! adding a row rather than writing a test.

mod background_speech;
mod boot;
mod composed_image;
mod cycle_verdict;
mod gauge;
mod large_image;
mod launch;
mod launch_volume;
mod lease;
mod probe_verdict;
mod run;
mod script;
mod session_ceilings;
mod transcript;
mod usb_keyboard;
mod usb_keyboard_lights;
mod verdict;
use std::process::Command;

use background_speech::*;
use boot::*;
use composed_image::*;
use cycle_verdict::*;
use gauge::*;
use large_image::*;
use launch::*;
use launch_volume::*;
use lease::*;
use probe_verdict::*;
use run::*;
/// The verb `main.rs` dispatches to, from [`run`].
pub(crate) use run::{probe_program_feature, swish_check};
use script::*;
use session_ceilings::*;
use transcript::*;
use usb_keyboard::*;
use verdict::*;

use crate::archive::{
    has_initial_ramdisk_riscv64, initial_ramdisk_path, riscv64_initial_ramdisk_path,
};
use crate::disk::{
    SWISH_CHECK_DISK_MEBIBYTES, disk_path, file_servers_build, make_file_disk_of, mkdisk,
};
use crate::host::workspace_root;
use crate::scanout::{gpu_mon_socket, screendump, sendkey};
use crate::suite::ArchLegs;
use crate::uefi::{esp_dir, uefi_image, uefi_image_with};
use crate::{RISCV64_TARGET, RUNNER, TARGET, X86_TARGET, profile_dir, user};
