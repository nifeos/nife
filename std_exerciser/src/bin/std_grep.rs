//! **`std_grep`: the smallest `std` program that reads what its words name** (milestone 205 (how
//! a foreign program is told what to do), §170 (how a foreign program is told what to do) clauses
//! 2 to 5). `std_grep NEEDLE [PATH...]` prints each line containing NEEDLE as `path:line`, walking
//! directories as `rg` does, and searches `.` with no path. It stands in for `rg`, which cannot
//! travel as an image yet; `script/swish-check` runs it unvouched by path, so it can open only what
//! a word designated. With no path it is granted nothing and fails loudly (calef's N1 ruling,
//! 2026-09-27T06:27Z). Exit status is `grep`'s: 0 a match, 1 none, 2 an error. See
//! nifeos/record:notes/std/the-proof.md. Name: provisional (2026-09-27).

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

// Unvouched bytes are granted what §219 (how the shell names an installed program to the spawner)
// and §170 say whatever this declares; it declares what is
// true: it hears words, reads what they name, and runs on `std`.
moho_abi::carry!(moho_abi::grant::Manifest {
    program_argument: moho_abi::grant::ProgramArgumentDeclaration::Words(
        moho_abi::grant::WordGrant::ReadOnly
    ),
    startup: moho_abi::grant::StartupContract::Std,
    ..program_table::UNVOUCHED_MANIFEST
});

// **The interfaces it links, and the version of each** (milestone 956 (the linked interfaces carry
// checkable versions)): the progenitor refuses these bytes when their ABI entry is not the version
// it serves, and `helpers/interface_declarations_check.py` holds the list to the link graph.
// `moho_abi` is not a dependency edge here: `std`'s system calls are compiled from the farm's copy,
// taken from the main workspace's lock, and the check holds this workspace's lock to the same commit.
moho_abi::carry_interfaces!(&[
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::INTERFACE_ID,
        version: moho_abi::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::capability_manifest_note::INTERFACE_ID,
        version: moho_abi::capability_manifest_note::NOTE_SET_VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::domain_name_resolution::INTERFACE_ID,
        version: moho_abi::domain_name_resolution::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::file_system::INTERFACE_ID,
        version: moho_abi::file_system::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::grant::INTERFACE_ID,
        version: moho_abi::grant::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::program_argument::INTERFACE_ID,
        version: moho_abi::program_argument::VERSION
    },
    moho_abi::interfaces_note::DeclaredInterface {
        id: moho_abi::interfaces_note::INTERFACE_ID,
        version: moho_abi::interfaces_note::VERSION
    },
]);

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let Some(needle) = args.next() else {
        eprintln!("usage: std_grep NEEDLE [PATH...]");
        return ExitCode::from(2);
    };
    let needle = needle.to_string_lossy().into_owned();
    let mut paths: Vec<PathBuf> = args.map(PathBuf::from).collect();
    if paths.is_empty() {
        paths.push(PathBuf::from("."));
    }
    let (mut found, mut failed) = (false, false);
    for p in &paths {
        search(p, &needle, &mut found, &mut failed);
    }
    ExitCode::from(if failed {
        2
    } else if found {
        0
    } else {
        1
    })
}

fn search(path: &Path, needle: &str, found: &mut bool, failed: &mut bool) {
    let mut complain = |e: std::io::Error| {
        // The kind rather than the whole error, so the line a person reads says why in one word:
        // `Unsupported` is "no directory was granted", `NotFound` "no such name here".
        let why = match e.kind() {
            ErrorKind::Unsupported => "no directory was granted to search".to_string(),
            k => format!("{k:?}"),
        };
        eprintln!("std_grep: {}: {why}", path.display());
        *failed = true;
    };
    match std::fs::read_dir(path) {
        Ok(entries) => {
            let mut names: Vec<PathBuf> =
                entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
            names.sort();
            for n in names {
                search(&n, needle, found, failed);
            }
            return;
        }
        Err(e) if e.kind() == ErrorKind::Unsupported => return complain(e),
        Err(_) => {}
    }
    match std::fs::read(path) {
        Ok(bytes) => {
            for line in String::from_utf8_lossy(&bytes).lines() {
                if line.contains(needle) {
                    println!("{}:{line}", path.display());
                    *found = true;
                }
            }
        }
        Err(e) => complain(e),
    }
}
