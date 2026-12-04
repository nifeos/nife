//! Fuzz a whole command line through the three entry points a shell calls in turn: `line::split`,
//! `parse` on each stage, and `plan_against_with_streams` on each program invocation.
//!
//! The first byte picks a manifest: whether the program takes a file, a directory, words, a memory
//! grant and an input, and whether it writes bytes or words. The second byte picks what the shell
//! holds: a directory or none, and whether it stands at its root or one level below. The rest is
//! the line. For every input:
//!
//! - nothing panics;
//! - every stage `split` answers is a slice of the line, in order, and empty only when it is the
//!   line's one stage (the empty line, which may still carry a redirection);
//! - every refusal has a sentence to print.

#![no_main]

use grant_plan::expansion::Expansion;
use grant_plan::navigation::{DirectoryPath, Path};
use grant_plan::{
    CommandLine, Error, ShellHoldings, Streams, input_file_grant, line, output_file_grant, parse,
    plan_against_with_streams,
};
use libfuzzer_sys::fuzz_target;
use moho_abi::grant::{
    DirectoryGrantDeclaration, FileGrantDeclaration, IndexStoreDeclaration, InputDeclaration,
    Manifest, MemoryGrantDeclaration, OutputDeclaration, ProgramArgumentDeclaration, ShortOptions,
    StartupContract, WordGrant,
};

/// The manifest the selector byte names. Every combination is a manifest a program could declare.
fn manifest(selector: u8) -> Manifest {
    let file = match selector & 0b11 {
        1 => FileGrantDeclaration::Required { writable: false },
        2 => FileGrantDeclaration::Required { writable: true },
        _ => FileGrantDeclaration::Forbidden,
    };
    let directory = if selector & 0b100 == 0 {
        DirectoryGrantDeclaration::Forbidden
    } else {
        DirectoryGrantDeclaration::Required {
            subtree_option: None,
        }
    };
    let program_argument = match (selector >> 3) & 0b11 {
        1 => ProgramArgumentDeclaration::Required,
        2 => ProgramArgumentDeclaration::Words(WordGrant::ReadOnly),
        3 => ProgramArgumentDeclaration::Words(WordGrant::Create),
        _ => ProgramArgumentDeclaration::Forbidden,
    };
    let memory_grant = if selector & 0b10_0000 == 0 {
        MemoryGrantDeclaration::Forbidden
    } else {
        MemoryGrantDeclaration::Required {
            minimum_pages: 4096,
            maximum_pages: 1 << 20,
        }
    };
    let input = if selector & 0b100_0000 == 0 {
        InputDeclaration::Forbidden
    } else {
        InputDeclaration::Required {
            writes_while_reading: true,
        }
    };
    let output = if selector & 0b1000_0000 == 0 {
        OutputDeclaration::Bytes
    } else {
        OutputDeclaration::Words
    };
    Manifest {
        program_argument,
        memory_grant,
        file,
        directory,
        short_options: ShortOptions::new(b"lvx"),
        output,
        input,
        reports: true,
        interruptible: false,
        clock: false,
        domain: false,
        configuration: false,
        entropy: false,
        network: false,
        machine_statistics: false,
        job_budget: false,
        reboot: false,
        sync: false,
        installer: false,
        catalog: false,
        index_store: IndexStoreDeclaration::Forbidden,
        activation_directory: false,
        console_input: false,
        startup: StartupContract::Native,
    }
}

/// What the shell holds, as the selector byte names it.
fn holdings(selector: u8) -> ShellHoldings {
    let mut holdings = ShellHoldings::new();
    holdings.set_holds_directory(selector & 1 != 0);
    if selector & 0b10 != 0
        && let Ok(below) = Path::parse(b"work").and_then(|p| DirectoryPath::default().resolve(&p))
    {
        holdings.set_working_directory(below);
    }
    holdings
}

/// A refusal always has a sentence to print, and the sentence is never empty.
fn check(refusal: Error) {
    assert!(!refusal.message().is_empty(), "{refusal:?} has no sentence");
}

/// Plan every stage of `text`, checking what `split` answers on the way.
fn plan_line(text: &[u8], manifest: Manifest, holdings: &ShellHoldings) -> Result<(), Error> {
    let split = line::split(text)?;
    let start = text.as_ptr() as usize;
    let mut previous_end = start;
    let stages = split.stages().len();
    for stage in split.stages() {
        let at = stage.as_ptr() as usize;
        assert!(
            !stage.is_empty() || stages == 1,
            "an empty stage in a pipeline"
        );
        assert!(
            at >= previous_end && at + stage.len() <= start + text.len(),
            "a stage outside the line"
        );
        previous_end = at + stage.len();
    }
    let output = split
        .output()
        .map(|name| output_file_grant(name, holdings))
        .transpose()?;
    let input = split
        .input()
        .map(|name| input_file_grant(name, holdings))
        .transpose()?;
    for (i, stage) in split.stages().iter().enumerate() {
        let CommandLine::Run(run) = parse(stage) else {
            continue;
        };
        let streams = Streams::new(split.stage_sink(i, output), split.stage_source(i, input));
        if let Err(refusal) =
            plan_against_with_streams(&run, manifest, holdings, &Expansion::none(), &streams)
        {
            check(refusal);
        }
    }
    Ok(())
}

fuzz_target!(|data: &[u8]| {
    let [manifest_selector, holdings_selector, text @ ..] = data else {
        return;
    };
    // `parse` reads a whole line too, as a single stage, before any split.
    let _ = parse(text);
    if let Err(refusal) = plan_line(
        text,
        manifest(*manifest_selector),
        &holdings(*holdings_selector),
    ) {
        check(refusal);
    }
});
