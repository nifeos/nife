**Lane:** <branch or milestone>

<!--
Delete the line above if no lane wrote this pull request. A lane writes it first thing in the body
so the board and the scripts can tie the pull request to its lane.
-->

## What changed, and why

<!-- The diff shows what. Say why, and say what you decided against. -->

## Gates

<!--
`script/ci-build` with no arguments runs every check a pull request must pass, cheapest first, so a
formatting slip costs twenty seconds rather than the whole run. Paste the result, or name what you
ran and what you skipped and why. "Not run" is an answer; a missing answer is not.

The checks are NOT listed here on purpose. `script/ci-build --list` prints them, and this template
carried a list that said "five" while the script ran six, because a set written down twice rots in
one of the two copies. That is the defect milestone 286 removed; do not put it back.
-->

- [ ] `script/ci-build`

## Identified work

<!--
AGENTS.md: work this change found but is not doing leaves in one of exactly two shapes, and "worth
doing someday" is neither. Either a proposed milestone (the integrator mints the number at merge),
or a `BUGS` entry written where a reader meets the feature. Say "none" if there is none.
-->

<!--
If the change is a one-way decision, post one `Ask:` comment on the pull request. A one-way decision
is a design fork, the system call surface, a new dependency, a public name, or anything two programs
agree on. Write the comment in the fixed form (nifeos/agent_workflow `skills/writing/SKILL.md`,
"Asking for a ruling"), add the `blocked` label, and keep the pull request a draft. Never add
`needs-architect`: the repository owner reviews the ask and adds it. Do not put the ask in the body.
-->
