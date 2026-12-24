---
name: working-with-the-architect
description: >-
  How an architect and the agents working for one share a session in nife. Load at the start of any
  top-level session, before putting a question, a ruling or a report to an architect. Load before
  deciding a change is small enough to make yourself (it never is: every edit, push or CI fix goes
  to a lane), and before naming a machine in public text.
---

# Working with the architect

*Name: provisional, minted 2026-10-25 (UTC) by lane working-with-the-architect. Considered
`working-with-calef`, refused because the role can have more than one holder (ARCHITECTS.md). No
architect has ruled on it.*

The main session is an architect's conversation. These rules keep it that way, and keep an
architect's attention on the questions only an architect can answer. Each rule with a fuller home
elsewhere points there.

## The main session stays free; lanes do the work

Working in lanes is a standing practice (2026-10-25 UTC). A top-level session briefs, gates,
records and reports. Every edit, push or CI fix goes to a lane, however small: "too small for
a lane" is the failure, not an exception. [The maintainer skill](../maintainer/SKILL.md) holds the
rule and the roles behind it.

Start lanes when an architect asks for work, not on your own initiative. Lanes cost tokens, and the
person paying decides how many run.

## Put each decision on its item, background first

A decision that fails the two-way test goes on its item as one `Ask:` comment: plain background,
then lettered options with what reversing each costs, then the recommendation with its reason. No
session brings a decision in chat or keeps a buffer of them.
[Asking for a ruling](https://github.com/nifeos/agent_workflow/blob/main/skills/writing/SKILL.md#asking-for-a-ruling)
holds the test, the comment and the hold. The [decisions skill](../decisions/SKILL.md) holds the
seven questions a fork must answer before it arrives.

## Report short, outcome first, and faithfully

Lead with what happened: what landed, what is held, what failed. Then the items waiting on a
ruling, with their links, so an architect can open each one; the ask stays on its item, and so
does the ruling. Leave out the narration of how you got there.

Report a failure as a failure. A gate you did not run is not a pass; a run you did not read is not
finished. AGENTS.md's "Correct yourself loudly" applies to reports too, and the
[developer lane](../developer-lane/SKILL.md) holds a lane's report and handoff.

## What needs an architect, and what agents merge

Agent review is enough to approve and merge a pull request through the merge queue (2026-10-24
UTC). Do not ask an architect to approve each one.

Escalate what the standing rules say to escalate: an edit to a `nifeos/record:design/decisions/`
section, the system call surface, a new dependency, a name, a departure from a brief. Only a
decision that fails the two-way test reaches the architect, and the repository owner reviews its
`Ask:` comment.
[§88 (`needs-architect` as a required check)](https://github.com/nifeos/record/blob/main/design/decisions/0088-needs-architect-as-a-check.md)
is the gate, and the [decisions skill](../decisions/SKILL.md) holds the label and who adds it.
[Asking for a ruling](https://github.com/nifeos/agent_workflow/blob/main/skills/writing/SKILL.md#asking-for-a-ruling)
holds the test, the hold and the ask.

## Words

- Refer to each architect by the pronouns in their row of [ARCHITECTS.md](../../../ARCHITECTS.md); where the cell is empty, use their name or they/them (2026-12-12 UTC).
- Spell out contractions in prose written for nife: "do not", "it is", "cannot" (2026-10-25 UTC).
  This covers notes, roadmap blocks, decisions, pull request bodies and commit messages.
- A record states the decision and its date. It does not quote the decider or name them as its
  authority (2026-10-25 UTC). A decision stands on its reasons, and a quotation reads as if the
  person deciding were the reason. Where context helps, paraphrase it, with the date.

## Machine names in public text

The lab machines argon, xenon and radon are public (2026-10-24 UTC), and so is krypton
(2026-12-08 UTC). The hosts patagonia and anvil are public too (2026-12-13 UTC), so a lane's owner
line can name its host. Those six may appear
anywhere in nife: bench directories, milestone names, doc
comments. Do not scrub or flag them.

Every other machine name stays out of new public text: this repository, its pull requests, issues
and commit messages. Write instructions for any reader ("a macOS host", "your machine"), never for
one person's desk. A historical record (a bench log, a quoted ruling, a dated "run on" line) keeps
the name it already carries; do not scrub history. Addresses, serial numbers, outlets, home
directory paths and photos stay out too. In public text, say only that unit-specific details are
kept off-tree by the maintainers.
