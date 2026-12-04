# Examples

`filter < in.txt > out.txt`, where `filter` writes while it reads, through a shell that
writes `in.txt` into the stage and reads `out.txt` back from it:

```
use grant_plan::expansion::Expansion;
use grant_plan::line::split;
use grant_plan::{CommandLine, Error, ShellHoldings, Streams, check_chain};
use grant_plan::{input_file_grant, output_file_grant, parse, plan_against_with_streams};
# use moho_abi::grant::*;
# const FILTER: Manifest = Manifest {
#     program_argument: ProgramArgumentDeclaration::Forbidden,
#     memory_grant: MemoryGrantDeclaration::Forbidden,
#     file: FileGrantDeclaration::Forbidden,
#     directory: DirectoryGrantDeclaration::Forbidden,
#     short_options: ShortOptions::new(b""),
#     output: OutputDeclaration::Bytes,
#     input: InputDeclaration::Required { writes_while_reading: true },
#     reports: true, interruptible: false, clock: false, domain: false, configuration: false,
#     entropy: false, network: false, machine_statistics: false, job_budget: false, reboot: false, sync: false,
#     installer: false, catalog: false, index_store: IndexStoreDeclaration::Forbidden,
#     activation_directory: false, console_input: false, startup: StartupContract::Native,
# };

let holdings = ShellHoldings::with_directory();
let line = split(b"filter < in.txt > out.txt")?;
let input = line.input().map(|name| input_file_grant(name, &holdings)).transpose()?;
let output = line.output().map(|name| output_file_grant(name, &holdings)).transpose()?;
let CommandLine::Run(run) = parse(line.stages()[0]) else { unreachable!() };
let streams = Streams::new(line.stage_sink(0, output), line.stage_source(0, input));
let plan = plan_against_with_streams(&run, FILTER, &holdings, &Expansion::none(), &streams)?;
// The shell would feed the stage and wait on it at once, which one wait point cannot do.
assert_eq!(check_chain(true, &[Some(plan)]), Err(Error::NoReaderStage));
// With the output going to the terminal instead, nothing comes back to the shell.
let mut to_terminal = streams;
to_terminal.set_sink(line.stage_sink(0, None));
let plan = plan_against_with_streams(&run, FILTER, &holdings, &Expansion::none(), &to_terminal)?;
assert_eq!(check_chain(true, &[Some(plan)]), Ok(()));
# Ok::<(), Error>(())
```
