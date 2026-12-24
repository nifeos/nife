# Working on nife

The reason behind each rule here is in [design/tenets/](https://github.com/nifeos/record/tree/main/design/tenets).
[Project history](https://github.com/nifeos/record/blob/main/design/tenets/project-history.md) explains old names.

## What this project is

nife is a demonstration OS: a verified-Rust capability microkernel that runs real workloads. An
architect, listed in [ARCHITECTS.md](ARCHITECTS.md), is an experienced engineer who reviews this
project's architecture and outcomes, not the line-by-line builder.

## How to work

Default to autonomous execution, and let an architect steer design forks. Implement complete,
correct, tested, documented and benchmarked milestones. Commit per proven piece, green tests first,
and push after green.

## Read these when the work calls for them

- Before you brief, gate or merge a lane, or clean up after one:
  [maintainer](notes/skills/maintainer/SKILL.md).
- Before any work in a lane: [developer-lane](notes/skills/developer-lane/SKILL.md).
- Before you choose between options, recommend one, or hold work for an architect:
  [decisions](notes/skills/decisions/SKILL.md).
- Before you mint or change the name of a crate, program, module or public function:
  [naming-authority](notes/skills/naming-authority/SKILL.md).
- Before you commit or push in a worktree: [worktree-commits](notes/skills/worktree-commits/SKILL.md).
- Before you run QEMU by hand, or after a session that did:
  [qemu-hygiene](notes/skills/qemu-hygiene/SKILL.md).
- At the start of a top-level session, and before you put a question or a report to an architect:
  [working-with-the-architect](notes/skills/working-with-the-architect/SKILL.md).

## Three principles, and what makes each one hold

[The tenet](https://github.com/nifeos/record/blob/main/design/tenets/three-principles.md) says what
each asks for.

1. The ranking function is the shortest path to a system a customer runs. While that path is
   vacant, the tie breaks toward
   [the fatal risks](https://github.com/nifeos/record/blob/main/design/fatal-risks/README.md).
2. The method is a result: many agents in parallel lanes, one person reviewing. Record it
   [with its caveats](https://github.com/nifeos/record/blob/main/notes/how-this-is-built.md). It works
   because of the gates, the proofs, the honest `BUGS` sections and the review discipline, not the
   speed. This tree passed two hundred thousand lines of Rust in under three months (written
   2026-09-24). A number here changes at the pace of a decision, and counts live in
   [project metrics](https://github.com/nifeos/record/blob/main/notes/project-metrics.md).
3. A newcomer must be able to succeed without asking anyone. Write
   [task-oriented documentation](https://github.com/nifeos/record/blob/main/design/tenets/documentation-standard.md)
   in the tree, with real `EXAMPLES` and an honest `BUGS` section beside the feature.

## Nobody remembers, so build the mechanism that does not need them to

When something must not go wrong, reach for the highest rung that fits:

1. Make the wrong state unrepresentable.
2. A gate that fails loudly, in `script/lint` or CI.
3. A written record at the thing itself, not in a registry.
4. A note, a report, or a comment on a pull request. This is the floor.

"Somebody will notice" is rung zero, and no mechanism. When a higher rung costs more than the failure
does, a lower one can be right: say, where a reader meets it, that it is an exception and a foot gun.
A fact that exists only at a call site or in a report is on too low a rung, so
[move it up](https://github.com/nifeos/record/blob/main/design/tenets/mechanisms-not-memory.md).

## We are all owners: see a problem, drive it to an owner, and if none, own it

Owning is not recording. When the fix is cheap and reversible, make it now. When it is on the
decisions skill's list of expensive decisions, write it up and stop. When you only half understand
it, a refusal carrying its reason is an action.

## Measure first, then decide

When the problem is not understood, measuring is the action. Name the question the data will answer,
and [decide the remediation separately](https://github.com/nifeos/record/blob/main/design/tenets/measure-first.md),
with the data in hand.

## Pull requests and comments an agent writes

Every pull request and comment an agent writes opens with one line, first thing in the body:
`**Lane:** <branch or milestone>`. A lane's draft also names its owner there (developer-lane
skill). No nifeos or partsfoundry repository requires a contribution to say that an agent wrote it;
saying so is the author's choice, neither required nor forbidden (ruled 2026-12-12 UTC).

## Measuring, pushing back, and correcting the record

- Measure, do not argue. Say what each number means and where it is not apples-to-apples, and record
  an honest tie or loss plainly.
- Push back when an architect is wrong, with a technical reason. Do not cave to be agreeable, and do
  not manufacture disagreement.
- Correct yourself loudly. The machine overrules the documentation, and it overrules you; when it
  does, fix the record on purpose.
- Explain on request, however basic, from the ground up, and write it down.

## The rules that hold the codebase together

[The tenet](https://github.com/nifeos/record/blob/main/design/tenets/codebase-rules.md) says what each
buys.

1. All architecture-specific code lives under `kernel/src/arch/`: assembly, `asm!`, system registers,
   CPU-specific behavior.
2. A driver never reaches into a kernel global. It gets what it needs passed in.
3. The system call surface stays narrow and explicit.
4. Assume weak memory ordering.
5. [Architectural parity](https://github.com/nifeos/record/blob/main/design/decisions/0019-architectural-parity.md)
   is a gate. A kernel capability ships on aarch64, riscv64 and x86_64, proven by the same suite, or a scope note
   records the gap and the plan. aarch64 has run only under HVF until krypton boots it.
6. Taking a dependency is a decision. Every crate meets the bar of
   [the dependency rule](https://github.com/nifeos/record/blob/main/design/decisions/0046-dependency-rule.md),
   in every layer, the kernel included. An architect rules on each third-party one, and that rule says
   when one of our own needs no ruling.
7. Anything two binaries must agree on is a crate in `crates/`, never a `#[path]` module.

## The system call surface is a boundary, not a habit

A new method within the established capability model is fine; record its semantics in
`design/decisions/`, not just in code. A method that does not fit the model, or a new system call
number, is a design fork: raise it before building it.

## Testing

[notes/scripts.md](notes/scripts.md) has the commands, `script/test` first. A test proves something
specific that nothing else would have caught. Pure logic belongs in crates that compile for the host.

## Every date in this tree is UTC

Write UTC everywhere: provenance blocks, records, notes and commit messages. Where a date is
load-bearing and the hour is near midnight, record the time too, because a reader cannot recover it
later.

## Comments

[The comment decision](https://github.com/nifeos/record/blob/main/design/decisions/0267-a-comment-states-the-constraint-as-it-is-now.md)
holds the rule for first-party Rust. A comment in a function body states a constraint the code cannot
show: a `// SAFETY:` argument, or a memory ordering and what it pairs with. A doc comment names any
lock the function takes or needs held, and says whether it runs in interrupt context.

## Style

These rules bind every note.

- No em-dashes. Use commas, periods, semicolons, or parentheses.
- No "delve", "comprehensive", "landscape", "moreover", "furthermore", "notably", "it's worth
  noting", "straightforward".
- No sycophantic openers, and no filler conclusions that restate what was just said.
- State [what is in force now](https://github.com/nifeos/record/blob/main/design/decisions/0298-a-document-states-what-is-in-force-now.md).
  History goes in the commit message and the pull request body.
- A ruling in force goes on the main page, never only in an appendix. Name an appendix for its topic,
  not by a date, "part N" or an alphabet range, and a split by size alone states its reason. When a
  page reaches [its cap](https://github.com/nifeos/record/blob/main/design/decisions/0212-a-prose-budget-for-every-document.md),
  cut or move background out instead of adding a file for the new ruling.
- Write in the active voice, in plain, direct language. Vary sentence length. Write like a person.
  [The writing standards](https://github.com/nifeos/record/blob/main/design/decisions/0213-writing-standards.md)
  have the numbers. Spelling is American and measurements metric.
