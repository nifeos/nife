---
name: decisions
description: >-
  How nife decides and takes a question to an architect. Load before choosing between options or
  recommending one, and when something may be an architect's call (a design fork, a wire format, a
  name, the system call surface, a new dependency, a design/decisions/ section, a published number).
  Load before holding work for a one-way call, posting an `Ask:` comment or writing a PROPOSED
  decision file.
---

# Deciding, and taking a decision to an architect

Where this says "this file", it means `AGENTS.md`. Its name was ratified by calef on 2026-10-06
(UTC); notes/skills/README.md records it.

## Move fast on what can be undone; be methodical on what cannot

calef, 2026-08-05. The ladder above says how hard to make a thing hold. This says how much care to
spend deciding it. The reasoning behind each category, and the two failures of record, are in
[design/tenets/reversibility.md](https://github.com/nifeos/record/blob/main/design/tenets/reversibility.md).

Most decisions here are reversible and should be made quickly, by whoever is holding the problem.
Code, notes, roadmap wording, which milestone a lane takes, how a script is structured. Deliberating
them costs more than getting them wrong, and deliberating them *with an architect* costs an
architect's attention, which is the scarcest thing in this project.

Speed matters in itself: delay has a cost even on a reversible decision, so waiting is never free
and never the safe default. Calculated risk is expected: once you have weighed the risk, act under
the uncertainty that remains, because on a reversible decision a reasonable bet now beats extensive
study.

A few decisions are expensive, and the expense is almost never the code. Be methodical on these:

- Anything two programs agree on. A wire format, an opcode number, a packed word.
- Names. A name lands in dozens of call sites, in a reader's head, and in the vocabulary people use
  to disagree. This is why names are an architect's call, and why a lane ships a provisional one
  instead of waiting.
- Dependencies, §46 (thin primitives or whole subsystems), especially in the shipping graph.
- The system call surface: §10 (the capability-based microkernel process model) and §16 (object
  revocation), which every future program is written against.
- Facts that leave the machine: a published claim, a benchmark number a stranger quotes, a secret
  material once stored. This is the truly irreversible category.

The test is not "can I revert the commit". It is "who else has already acted on this".

Two mechanisms exist to widen a door that looks narrow, and both should be used rather than
deliberated around. A provisional name converts a naming decision from expensive to cheap by saying
out loud that it is not settled. A recorded limitation in a `BUGS` section does the same for a
design compromise. Reach for these instead of stalling.

Agents made code dramatically more reversible and records no more reversible at all. So the mistake
to guard against is spending on the wrong side of the line: deliberating over code while committing
quickly to a name.

## Elegance and performance beat implementation convenience

Ruled 2026-08-16: this project is not built out of convenience, and the whole enterprise
is inconvenient. An argument that reduces to "this option is less work to build" is arguing against
the project's reason for existing. The failure mode is not laziness, it is a recommendation that
sounds like design: a case made in the vocabulary of architecture whose actual load-bearing clause
is effort. The worked example, and why agents moved the balance further, are in
[design/tenets/elegance-over-convenience.md](https://github.com/nifeos/record/blob/main/design/tenets/elegance-over-convenience.md).

The test, and it is one question. *Would I still choose this if both options were the same amount of
work?* If the answer is no, the recommendation is about effort and must say so out loud, in those
words, so the reader can weigh it as effort rather than mistake it for judgment.

It is not a license to gold-plate. Elegance here means the option with fewer moving parts, fewer
things to remember, and fewer places to be wrong. It does not mean more abstraction, more
generality, or more machinery: those are usually *less* elegant and always more to maintain.

Performance belongs in the sentence for the same reason. Measure rather than argue (`script/bench`,
the icount tripwire, the honest ties). A recommendation that trades measurable performance for a
prettier structure owes numbers, not adjectives.

## Open decisions, and work waiting on an architect

Open decisions live in a file, not in a conversation. One waiting on an architect goes in
`nifeos/record:design/decisions/` marked [`status: PROPOSED`](https://github.com/nifeos/record/blob/main/design/decisions/README.md), one file each: what is
being decided, the options, the recommendation with its reason, and what is blocked until it is
answered.

Work waiting on a decision goes on its item in the one queue and one ask form that
[Asking for a ruling](https://github.com/nifeos/agent_workflow/blob/main/skills/writing/SKILL.md#asking-for-a-ruling)
holds. No session brings a decision in chat or keeps a buffer of them. The decision-maker reads
`label:needs-architect org:nifeos org:partsfoundry` and picks items in their own order.

Only a decision that fails the two-way test goes to the architect: a one-way door, security and
trust, money, an outward step, a public name, or a standing approval. Any other decision is a
two-way door: it never carries `needs-architect`, and the repository owner rules it provisionally
(`nifeos/agent_workflow` `agents/repo-owner.md`, "Asks"). The ask's author posts one `Ask:` comment
on the item in the fixed form, adds `blocked` to keep it out of every lane, and makes a ready pull
request a draft; the author never adds `needs-architect`. The repository owner reviews the ask at
its next turn and checks the `Fails the two-way test:` line first. When the line is missing or its
reason does not hold, the owner rules the ask. When the reason holds, the owner replaces `blocked`
with `needs-architect`. The decision-maker replies on the item with a line that starts `Ruling:`.
The repository owner's `ruling.py apply`, or `script/record-ruling` for a ruling given outside
GitHub, swaps `needs-architect` for `architect-ruled`; without that label the drain adds the hold
to a moved surface again.

The `needs-architect` label is the architect's queue, so `gh pr list --label needs-architect` and
`script/architect-queue` show the items ready to rule. It names the role, not the person. A thing
lands there when it is outside standing merge authority: the system call surface, a new dependency,
or a `nifeos/record:design/decisions/` section owed. The repository owner adds the label after
reviewing the ask; two bots also add it when a diff touches an architect's surface, the labeler and
the merge drain (`surface-no-hold`). When a label is already on, the author posts the `Ask:` comment
and leaves the labels alone; the repository owner reviews the ask with the label on. While a rule
still fires, only the architect's ruling releases a hold that one of these bots added: the owner
posts its reading as a recommendation, and does not rule it provisionally or remove the label (ruled
2026-12-24 UTC, #5240). The labeler takes back a label a bot added when no rule fires any longer and
the pull request holds no ask or ruling (`helpers/architect-label-unflag.sh`). An edit to a
decision is the architect's to approve unless it is bookkeeping: a link retargeted, a backticked
path moved, a paragraph rewrapped (calef, 2026-10-11 UTC; §88 (`needs-architect` as a required
check)'s amendment). A changed word still asks, a renamed identifier included.

- A send-back swaps `needs-architect` for `held-by-lane` (2026-10-06). When a ruling asks the lane
  for a change, take `needs-architect` off, put `held-by-lane` on, and add `architect-ruled` if the
  ruling covers the diff. The `architect hold` check fails on `held-by-lane` even beside
  `architect-ruled`, the labelers do not re-add `needs-architect` while it is on, and the merge
  drain dequeues it. The lane removes it in the push that carries the change. It is a label rather
  than a return to draft because drafts skip CI, and the rework needs its gates.
- Record a ruling with `script/record-ruling`, which posts it and swaps `needs-architect` for
  `architect-ruled` (plus `held-by-lane` on a send-back) in one step. In the tree, write the ruling
  as the rule in force, with its date, rewritten in place. The ruling it replaces and the
  conversation that led to it stay on the pull request and in git, and a replaced decision's
  frontmatter names its successor (§298 (a document states what is in force now)).

The merge drain flags an item carrying `needs-architect` with no open `Ask:` comment as
`hold-no-ask`, and never removes the label itself (helpers/needs-maintainer.jq). It does not add
`needs-architect` to an ask: the repository owner adds it after review, or a surface rule does.

The watchers run unattended as `nife-smelter[bot]` in scheduled Actions workflows (calef,
2026-09-23; the watch that reads a machine's own lane worktrees stays per developer). A session
confirms they are alive *and reads what they already found*, because `merge-drain.sh` posts once per
stall and then goes quiet by design. [`briefs/session-start.md`](../../../briefs/session-start.md) is that
check, deferring the queue read to [`briefs/survey-the-queue.md`](../../../briefs/survey-the-queue.md). A
queue reports, it does not resolve. [`notes/merge-queue.md`](https://github.com/nifeos/record/blob/main/notes/merge-queue.md) has the
workflows.

Do not try to route this by requesting a review. GitHub silently refuses a review request from the
pull request's own author: `gh pr edit N --add-reviewer calef` returns success and sets zero
reviewers, because every pull request here is authored under calef's account by the `gh` token.
Assignees and labels do work; reviewers do not.

Stop for an architect only when it is genuinely the architect's call: a design fork not
already decided, a test that will not pass after real effort, a hardware or external dependency, or
the machine contradicting the plan. Otherwise proceed and report what you did.

A crate's review package has its own test, [clearing a
package](https://github.com/nifeos/record/blob/main/notes/crate-reviews.md#clearing-a-package). A
package it clears, and the repository for a move already ruled, are not asked again.

## A ruling is asked plainly, on its item

Ruled 2026-10-24 (UTC), after three questions in a row came back unanswerable for want of context.
Each answer changed once the context came first: one moved off the recommended option, and one
gained two hosts nobody had listed.

Each `Ask:` comment follows the fixed form in
[Asking for a ruling](https://github.com/nifeos/agent_workflow/blob/main/skills/writing/SKILL.md#asking-for-a-ruling).
Two to four short `Background:` paragraphs come first. They say what the thing is, why it matters
now, and what constrains it. Then the lettered `Options:`, each stating what reversing it costs,
and the `Recommendation:` with its reason. No lane jargon appears in the question itself: no queue
layouts, crate names or milestone shorthand that the background did not explain. Name the
constraint and not only the shortlist, because an architect often brings an option nobody listed.
Write one ask per item, with no separate section of questions in a pull request body; the ask
comment is the one form for a decision, and a question asked only in chat is not in the queue. The
`Ask:` comment opens with `Ask:`, not with the `**Lane:**` line; it is the one exception to that
line rule in `AGENTS.md`. A task for a person that needs the merge first goes under
`## After this merges`.

## A fork reaches an architect with its questions already answered

Ruled 2026-08-18: a lane does not only surface a problem. It investigates and
proposes solutions, so that the questions an architect usually asks to decide need not be asked. A fork
that reaches an architect having spent that attention on lookups anyone could have run has been
mishandled, even if it arrived with a tidy list of options. This binds whoever presents the fork,
which is usually the maintainer rather than a lane.

The seven questions. A proposal that cannot answer one should say so rather than leave it implied.

1. What else was considered, and why did each lose? A refusal with a reason for each, not a list.
2. What does this tree already do in the analogous case? Almost always one grep, and it usually
   decides.
3. What is the prior art outside the tree? Read, not recalled; a claim from memory is marked as
   such. [Prior art, and the source code follows](#prior-art-and-the-source-code-follows) says which
   systems to read.
4. Is the premise true? Verify the framing before defending a position inside it.
5. What does each option cost, measured rather than asserted?
6. How reversible is it, and who has already acted on it?
7. Would we still choose this if both options cost the same? If the answer is no, the recommendation
   is about effort and must say so in those words.

The tell that a proposal is not ready is that it argues rather than shows. Questions 2 through 5 are
all lookups. If the presenter is reaching for an adjective where a command would do, the work is not
finished.

Two limits, so this does not become a tax. Recommend on reversible forks; give options only on
irreversible ones (the *move fast* tenet's list). And a fork only earns a lane when nobody can say
what the options cost: if an architect can answer in a sentence, researching first spends more than
a wrong answer would. Guard against proposal-shaped procrastination, because a lane is not a place
to put a question you are avoiding.

## Prior art, and the source code follows

Ruled 2026-12-03 (UTC). One rule covers the prior art a decision cites and the source an
implementation follows.

- Read the BSD that is strongest for the subject: OpenBSD, FreeBSD or NetBSD. Say why that one, and
  show the others where they differ.
- Linux is only a cross-check, never the model.
- Check the license of each file you follow, in every tree. The BSD trees also hold four-clause,
  CDDL and GPL files. A permissively licensed Linux file counts as a permissive source once that
  file's own license has been checked.
- When Linux is the only evidence of a hardware fact (an erratum, a timing), record the fact with
  its citation. Prefer the datasheet, a BSD or our own measurement when one exists. Write the code
  without following Linux's. For anything bigger than a constant, one lane extracts the facts and
  another writes the code.
- Which source's spelling of a register, field or constant is cited is in
  [design/naming.md](https://github.com/nifeos/record/blob/main/design/naming.md) ("Registers and constants").
- Finished work is not redone.
