//! Rust `std` on the native ABI (milestone 27).
//!
//! std's Platform Abstraction Layer for nife lives in patches/std-nife (the Hermit shape:
//! a `sys` backend on the capability ABI, not a libc shim). `std-src` materializes a patched
//! rust-src into a farm linked as this worktree's own toolchain ([`toolchain_name`]);
//! `std-exerciser` builds the `std_exerciser` program for the
//! custom targets with -Zbuild-std against it. See nifeos/record:notes/std.md.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::host::{capture, run, workspace_root};

/// The prefix of every worktree's linked toolchain name (`rustup toolchain link`); the rest of the
/// name is [`toolchain_name`]'s. Provisional, minted 2026-10-10 (UTC) by lane
/// maintainer/per-worktree-toolchain; calef has not ruled on it.
///
/// Each worktree links its own name, and none links the bare `nife-dev`: `rustup toolchain link` is
/// one symlink per user account, so a shared name is one that lanes take from each other. The
/// legacy `nife-dev` link is never written, read for a build, or deleted here; removing it is the
/// maintainer's (briefs/merge-and-cleanup.md). See nifeos/record:notes/std.md, "Each worktree has its own
/// toolchain name".
const TOOLCHAIN_PREFIX: &str = "nife-dev-";

/// Bump to force every farm to rebuild after a change to the patch logic itself (not the inputs).
const STD_SRC_PATCH_VERSION: u32 = 21;

// The verbs and their helpers, one child each, for §266 (a Rust source file stays under 2,000
// lines) and §282 (when a file is split, the parent becomes an index). Each child takes
// `use super::*`; the names other modules call keep their `crate::farm::` paths through the
// re-exports below. The constants above are the handful every child reads.
mod aborts;
mod copied;
mod exerciser;
mod generate;
mod patch;
mod programs;
mod source;
mod stamp;
mod toolchain;

pub(crate) use aborts::std_aborts;
use copied::*;
use exerciser::STD_TARGETS;
pub(crate) use exerciser::{
    build_jig, build_mdr, build_std_exerciser, build_std_programs, std_exerciser,
};
use generate::*;
use patch::*;
pub(crate) use programs::*;
pub(crate) use source::std_src;
use source::*;
pub(crate) use stamp::std_inputs_stamp;
use stamp::*;
use toolchain::*;


/// The directory of the package `name` in this workspace's dependency graph, from `cargo
/// metadata`. A package that has left the tree resolves to Cargo's checkout of its pin.
pub(crate) fn package_directory(name: &str) -> Result<PathBuf, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let manifest = workspace_root().join("Cargo.toml");
    let out = Command::new(&cargo)
        .args(["metadata", "--format-version", "1", "--manifest-path"])
        .arg(&manifest)
        .output()
        .map_err(|e| format!("cannot run cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8(out.stdout)
        .map_err(|_| "cargo metadata printed something other than UTF-8".to_string())?;
    let mut directories = package_directories(&text, &[name])?;
    Ok(directories.remove(name).expect("package_directories returned the requested name"))
}

/// std's reply-word classifier, compiled on the host against the `moho_abi` it copies, for
/// [`reply_word_tests`]. The overlay file names its codes as `super::service_error`.
#[cfg(test)]
#[path = "../../patches/std-nife/overlay/std/src/sys/fs/nife/reply_word.rs"]
mod reply_word;
#[cfg(test)]
mod reply_word_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
use moho_abi::service_error;
