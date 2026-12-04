# Examples

`rm *.log`, where the pattern is the grant: the shell expands it against the directory and
the planner hands the program the names it matched, and no others.

```
use moho_abi::grant::*;
use grant_plan::expansion::{Expander, Expansion};
use grant_plan::{CommandLine, Error, ShellHoldings, parse, plan_against};

const REMOVE: Manifest = Manifest {
    program_argument: ProgramArgumentDeclaration::Forbidden,
    memory_grant: MemoryGrantDeclaration::Forbidden,
    file: FileGrantDeclaration::Forbidden,
    directory: DirectoryGrantDeclaration::Required { subtree_option: None },
    short_options: ShortOptions::new(b""),
    output: OutputDeclaration::Bytes,
    input: InputDeclaration::Forbidden,
    reports: true,
    // The remaining fields declare nothing.
#   interruptible: false, clock: false, domain: false, configuration: false, entropy: false,
#   network: false, machine_statistics: false, job_budget: false, reboot: false, sync: false, installer: false,
#   catalog: false, index_store: IndexStoreDeclaration::Forbidden, activation_directory: false,
#   console_input: false, startup: StartupContract::Native,
};

let holdings = ShellHoldings::with_directory();
let CommandLine::Run(run) = parse(b"rm *.log") else { unreachable!() };
let mut expander = Expander::new(b"*.log");
for name in [&b"a.log"[..], b"b.log", b"keep.txt"] {
    expander.offer(name, false);
}
let expanded = Expansion::new(0, expander.finish()?);
let plan = plan_against(&run, REMOVE, &holdings, &expanded)?;
let names = plan.directory.unwrap().names;
assert!(names.iter().map(|(name, _)| name).eq([&b"a.log"[..], b"b.log"]));

// Planned without its expansion, a pattern is refused rather than taken as a name.
assert_eq!(
    plan_against(&run, REMOVE, &holdings, &Expansion::none()),
    Err(Error::Unexpanded),
);
# Ok::<(), Error>(())
```
