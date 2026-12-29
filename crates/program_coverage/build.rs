//! Delivers `coverage.ld` to every instrumented program that names it.
//!
//! Only a program built with the `coverage` feature names the script: `program_coverage`'s own
//! build script puts it on the linker search path for every dependent, as `user_mode_runtime` does
//! for `link.ld`.

use std::path::PathBuf;
use std::{env, fs};

fn main() {
    let out = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR for a build script"));
    fs::copy("coverage.ld", out.join("coverage.ld"))
        .expect("program_coverage: cannot copy coverage.ld");
    println!("cargo::rustc-link-search=native={}", out.display());
    println!("cargo::rerun-if-changed=coverage.ld");
    println!("cargo::rerun-if-changed=build.rs");
}
