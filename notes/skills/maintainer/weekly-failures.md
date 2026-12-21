# Weekly failures

This section sits apart from [the maintainer skill](SKILL.md) for size alone, to keep that skill
under its word cap.

A crate repository's weekly run is not a pull request gate, so a red one reaches a person only as an
issue. The shared weekly workflow keeps one issue labeled `weekly-failure` open for each red crate
and closes it when a later run is green. The maintainer reads them on every queue check, in both organizations:

```
gh search issues --owner nifeos --owner partsfoundry --label weekly-failure --state open
```

Each open issue gets a lane the same turn, in the repository that holds the issue. The lane reads
the failing job in the linked run, fixes the cause by a pull request, and dispatches the weekly on
the default branch, whose green run closes the issue. An issue left open is a red weekly that
nobody is working.
