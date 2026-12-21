# Instructions for agents

Instructions an agent reads when one kind of work calls for them, each a directory holding a
`SKILL.md` in the open Agent Skills format (https://agentskills.io/specification).
`AGENTS.md` links every one with the moment to read it, so an agent that only reads files
reaches them by following links; `.claude/skills/` and `.agents/skills/` hold symlinks to these
directories, so tools that load skills find them too. They were moved whole out of `AGENTS.md`
on 2026-10-06 (UTC).

Name: ratified 2026-10-06 (calef, pull request #1726). Refused `notes/agents/` (read as a
roster of agents rather than instructions for them). His ruling: "notes/skills/". The six entry
names below were ratified the same day in the same place, in his words "The entry names are fine
as they are". This block covers them: `script/names` reads it for every entry here that holds
a `SKILL.md`. The seventh, `working-with-the-architect`, is provisional, and its own `Name:` block
says so.

`helpers/agents-index-check.py`, run by `script/lint`, fails when this table, the directories,
`AGENTS.md`'s links and the symlinks disagree.

| Name | Description | When to read it |
|---|---|---|
| [`maintainer`](maintainer/SKILL.md) | The maintainer and steward roles in nife. Load before briefing a lane, launching or resuming developers, choosing how many lanes to run, gating or merging a lane's pull request, pruning worktrees, or reporting queue depth; a top-level session in nife is the maintainer. | Before you brief, gate or merge a lane, or clean up after one. |
| [`developer-lane`](developer-lane/SKILL.md) | Rules for a developer lane in nife, one milestone in its own worktree and branch: the claim, what a lane may never do, never polling CI, stops, the report and handoff, identified work and shared state. Load first, before any work in a lane, and when briefing one. | Before any work in a lane. |
| [`decisions`](decisions/SKILL.md) | How nife decides and takes a question to an architect. Load before choosing between options or recommending one, and when something may be an architect's call (a design fork, a wire format, a name, the system call surface, a new dependency, a design/decisions/ section, a published number). Load before holding work for one, adding needs-architect, writing a "## What I need from you" comment or a PROPOSED decision file. | Before you choose between options, recommend one, or hold work for an architect. |
| [`naming-authority`](naming-authority/SKILL.md) | Who names things in nife. Load before minting, choosing or changing the name of a crate, program, module, script or public function, or before ratifying or performing a rename. Names are an architect's call, so ship a provisional name, say so, and never rename on your own initiative. | Before you mint or change the name of a crate, program, module or public function. |
| [`worktree-commits`](worktree-commits/SKILL.md) | Committing in nife. Load before committing, pushing or saving work aside in a lane worktree: never git stash, never rewrite a commit once it is pushed, bring main in with a merge. | Before you commit or push in a worktree. |
| [`qemu-hygiene`](qemu-hygiene/SKILL.md) | QEMU hygiene in nife. Load before running QEMU by hand (a demo, a boot, an interactive run) and after any session that ran it: bound every run with helpers/qemu-bounded.sh, and find a leaked QEMU without killing another lane's gate. | Before you run QEMU by hand, or after a session that did. |
| [`working-with-the-architect`](working-with-the-architect/SKILL.md) | How an architect and the agents working for one share a session in nife. Load at the start of any top-level session, before putting a question, a ruling or a report to an architect. Load before deciding a change is small enough to make yourself (it never is: every edit, push or CI fix goes to a lane), and before naming a machine in public text. | At the start of a top-level session, and before you put a question or a report to an architect. |
