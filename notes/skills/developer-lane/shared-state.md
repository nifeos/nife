# Shared state: the tree's, and the machine's

This section sits apart from [the developer lane skill](SKILL.md) for size alone, to keep that
skill under its word cap.

The integrator assigns anything global to the tree at merge; a lane never claims it.
Concurrent lanes cannot see each other, so a lane that reaches for a shared resource is guessing.
The collisions that produced this rule are in
[design/tenets/shared-state.md](https://github.com/nifeos/record/blob/main/design/tenets/shared-state.md).

- `nifeos/record:design/decisions/` section numbers. Preferred: a lane does not touch `nifeos/record:design/decisions/` beyond
  recording a ruling the architect gave it, puts the reasoning in `notes/` and in its report, and the
  integrator mints the section at merge.
  If a lane must write the section to make its own gates pass, the number is provisional: say so in
  the report, and expect renumbering.
- Milestone numbers a lane mints are provisional the same way. When one collides, renumber the
  block's file and H1, the commits that name the number,
  and the pull request title, but keep the branch name. Renaming the head branch of an open pull
  request closes the pull request (#1901, 2026-10-10 UTC, cut as 868 and merged as 871). The pull request title carries the new number,
  and the body's first paragraph gives the old number, the branch it kept and why. The block states
  only the milestone as it now is (§298 (a document states what is in force now)). `script/lint`
  4b finds the moved block when its slug equals the branch's or its text names the branch, so a
  lane that also retitles writes the branch name into the block. `script/claim` refuses a number
  an open pull request's title or branch already holds.
- Counts that span the tree. Take such a number at merge, from the merged tree.

Some shared state is global to the *machine*, not the repo, and `rustup toolchain link` is the one
that has bitten. Until 2026-10-10 every worktree linked one `nife-dev` name, and every lane that
gated took it from the others. Each worktree now links its own, `nife-dev-<directory>-<hash>`, so a
lane takes nothing, reports nothing and relinks nothing. Leave the bare `nife-dev` alone: lanes cut
before that date still write it, and the maintainer removes it once they are gone
([`briefs/merge-and-cleanup.md`](../../../briefs/merge-and-cleanup.md) step 4). The mechanism is in
[`notes/std.md`](https://github.com/nifeos/record/blob/main/notes/std.md).

An unmerged branch is either abandoned or it is holding knowledge that is not on `main`, and the
second case is a bug in where the knowledge lives. Nobody reads branches. If a branch holds a
finding worth keeping, land the finding in `notes/` and then delete the branch; do not keep the
branch as the record.
