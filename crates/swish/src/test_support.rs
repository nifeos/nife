//! **What more than one test file leans on**: collecting a renderer's output, parsing an
//! invocation, a fake directory listing, and a planned endowment. Split out of the crate root's
//! tests by milestone 884 (the shell logic crate is split along its seams).
//!
//! Name: provisional (milestone 884, 2026-10-12 UTC), for calef's naming pass.

use std::string::String;
use std::vec::Vec;

use crate::*;

/// Run a renderer and collect what it wrote, so a test reads the shell's own output.
pub(crate) fn shown(f: impl FnOnce(&mut dyn FnMut(&[u8]))) -> String {
    let mut buf: Vec<u8> = Vec::new();
    f(&mut |b| buf.extend_from_slice(b));
    String::from_utf8(buf).expect("the shell writes ASCII")
}

pub(crate) fn spec_of(line: &[u8]) -> ParsedInvocation<'_> {
    match grant_plan::parse(line) {
        CommandLine::Run(spec) => spec,
        other => panic!("expected an invocation, parsed {other:?}"),
    }
}

/// A directory holding `names`, standing in for the FS request the shell would make.
pub(crate) fn listing(names: &[&'static [u8]]) -> NameSet {
    let mut set = NameSet::empty();
    for n in names {
        assert!(
            set.try_push(n, false).is_ok(),
            "fixture too large for a NameSet"
        );
    }
    set
}

/// An endowment for `prog` with nothing granted. `Endowment` is non-exhaustive, so the test plans
/// the plainest line there is and then sets every field the renderers read.
pub(crate) fn endowment(prog: Program) -> Endowment {
    let mut e = grant_plan::plan_against(
        &spec_of(b"date"),
        Program::Date.manifest(),
        &ShellHoldings::new(),
        &grant_plan::expansion::Expansion::none(),
    )
    .expect("date plans with nothing held");
    e.manifest = prog.manifest();
    e.program_argument = 0;
    e.memory_grant_pages = 0;
    e.file = None;
    e.directory = None;
    e.short_options = 0;
    e.sink = line::Sink::Report;
    e.source = line::Source::None;
    e.diagnostics = match prog.manifest().output.diagnostics_slot() {
        Some(_) => line::Diagnostics::Printed,
        None => line::Diagnostics::None,
    };
    e.reports = true;
    e.interruptible = false;
    e.writes_while_reading = false;
    e
}

/// A writable grant on `name` at the root of the shell's own tree, as `> name` makes one.
pub(crate) fn file_grant(name: &[u8]) -> grant_plan::FileGrant {
    grant_plan::output_file_grant(name, &ShellHoldings::with_directory()).expect("a nameable file")
}

/// A grant on `names` at the root of the shell's own tree, without `-r`, as `rm` plans one.
pub(crate) fn directory_grant(names: NameSet) -> grant_plan::DirectoryGrant {
    let planned = grant_plan::plan_against(
        &spec_of(b"rm *"),
        Program::Rm.manifest(),
        &ShellHoldings::with_directory(),
        &grant_plan::expansion::Expansion::new(0, names),
    )
    .expect("rm plans against a set");
    planned.directory.expect("rm is granted the directory")
}
