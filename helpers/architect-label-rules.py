#!/usr/bin/env python3
"""The diff-reading half of `needs-architect` (§88): a predicate over a unified diff.

§88 (`needs-architect` as a required check, rather than as a script's restraint) built the
enforcement half -- `architect-hold.yml` fails while the label is present -- and named plainly what
it did not build: *"a check that reads the diff and demands the label when the system call surface or
the dependency graph moved... the second is the real answer."* `.github/workflows/coe-architect-
label.yml` built that answer for one shape, a correction of error. This is the general one, wired
by `.github/workflows/architect-label.yml`.

This module is a predicate: it reads a unified diff (as `git diff --unified=1000000 base head`
produces, so every file's diff is one hunk holding the WHOLE file, changed lines marked) and reports
which of six rules fired, and where. With a diff on stdin and no base it never talks to GitHub;
`--against` and `--base-rev` run `git`, and rules 1 and 3 may fetch from the network: rule 1 the
history of `nifeos/moho_abi`, rule 3 a crate. `--selftest` below runs
against literal fixture strings plus a small temporary git repository, with no network, cheap
enough for `script/lint-fleet` to run on every invocation. It also checks the paths the rules name
against this tree (`stale_rule_paths`). `--against MAIN HEAD` makes the diffs itself, one from each
merge base, and is what the workflow and the merge drain call.

    python3 helpers/architect-label-rules.py --selftest        # fixtures; script/lint-fleet runs this
    python3 helpers/architect-label-rules.py --against origin/main HEAD [--ruled N:SHA]...
    $(python3 helpers/architect-label-rules.py --diff-command) BASE HEAD |
        python3 helpers/architect-label-rules.py
        # (the flags keep the checkout's attributes and settings out of the diff the rules read)
        # prints one "rule: file: line" per match on stdout, exits 0 if anything fired, 1 if
        # nothing did, 2 on a usage error, 3 if it crashed, 4 when --against finds no merge base.
        # A crash is 3 rather than Python's own 1 so that it can never read as
        # "nothing fired" (milestone 641 (a mechanism that reports clean says over how many units,
        # and zero is loud), provisional): the workflow routes 2, 3 and 4 to a person.

Two things hold for every rule. A file whose code is the same at base and head, comments dropped
and each identifier the diff renames at its declaration read under its new name (`code_unchanged`,
`diff_renames`), moved no number, error or byte, so rules 3, 4 and 6 are quiet on it (rule 3
on its whole crate). And `--against` keeps a finding only when the diff from every merge base
yields it, and drops one in a file that an open pull request carrying `architect-ruled` (and not
`held-by-lane`) holds byte for byte at the same base (`drop_ruled`). A pull request that already
carries `architect-ruled` or `held-by-lane` is answered: `--against` returns nothing for it before
it runs `git` (`--label`), and a dependency finding is kept once per package even when several
manifests make the same change (`drop_manifest_echoes`, both nife#4947).

While a rule still fires, only calef's ruling releases the hold; a provisional ruling by the
repository owner is a recommendation. A ruling that names the covered changes releases it for the
head its final review read (`ruling.py release` in nifeos/agent_workflow; the merge drain leaves
that head alone and adds the label back on any later commit), and a change that no ruling names
still holds. A false match that text can prove false is fixed here, with a fixture. The labeler takes back a label a bot added when no rule fires any longer and the pull
request holds no ask or ruling (`helpers/architect-label-unflag.sh`).

# The six rules (the brief's wording; this file is the one place that has to agree with it)

1. **abi-surface**: a diff moves `moho_abi`, the binary interface, to a commit whose
   `version-table.txt` differs from the one at the base's pin: a number, error, service code, call
   shape or layout word that every program is compiled against. Read from each changed manifest and
   lock; a source the base already has is quiet, and so is a pin removed. It also fires on a source
   that is not `https://github.com/nifeos/moho_abi` at a full commit or a release tag, a commit
   with no pin at the base to compare or off the first-parent line of that repository's main, and a
   table that cannot be fetched or read. A manifest tag pin's commit comes from `Cargo.lock`, so a
   manifest tag pin alone adds no source and a source that is neither still fires.
2. **dependency**: a (name, version requirement) entered a `Cargo.toml` that the base tree does not
   already have. Computed per file as head's external deps minus base's, then dropped if the pair
   is in any manifest at the base revision (vendored ones included) or the name is locked in any
   base `Cargo.lock` at a version the requirement admits. So a dep already in the graph at that
   version does not fire (#1597), a features-only change does not, an in-tree `path = ` entry never counts,
   and a dep moved to a version nothing at the base uses DOES fire. The base comes from
   `--base-rev REV`; without it nothing is known and every changed dependency fires. Manifests
   are read with a TOML parser, so a dependency in a table of its own (`[dependencies.name]`)
   counts, and with main's line reading as well, so a dependency either reading sees entering
   fires. A head manifest that does not parse as TOML 1.0 (a TOML 1.1 trailing comma, say) fires
   on its own: its dependencies cannot all be read. A change of where cargo fetches a dependency
   fires even at a known name and version: a `git` or `registry` source or a `package =` rename
   entering a dependency (unless a base manifest already gives that same name that same source), a
   source leaving a dependency that stays (a move from crates.io onto, or between, our own pinned
   crate and an in-tree path is excepted; a move from one of those to crates.io fires), a `path`
   leading outside the tree or into `.git` once the tree's symbolic links are followed, a symbolic
   link that leads outside the tree and did not before or now leads somewhere else (added,
   retargeted, renamed, or brought out by a link it passes through), a link added or retargeted
   under a name cargo reads, another file renamed whole onto such a name, any `[patch]` or
   `[replace]` entry added, changed or removed (one added or changed in any manifest to an in-tree patch some base
   manifest already holds excepted), a change of the `patch`, `source`, `registries`, `registry`,
   `paths`, `include`, `http`, `net` or `unstable` keys of a `.cargo/config.toml` or
   `.cargo/config`, a source a `Cargo.lock` gains (a package already there taking another source,
   a git commit moved included, or a new package from anywhere but crates.io; our own pinned
   crates, whose locked commit is their rev or the commit a release tag names, and paths excepted,
   and any name and source other than crates.io some base lock records), a lock that does not
   parse, and a lock removed that held a source other than crates.io and our pins.
   Since calef's ruling of 2026-11-09
   (UTC), a dependency on one of our own crates is approved in advance and does not fire when it is
   a git dependency whose URL is `https://github.com/partsfoundry/<repository>` or
   `https://github.com/nifeos/<repository>` (a trailing `.git` is allowed) and either `rev` is a
   full 40-hexadecimal-digit commit or `tag` is a release tag (`v<version>` or
   `<package>-v<version>`), with no `branch`. The ruling of 2026-12-25 (UTC, option C on
   `nifeos/nife#5357`, recorded in `nifeos/record#901`) adds the release tag to that approval, in a
   manifest and in a `Cargo.lock` source
   `git+https://github.com/<org>/<repository>?tag=<release tag>#<commit>`: a branch, a non-release
   tag, a short rev, no rev, another organization, or a look-alike such as `nifeos-fork` still
   fires.
   Third-party dependencies are unchanged (§46). Known gaps, both deliberate: (a) a crates.io
   dependency whose name is a first-party crate but not on the publish allowlist still fires,
   because no other reliable list exists (the organization's repositories include non-crates and
   `packages/homes.toml` names homes rather than crates); (b) the rule cannot tell that the commit is
   on that repository's main, nor that a tag exists, was made by the release app, or names the
   stated version, which a reviewer checks until a lint does.
   The ruling of 2026-11-25 (UTC) extends that approval to the same crates in the `partsfoundry`
   organization, where the crate repositories are moving, so both organizations count as our own.
   The ruling of 2026-12-07 (UTC, option A, nife#4577) extends it again to our own crates taken from
   crates.io, when the crate's own release workflow published the version: a crates.io requirement
   for a crate named in the base tree's `crates/publish-allowlist.txt` does not fire (a plain
   version requirement only; a `git`, `registry`, `package` or `path` key in it still reads as
   before). The allowlist is read from the base, so a pull request cannot approve itself by adding
   its own crate to it. A third-party crate fires, and so does a first-party crate not on the
   allowlist unless the lock evidence below proves it moved to its own registry release.
   The same crates may also move their source from a git dependency on their `partsfoundry` or
   `nifeos` repository to that plain crates.io requirement, in a manifest and in the lock, without
   firing (nife#4577 did so for `generational_table`). Since nife#4947 that holds for every pinned
   first-party crate, allowlisted or not, when the diff's own evidence proves the move is to that
   crate's registry release: the head lock entry carries
   `registry+https://github.com/rust-lang/crates.io-index` and a checksum, and its base source is
   a git pin on one of our repositories for the same package name. Where the evidence is
   incomplete the rule fires, and the question says which of the two it reads the change as, a
   move to that crate's own registry release or a move away from our crate. Any other source
   change still fires: to a foreign git, a path, another registry or a `package` rename, and a pin
   on a look-alike organization such as `partsfoundry-fork` is third-party.
3. **format-crate**: a version constant, magic value, or documented on-disk layout moved in a crate
   that is classified, from its own head content, as a format crate: it declares a `pub const`
   ending in `VERSION` or `MAGIC`, or its module doc carries a markdown table with a `version`
   column (the two tells the brief names). A crate whose code did not move does not fire at all.
   Otherwise firing is on a changed `VERSION`/`MAGIC` constant line, or a changed doc or block
   comment line (`//!`, `///`, `/* */`) outside test code that states a layout (a markdown table
   row, `offset`, `width`, `bit N`, an `N..M` range). A `///` block directly above a changed `fn`
   describes that function, not a byte of a format, and does not count (nife#4344: a new method's doc
   named a register `offset` and cited `bits 35:32` of it); a table row in it still does. A plain `//` comment, a line under `#[test]`
   or `#[cfg(test)]`, and a removed/added pair (in one file or across the diff) with the same
   constant or the same numbers and layout words do not fire: an identifier renamed in the
   sentence, a constant moved to another crate, `pub(crate)` widened to `pub`. A `bits N` statement
   that one side wraps over a line break pairs too, within one file, when every wrapped statement
   the diff changes finds its partner. A crate the diff adds
   whole, with no removed side to pair against, is read against the revision the base pins it at
   (a first-party git dependency at a full commit or release tag): when its `VERSION`/`MAGIC` constants equal that
   revision's, name and value alike, none of them fires, and a layout statement the pin also holds
   does not either (#4296, boot_ladder and file_system_fixture returning from partsfoundry). A
   changed value, a renamed, added or dropped constant, a layout statement the pin lacks, a crate
   the base does not pin, a layout statement of the pin gone from the head, a value written over
   more than one line, and a revision that cannot be fetched (the rule reads GitHub with `gh`'s
   credentials, so a private repository resolves where `gh` can read it, and a network or
   permission failure asks a person) all still fire.
4. **spawnproto**: a `pub const` changed in a file named `spawn_protocol.rs` (the wire layout
   `crates/program_table/src/spawn_protocol.rs` documents; matched by filename rather than the one path in
   the tree today, so a second one elsewhere is still caught). A removed `pub const A: T = V`
   paired with an added `pub const B: T = V` (same type, same value) is a rename and does not fire;
   a changed value, an added constant with no removed partner, and a deleted one do.
5. **decisions**: `AGENTS.md` or `CLAUDE.md` (a link to it) changed at all, renamed or deleted
   included, or a `design/decisions/*.md` file (excluding
   `README.md`, which says how the directory works and holds no decision) changed OUTSIDE its YAML frontmatter block (the first `---`-delimited
   section) by more than bookkeeping. A decision file renamed or moved, into, out of or inside
   design/decisions/, fires on the path change alone, whatever its body says. A frontmatter-only
   edit (a status flip, a date) is provenance, not the decision's substance, and does not fire.
   Nor, since calef's ruling of 2026-10-11 (UTC), does a bookkeeping edit: the body reads the same
   once link targets, backticked
   repository paths, wrapping and whitespace are normalized away, and a relative link rewritten as
   the qualified path `nifeos/<repository>:<the same target>` reads as the link (`rule_decisions`
   has the exact terms). A changed word, number, quotation, heading, list item or table cell fires, and so does
   a link added or removed rather than retargeted.
6. **system-call-error**: a changed code line in `kernel/src/system_call.rs` (or
   `kernel/src/system_call/`) that names an `Error::` variant: a method returns an error it did not, or
   stops returning one. Added by lane/architect-queue, 2026-10-06 (UTC), after #1745's forged-cursor
   refusal went unlabeled. A line removed and re-added verbatim (a move) pairs off; comments do
   not count. Measured over the 31 merges that touched the file from 2026-09-01 to 2026-10-06: it
   fires on 13 (#1678 #1665 #1644 #1630 #1360 #1418 #1383 #1378 #1351 #1373 #1366 #1372 #882), and
   5 of those were labeled at the time. The breadth was ruled on #1792, 2026-10-06 (UTC): keep
   it broad. The other 8, classified by reading each fired diff, so a later narrowing is measured:
     changed what a caller can receive (4): #1351 (notification methods, new NotPermitted and
       WrongObject), #1373 (`RETYPE` takes a count; OutOfMemory on zero), #1372 (a per-client
       window refuses with NotPermitted), #882 (port-range methods, NotPermitted and BadMethod);
     false alarms, a refactor returning the same error on the same path (4): #1644
       (`current_cap` moved onto the revocation hold), #1630 (lookup code moved to `sched.rs`),
       #1366 (the capability-table-full path restructured), #1665 (`retype_page` hoisted out of
       a closure, still OutOfMemory).
   Narrowing to added lines would keep all 4 true ones and drop only #1630 of the false ones.

# Measured rate, 2026-10-04 UTC

The bot's own comments on the 70 most recent PRs labelled `needs-architect` or `architect-ruled`
(one count per PR per rule; "true" means a new or changed wire value, system call number, dependency new
to the graph, or a decisions edit):

    rule          true  false  the false ones
    abi-surface      2      1  #1584 rename, value unchanged
    dependency       1      1  #1597 redox_syscall 0.9.0, already in three manifests
    format-crate     2      7  `//!` prose (#1289 #1369 #1374 #1443 #1511 #1527), a diagram (#1584); now quiet, #1402 still fires
    spawnproto       3      3  #1377 #1419 #1421: IMAGE_MAXIMUM_PAGES, not in those PRs' diffs (not reproduced)
    decisions       23      0  by definition; about 7 are link or rename sweeps (#1369 #1371 #1374 #1427 #1510 #1527 #1289)

Narrowed on this evidence: rules 1, 2, 3 and 4 (above). Decisions was left alone that day, on the
reasoning that a sweep is still an edit to a ratified record. calef overruled that for bookkeeping
on 2026-10-11 (UTC), after approving #1953 by hand: "I need to review and approve decisions, but I
don't think I need to approve minor bookkeeping edits like this one." The next section measures
the narrowing.

# decisions' narrowing, measured 2026-10-11 UTC

Rule 5 rerun, before and after, over every pull request merged from 2026-09-04 to 2026-10-11 that
touched `design/decisions/` or `CLAUDE.md` (75), plus #1953, each diffed from its merge base to its
head as the workflow does. The old rule fires on 73 of them (387 file firings), the new on 71 (364).
The 23 files that went quiet are in 6 pull requests, and a word diff of each shows nothing changed
but a path or a link target. The 2026-10-04 list, plus #1953:

    pr     before  after  what the edit was
    #1369  -       -      no decision file in its merged diff; stacked on #1427 when the bot
                          fired, it carried #1427's files (below), so it was not a sweep
    #1371  -       -      the same as #1369
    #1374  fires   fires  §229 (how a bare name at the prompt reaches an installed program)
                          amended with calef's ruling (true)
    #1427  fires   fires  §227 (how Tab reaches the shell), §228 (how a set of matched names
                          reaches the progenitor) and §229 new; §21 (the terminal is a userspace
                          component) amended (true)
    #1510  fires   fires  6 of 9 files quiet (links retargeted); 3 still fire on `crickertech/nife`
                          renamed `nifeos/nife`, an identifier rename sweep (false)
    #1527  fires   quiet  9 of 9 files quiet: proposal paths renumbered into the roadmap
    #1289  fires   fires  §212 (a prose budget) and §213 (writing standards) each gained a
                          rule on renames (true)
    #1953  fires   quiet  two `notes/timer-capability.md` citations linked to the split note

So the 2026-10-04 count of "about 7" sweeps was high: #1369 and #1371 were #1427's new sections,
and #1374, #1427 and #1289 were rulings. The other partly quiet ones are #1174 (3 of 7 files),
#1235 (1 of 3) and #958 (3 of 4). The firings that remain and are not substance, by class:

    class                                         files  pull requests
    identifier rename sweep                           6  #1510 (`crickertech` to `nifeos`), #1174
                                                         (`SHELL_CHECK_*` to `SWISH_CHECK_*`)
    emphasis sweep (bold removed)                    26  #1706
    a line-number citation made a heading anchor       3  #1943 (2), #1940 (1)
    a path not in backticks, or a bare file name       4  #1293

The first is the class the ruling leaves firing on purpose: a renamed identifier is a word, and
whether a rename touches a ruling's meaning is not decidable from text. The other three are outside
the ruling's three terms and were not widened into; each is in BUGS. 291 files fired because words
were added or removed, and those were not classified one by one. Among them are §-citation glosses
(#1174's §173 (narrowing the root of the shell's namespace) gained a milestone title, #1235's
§130 (how the userspace clock service reads the x86 CMOS RTC) a section title), which
fire by design.

Falsified the same day, each by hand against `--selftest`: `normalize_bookkeeping` returning its
input fires the two quiet bookkeeping fixtures (#1953's, and the reflow); joining each line alone
instead of each block fires the same two; dropping the base-against-head comparison fires those and
the frontmatter flip; and `is_repo_path` accepting any path makes the `/dev/kmsg` fixture go quiet.

# format-crate's second narrowing, measured 2026-10-08 UTC

The ruling on #1838's hold: deal with the false positives. It fired on a `//` line beside a
test's assert (`... the 1900-to-1970 offset ...`); no constant, field or layout moved. Rule 3 rerun
over every merge from 2026-09-12 to 2026-10-07 (1,000 pull requests) plus #1838: 29 file firings.
13 fire on a `VERSION`/`MAGIC` constant line and are untouched. The other 16 fired on a comment
alone, classified by reading each diff:

    class                                        n  kept  the pull requests
    layout table edited (true)                   3     3  #1402 #1385 #1360 (manifest_note rows)
    true by coincidence (a const moved, the      3     2  kept #1727 (PUT_REFUSED) #1066 (PAGE_VA);
      comment that matched was unrelated)                 dropped #1352 (PAGE_VA, matched in a test)
    false, `//` comment or test code             3     0  #1838 #1569 #805
    false, identifier renamed in the sentence    3     0  #1255, #860 (two files)
    false, still firing                          4     4  #1088 (a cost table), #927 #853 #1067 (prose)

So 7 of 29 file firings drop (6 false, plus #1352's coincidental catch), every layout-table edit
still fires, and #1402's class is in the fixtures. #1352 shows the real gap, now in BUGS: a format
crate's other `pub const` values are not read at all.

# The third narrowing, measured 2026-11-11 UTC

Every pull request created from 2026-10-14 to 2026-11-11 (1,264) was read for `needs-architect`:
221 received it, 145 from this file (the labeler's or the drain's finding comment), the rest by
hand. Each of the 145 was rerun at its final head, and the drain's 34 firings at the head and main
it saw. Real means the rules' own test: a wire or persisted format another program reads, the
system call surface, a dependency new to the graph, a decision, or a published number or name.

    rule           PRs  real  false  the false ones, by class
    format-crate    45    18     27  comment-only edit, no code moved (13); identifier rename (8);
                                     constant moved to another crate (3); verbatim proof-module
                                     move (1); drain base race (2)
    dependency      24    20      4  a stacked branch carrying a ruled dependency (2); an own-crate
                                     pin before the 2026-11-09 approval, now exempt (2, counted real)
    decisions       70    61      9  criss-cross merge base (6); a split or stacked branch (3)
    system-call-error    7     2      5  rename (2); stacked parts inheriting #2809 (2); one of #2965's
    spawnproto       5     4      1  a value naming a renamed constant (#2792)
    abi-surface      6     6      0

Now quiet (22 pull requests, every one ruled a false positive): #2294 #2315 #2316 #2341 #2612
#2622 #2623 #2631 #2632 #2633 #2634 #2635 #2636 #2708 #2736 #2779 #2791 #2792 #2793 #3042 #3094
#3282 at their heads, and #2838 #3167 #3171 #3173 #3224 #3416 at the drain's (two merge bases each).
Every finding ruled real still fires, among them #3425 and #3427 (in-image formats, ruled
provisional), #2416 and #2512 (pages read across builds), #2836 (a value that gained a term) and
#1402, #1385, #1360, #1727 and #1066 from the earlier narrowings. The in-image class keeps firing
by design: #2416's handoff crosses a live swap and #2512's page is read by published binaries, so
"one image, one commit" is not visible in a diff; the question names that answer instead.

# BUGS

- **abi-surface does not read a contract module of `moho_abi`.** A module with its own
  `INTERFACE_ID` and `VERSION`, such as `file_system` or `clock`, is not in the table, so a pin that
  changes one is quiet here; nor is a module built only with the `unstable` feature (`reboot`),
  which nife uses.
- **abi-surface reads a pin by its commit.** `moho_abi` published on crates.io would fire once at
  the move and then on each version, because no commit names the table.
- **decisions reads a directory that has left.** The half of rule 5 that reads decision files looks
  under `design/decisions/`, which left for `nifeos/record`. That repository's labeler runs this
  script at the nife commit basalt pins (record#859), so a change to the rule reaches it when that
  pin moves.
- **A decision moved out of `design/decisions/`, or deleted, is absent at the head.** `drop_ruled`
  does not cover it, and a branch stacked on a ruled pull request fires again. The exception is a
  deletion that git pairs, as a rename, with a similar decision the ruled pull request adds: the
  finding is then at the added file, and that ruling covers it.
- **`RULE_PATHS` is kept by hand.** The self-test does not check a path that a rule names and that
  nobody adds there.
- **decisions still fires on a rename sweep, an emphasis sweep, a line citation turned anchor, and
  an unbackticked path.** Measured 2026-10-11 (UTC) over 75 merges: 6, 26, 3 and 4 file firings
  (the section above names them). The first is deliberate: calef's 2026-10-11 ruling covered link
  targets, paths and wrapping, and a renamed identifier is a word. The other three are candidates
  for a later narrowing, each needing its own ruling.
- **decisions' repository paths are a fixed list of top-level entries** (`REPO_TOP_LEVEL`). A
  top-level directory added later and not listed makes its paths fire, the safe direction. A link
  whose text is a lone backticked path reads as that path, so turning `` `notes/a.md` `` into a link
  to `notes/a/b.md` is quiet (#1953); linking plain words still fires.
- **decisions reads a qualified path only at its resolved target.** A link rewritten to
  `nifeos/<repository>:P` is quiet when P is the link's own target resolved against the file. A
  target that has left for a crate's repository takes that repository's path, which differs, so it
  fires; so does a block that both qualifies one link and retargets another. Both are the safe
  direction.
- **Renames pair by one-line value text.** `pub const A: u64 = 1;` against `pub const B: u64 = 1;`
  pairs; a `const` whose initializer spans lines, or whose type differs, never does (it fires). A
  pair of unrelated constants that swap to each other's spelling at equal values would pass; that is
  a rename by definition.
- **Rule 2 does not peel a `rev` naming a tag.** A lock entry for our own crate whose `rev` names an
  annotated tag object locks the commit the tag points at, so the two differ and it fires: the
  objects are not in this repository, and the check runs offline. The `tag` form is read by its
  `tag=` lock source instead.
- **The release-tag form is read by shape alone.** The rule cannot check that the tag exists, that
  its commit is on main, that the release app made it, or that its manifest carries the version
  stated beside the dependency; a reviewer checks those. Cargo builds the locked commit of a tag
  source, so a lock that first pairs a new tag with a commit the tag does not name stays quiet in
  rule 2 (a later commit under the same tag fires). A manifest `moho_abi` tag pin names no commit,
  so rule 1 reads the commit from the lock's `?tag=...#<commit>` source and a manifest tag pin
  alone contributes no source to compare. A manifest that moves the `moho_abi` tag while its lock
  stays stale is quiet, and a reviewer checks that the lock moved with it.
- **Rule 2 reads a dependency that changes table as a new entry.** One moved from an in-tree path
  in `[dependencies]` to crates.io in `[dev-dependencies]` is judged by the version test alone. A
  manifest or cargo configuration renamed whole to another place cargo reads, with no line changed,
  is not read, so a relative `path` that now leads outside the tree, or a `[patch]` that stops
  applying there, stays quiet.
- **Rule 2 reads a manifest at its place in the tree.** Reached through a link to a directory, cargo
  resolves that manifest's own paths from the link's name, so a `..` in one can lead outside the
  tree unread. This tree links no directory that holds a manifest.
- **Rule 2 fires on a manifest it cannot parse that goes away**, a template among them, since it may
  have held a `[patch]`; and on two manifests sharing one, when either goes.
- **Rule 2 reads a cargo configuration's source keys only.** A file named by `include` is not
  read once it exists, and `[build] rustc-wrapper`, a target's `runner` or `linker`, and `CARGO_*`
  settings in a workflow stay quiet.
- **Rule 2's version test against a lock is caret-only.** A requirement with a comma, operator or
  wildcard is never matched against a lockfile (it fires unless an identical manifest entry exists).
- **system-call-error reads one file.** An error moved into a helper the dispatcher calls (`revoke.rs`,
  `sched.rs`) is missed, and a refactor that rewrites a line holding `Error::` fires. Both measured
  at zero and unknown respectively on the 31 merges above; revisit on the first miss.
- **format-crate reads only `VERSION`/`MAGIC` constants.** A format crate's other wire values
  (#1352 and #1066 moved `PAGE_VA`, #1727 added `PUT_REFUSED`) fire only if an unrelated layout
  comment happens to change beside them, and #1352's no longer does. Unmeasured beyond those three;
  firing on every `pub const` in a format crate is the obvious widening and has not been tried.
- **The test-code mask counts braces.** A raw string or a multi-line string holding an unbalanced
  `{` or `}` misplaces where a test module ends. Leaving a test region late hides a layout comment
  after it; the fixtures cover one-line strings and char literals only.
- **Rule 3 pairs a fn's doc lines by signature, not by fn.** A new fn whose doc states an offset
  an accessor's removed doc stated, read before that accessor, takes the removed line, and the
  accessor's own offset change (`offset 12` become `offset 16`) then finds no line to compare and
  stays quiet. Two accessors that swap offsets stay quiet the same way. Pairing a fn's doc with
  the removed doc of the fn of the same name would close both.
- **A fn's doc block counts attribute brackets.** `fn_doc_lines` strips one-line string, raw
  string and char literals, so a string spanning lines inside an attribute can leave it reading an
  attribute as open. It stops at the first line that starts an item, or after
  `ATTRIBUTE_LINES_MAXIMUM` lines, and then lets the doc count: a misread fires, the safe direction.
  A real attribute longer than that, or one with an inner line starting with an item keyword
  (`type = "x"` inside `link(`), is abandoned the same way and fires.
  A literal that closes the misread inside that window, before any item, can still carry a doc to
  the next fn; the fixtures cover one such shape, and it needs a string spanning lines with an
  unbalanced bracket in an attribute.
- **Code that moved without moving a byte still fires.** A proof module moved verbatim to a new
  file (#2181), a refactor (#2540, #2897), assertions added (#2867), doc attributes added (#2762),
  and a crate split (#2749, #2997) change code tokens, so the crate is not quiet. Measured at 8 of
  the 27 format-crate false positives above.
- **One identifier renamed two ways is left out of the rename map.** #2809 renamed the module
  `cap` to `capability_object` and the variable `cap` to `capability`; with no scopes the map
  drops `cap`, so that sweep still fires (the restrictive direction).
- **A ruled pull request covers a whole file only, and it does not compare modes.** `drop_ruled`
  compares blobs, so a branch that carries a ruled hunk and edits the same file elsewhere fires on
  that file again, and a branch that carries another's ruled text and also changes the mode of the
  file is covered by that ruling.
- **format-crate's layout-comment test is a regex.** A layout described in a comment without a
  table row, offset, width, bit number or `N..M` range (say, a prose paragraph that moves a field)
  is missed unless a constant moves with it. A comment line with no digit and no table bar is
  prose and never counts, so a sentence that says "offset" fires nothing (#3640). Residual and unmeasured: the table-row form is the one
  this tree's layouts use (#1402); revisit if a layout change slips by.
- **format-crate reads a wrapped statement only as a partner.** A `bits N` statement that a line
  break splits never fires, so an edit to its numbers alone is missed, and an `offset` or `width`
  whose number is on the next line is not read at all. Both gaps exist without the pairing, which
  closes neither. A wrapped statement that goes away or appears can pair with another field that has
  its numbers, as a one-line statement can. When the wrapped statement moved to or from a form this
  rule does not read, that move is missed.
"""
import collections
import contextlib
import io
import itertools
import json
import os
import posixpath
import re
import subprocess
import sys
import shlex
import tempfile
import tomllib

# ---- parsing a `git diff --unified=<huge>` into one whole-file view per path -------------------
#
# With a big enough -U, git merges every hunk in a file into one, from the first changed line back
# to the top of the file and forward to the bottom, PROVIDED no unrelated content sits between two
# hunks past the context window; -U1000000 exceeds every file's line count in this tree, so in
# practice each file's diff is exactly one hunk holding the whole file, in order, each line tagged
# ' ' (context, i.e. unchanged), '+' (added) or '-' (removed). That is what lets `head_lines` /
# `base_lines` below reconstruct each side's full content by keeping/dropping only the other side's
# lines, with no separate `git show` call.

FILE_RE = re.compile(r'^diff --git a/(.+?) b/(.+)$')

C_ESCAPES = {'a': 7, 'b': 8, 't': 9, 'n': 10, 'v': 11, 'f': 12, 'r': 13, '"': 34, '\\': 92}


def _unquote(text):
    """A path as git writes it in a diff header -> (the path, the text after it), or None.

    Git writes a path holding a quote, a backslash, a control character or (unless
    `core.quotePath=false`) a byte past ASCII between double quotes, with C escapes and each such
    byte in octal; any other path it writes bare, ending at the first space."""
    if not text.startswith('"'):
        return None
    out, i = bytearray(), 1
    while i < len(text):
        ch = text[i]
        if ch == '"':
            return out.decode('utf-8', 'replace'), text[i + 1:]
        if ch != '\\':
            out += ch.encode('utf-8')
            i += 1
        elif text[i + 1:i + 2] in C_ESCAPES:
            out.append(C_ESCAPES[text[i + 1]])
            i += 2
        elif re.fullmatch(r'[0-3][0-7]{2}', text[i + 1:i + 4]):
            out.append(int(text[i + 1:i + 4], 8))
            i += 4
        else:
            return None
    return None


def _header_paths(raw):
    """The (a/, b/) paths of a `diff --git` line, either of them quoted, or None."""
    rest = raw[len('diff --git '):]
    first = _unquote(rest)
    if first is not None:
        old, rest = first[0], first[1].removeprefix(' ')
    elif rest.endswith('"') and ' "b/' in rest:
        old, rest = rest[:rest.rindex(' "b/')], rest[rest.rindex(' "b/') + 1:]
    else:
        # Both bare: a path holding ` b/` splits two ways, so when the two halves are one path
        # (no rename), that is the reading; a rename's own lines set its paths after.
        half = (len(rest) - 1) // 2
        if rest[half:half + 1] == ' ' and rest[:half][2:] == rest[half + 1:][2:]:
            if rest.startswith('a/') and rest[half + 1:].startswith('b/'):
                return rest[2:half], rest[half + 3:]
        m = FILE_RE.match(raw)
        return (m.group(1), m.group(2)) if m else None
    second = _unquote(rest)
    new = second[0] if second is not None and not second[1] else (
        rest if not rest.startswith('"') else None)
    if new is None or not old.startswith('a/') or not new.startswith('b/'):
        return None
    return old[2:], new[2:]


RENAME_RE = re.compile(r'^(rename|copy) (from|to) (.+)$')


MODE_HEADER_RE = re.compile(r'^(new file mode|deleted file mode|new mode|old mode|index) '
                            r'(?:[0-9a-f]+\.\.[0-9a-f]+ )?([0-7]{6})$')


def parse_diff(text):
    """A unified diff -> [{'path': str, 'old_path': str, 'lines': [(prefix, content), ...]}, ...].

    `prefix` is ' ', '+' or '-'. Of the extended headers, the file's mode at the head is kept as
    `mode` (from `new file mode`, `new mode` or an `index` line that names one), `old mode` as
    `old_mode`, and `deleted file mode` as `deleted`; the rest (`rename from ...`, `Binary files
    ... differ`) start with none of ' +-' and are dropped; so are the
    `--- a/x` / `+++ b/x` file markers and `@@ ... @@` hunk markers, since the file path already
    came from the `diff --git` line and this tool never needs a hunk's line numbers.

    Lines split at `\n` alone (a trailing `\r` dropped), as git writes them: `str.splitlines`
    would also split inside a line at U+2028 or a form feed. A `---`/`+++` marker is one only
    before a file's first hunk, so an added line whose text starts `++ ` is kept.
    """
    files = []
    cur = None
    in_header = False
    for raw in text.split('\n'):
        raw = raw[:-1] if raw.endswith('\r') else raw
        if raw.startswith('diff --git '):
            if cur is not None:
                files.append(cur)
            paths = _header_paths(raw)
            if paths is None:
                # A header not read: its lines belong to no file read here, never to the one
                # before.
                cur, in_header = None, False
                continue
            in_header = True
            # The b/ path names where the file ends up; a pure deletion still has SOME b/ path in
            # git's own header (historically `/dev/null` is only the +++ line, not this one), and
            # nothing here acts on a file with no b/ path anyway (rule 2 reads a deleted cargo
            # configuration as its source keys going, and rule 5 also reads a deletion; no other
            # rule fires on a deleted file).
            cur = {'path': paths[1], 'old_path': paths[0], 'lines': []}
            continue
        if in_header and cur is not None:
            # The file's mode at the head (120000 is a symbolic link), and whether it was deleted:
            # rule 2 resolves paths through the links the head tree holds.
            rm = RENAME_RE.match(raw)
            if rm:
                # A rename names each path on a line of its own, which reads without the doubt a
                # space in the `diff --git` line leaves.
                quoted = _unquote(rm.group(3))
                path = quoted[0] if quoted is not None and not quoted[1] else rm.group(3)
                cur['old_path' if rm.group(2) == 'from' else 'path'] = path
                if rm.group(1) == 'copy':
                    cur['copied'] = True   # the source stays where it was
            hm = MODE_HEADER_RE.match(raw)
            if hm:
                kind, mode = hm.groups()
                if kind == 'deleted file mode':
                    cur['deleted'] = True
                elif kind == 'old mode':
                    cur['old_mode'] = mode
                elif kind != 'index' or 'mode' not in cur:
                    cur['mode'] = mode
        if cur is None:
            continue
        if raw.startswith('@@'):
            in_header = False
            continue
        if in_header and (raw.startswith('--- ') or raw.startswith('+++ ')):
            continue
        if raw[:1] in ('+', '-', ' '):
            cur['lines'].append((raw[0], raw[1:]))
        # else: extended header or "\ No newline at end of file"; not a content line, drop it.
    if cur is not None:
        files.append(cur)
    return files


def head_lines(fd):
    """This file's content at the diff's post-image (context + added, removed dropped)."""
    return [line for prefix, line in fd['lines'] if prefix != '-']


def base_lines(fd):
    """This file's content at the diff's pre-image (context + removed, added dropped)."""
    return [line for prefix, line in fd['lines'] if prefix != '+']


def changed_lines(fd):
    """(prefix, line) pairs for every added or removed line, in file order."""
    return [(p, line) for p, line in fd['lines'] if p in ('+', '-')]


# ---- code tokens, and the renames a diff performs -------------------------------------------------
#
# A format's bytes, a system call's errors and a protocol's values are made by code, never by comments.
# So the rules below ask first whether a file's code moved at all: its tokens with every comment
# dropped, base against head. A file whose code is identical, or identical once each identifier the
# diff renames at its declaration is read under its new name, moved no byte, and those rules stay
# quiet on it. Measured 2026-11-11 (UTC): see "the third narrowing" in the module docstring.

TOKEN_RE = re.compile(
    r'b?r(#*)"(?:.|\n)*?"\1'        # raw string or raw byte string
    r'|b?"(?:\\[\s\S]|[^"\\])*"'     # string or byte string, a `\` line continuation included
    r"|b?'(?:\\(?:u\{[0-9A-Fa-f_]+\}|x[0-9A-Fa-f]{2}|.)|[^'\\\n])'"  # char or byte char
    r"|'[A-Za-z_]\w*"                # lifetime
    r'|[A-Za-z_]\w*'                 # identifier or keyword
    r'|0[xob][0-9A-Fa-f_]+\w*|\d[\d_]*(?:\.\d[\d_]*)?(?:[eE][+-]?\d+)?\w*'  # number
    r'|::|->|=>|==|!=|<=|>=|&&|\|\||<<|>>|\.\.=|\.\.|\S')
IDENT_RE = re.compile(r'[A-Za-z_]\w*\Z')
KEYWORDS = frozenset((
    'as', 'async', 'await', 'break', 'const', 'continue', 'crate', 'dyn', 'else', 'enum', 'extern',
    'false', 'fn', 'for', 'if', 'impl', 'in', 'let', 'loop', 'match', 'mod', 'move', 'mut', 'pub',
    'ref', 'return', 'self', 'Self', 'static', 'struct', 'super', 'trait', 'true', 'type', 'union',
    'unsafe', 'use', 'where', 'while'))


def strip_comments(text):
    """Rust source text with `//` and `/* */` comments removed, strings and chars kept.

    Walks token by token (`TOKEN_RE`), so a quote beside an identifier or a
    comment marker inside a string never starts what it does not start."""
    out, i, n = [], 0, len(text)
    while i < n:
        if text.startswith('//', i):
            j = text.find('\n', i)
            i = n if j < 0 else j
            continue
        if text.startswith('/*', i):
            depth, i = 1, i + 2
            while i < n and depth:
                if text.startswith('/*', i):
                    depth, i = depth + 1, i + 2
                elif text.startswith('*/', i):
                    depth, i = depth - 1, i + 2
                else:
                    i += 1
            out.append(' ')
            continue
        if text[i].isspace():
            out.append(text[i])
            i += 1
            continue
        m = TOKEN_RE.match(text, i)
        out.append(m.group(0) + ' ')
        i = m.end()
    return ''.join(out)


def code_tokens(lines):
    """A Rust file's lines -> its code tokens, every comment dropped, and a trailing comma before a
    closing bracket dropped too (rustfmt adds or removes one when a rename changes a line's width,
    and it changes nothing the compiler emits)."""
    toks = [m.group(0) for m in TOKEN_RE.finditer(strip_comments('\n'.join(lines)))]
    return [t for i, t in enumerate(toks)
            if not (t == ',' and i + 1 < len(toks) and toks[i + 1] in (')', ']', '}'))]


def line_tokens(line):
    return [m.group(0) for m in TOKEN_RE.finditer(strip_comments(line))]


# Where a line declares names: an item (`fn`, `const`, `struct` and the rest), a `let`, a struct
# field (`pub size: u64,`), an enum variant (`Busy,`, `Busy = 3,`, `Busy(u8),`) and a function's
# parameters (`fn f(frame: &mut TrapFrame, cap: Capability)`).
DECLARING = frozenset(('fn', 'const', 'static', 'struct', 'enum', 'trait', 'type', 'mod', 'union'))


def _is_name(token):
    return bool(IDENT_RE.match(token)) and token not in KEYWORDS


def declared_positions(tokens):
    """Indices of the names this line's tokens declare, in order (empty for most lines)."""
    found = []
    i = 0
    if tokens[:1] == ['pub']:
        i = 1
        if tokens[1:2] == ['(']:
            if ')' not in tokens[1:]:
                return []
            i = tokens.index(')', 1) + 1
    while i + 1 < len(tokens) and tokens[i] in ('unsafe', 'async', 'extern', 'const') and \
            tokens[i + 1] in DECLARING | {'unsafe', 'async', 'extern'}:
        i += 1
    if i < len(tokens) and tokens[i] in DECLARING | {'let'}:
        j = i + 1
        if tokens[j:j + 1] == ['mut']:
            j += 1
        if j < len(tokens) and _is_name(tokens[j]):
            found.append(j)
    elif i + 1 < len(tokens) and _is_name(tokens[i]) and tokens[i + 1] in (':', ',', '=', '('):
        found.append(i)
    if 'fn' in tokens:
        for j in range(1, len(tokens) - 1):
            if tokens[j + 1] == ':' and tokens[j - 1] in ('(', ',') and _is_name(tokens[j]):
                found.append(j)
            elif (tokens[j - 1] == 'mut' and j > 1 and tokens[j - 2] in ('(', ',')
                  and tokens[j + 1] == ':' and _is_name(tokens[j])):
                found.append(j)
    return sorted(set(found))


CARGO_NAME_RE = re.compile(r'^\s*name\s*=\s*"([^"]+)"')


def diff_renames(files):
    """{old identifier: new identifier} for each rename this diff performs where the name is made.

    A pair enters the map only from a declaration: a removed line and an added line that declare
    names and read the same token for token once the declared names (and the pairs already in the
    map) are set aside. Lines pair by position inside one block of changed lines (a `-` run and the
    `+` run after it, which is how a diff shows a line rewritten), or, failing that, anywhere in
    the diff when the shape has one name on each side (a declaration moved to another file). A
    crate's own name enters from its directory (`crates/a/` to `crates/b/`) or from its manifest's
    `name = "..."`, hyphens read as underscores. A name seen renamed two different ways is left out.
    Nothing else enters: a token that changed anywhere but a declared name is a change, not a
    rename, so a constant re-pointed from one existing value to another still fires. Iterated, so a
    declaration whose type or value names an identifier renamed elsewhere pairs too.
    """
    fixed, conflicted = {}, set()

    def note(pairs, into):
        for a, b in pairs:
            if a == b or a in conflicted:
                continue
            if into.get(a, b) != b:
                conflicted.add(a)
                into.pop(a, None)
            else:
                into[a] = b

    for fd in files:
        path, old_path = fd['path'], fd.get('old_path', fd['path'])
        if old_path != path:
            note([(a.replace('-', '_'), b.replace('-', '_'))
                  for a, b in zip(old_path.split('/'), path.split('/'))
                  if a != b and IDENT_RE.match(a.replace('-', '_'))
                  and IDENT_RE.match(b.replace('-', '_'))], fixed)
        if path.endswith('Cargo.toml'):
            names = {'-': [], '+': []}
            for prefix, line in changed_lines(fd):
                m = CARGO_NAME_RE.match(line)
                if m:
                    names[prefix].append(m.group(1).replace('-', '_'))
            if len(names['-']) == 1 and len(names['+']) == 1:
                note([(names['-'][0], names['+'][0])], fixed)
    # Declaration lines, grouped into change blocks.
    blocks = []
    for fd in files:
        if not fd['path'].endswith('.rs'):
            continue
        cur = None
        for prefix, line in fd['lines']:
            if prefix == ' ':
                cur = None
                continue
            if cur is None or (prefix == '-' and cur['+']):
                cur = {'-': [], '+': []}
                blocks.append(cur)
            toks = line_tokens(line)
            ks = declared_positions(toks) if toks else []
            if ks:
                cur[prefix].append((toks, ks))

    def shape(toks, ks, renames, side):
        mapped = [renames.get(t, t) for t in toks] if side == '-' else list(toks)
        for k in ks:
            mapped[k] = '\x00name'
        return tuple(mapped)

    renames = dict(fixed)
    for _round in range(6):
        found = {}
        leftovers = {'-': {}, '+': {}}
        for block in blocks:
            rem, add = list(block['-']), list(block['+'])
            used_add = set()
            for rt, rk in rem:
                key = shape(rt, rk, renames, '-')
                hit = next((j for j, (at, ak) in enumerate(add)
                            if j not in used_add and len(ak) == len(rk)
                            and shape(at, ak, renames, '+') == key), None)
                if hit is None:
                    leftovers['-'].setdefault(key, []).append(tuple(rt[k] for k in rk))
                    continue
                used_add.add(hit)
                at, ak = add[hit]
                note(list(zip((rt[k] for k in rk), (at[k] for k in ak))), found)
            for j, (at, ak) in enumerate(add):
                if j not in used_add:
                    leftovers['+'].setdefault(shape(at, ak, renames, '+'), []).append(
                        tuple(at[k] for k in ak))
        for key, olds in leftovers['-'].items():
            news = leftovers['+'].get(key, [])
            if len(set(olds)) == 1 and len(set(news)) == 1 and len(olds) == len(news):
                note(list(zip(olds[0], news[0])), found)
        merged = dict(fixed)
        for a, b in found.items():
            if a not in conflicted and merged.get(a, b) == b:
                merged[a] = b
        if merged == renames:
            break
        renames = merged
    return {a: b for a, b in renames.items() if a not in conflicted}


def rename_equivalent(base_tokens, head_tokens, renames):
    """Do two token lists match once each old name in `renames` reads as its new one?"""
    if len(base_tokens) != len(head_tokens):
        return False
    return all(a == b or renames.get(a) == b for a, b in zip(base_tokens, head_tokens))


def code_unchanged(fd, renames):
    """True when this file's code, comments dropped, is the same at base and head (renames read
    under their new names). A file added or deleted by the diff never counts as unchanged."""
    base, head = base_lines(fd), head_lines(fd)
    if not base or not head:
        return False
    return rename_equivalent(code_tokens(base), code_tokens(head), renames)


class Context:
    """What a rule may need from the whole diff rather than one file: every file, and the renames
    the diff performs (`diff_renames`)."""

    def __init__(self, files, pinned=None, abi=None):
        self.files = files
        self.renames = diff_renames(files)
        # `pinned(crate)`: the VERSION/MAGIC constant keys of each revision the base pins that crate
        # at, or None when the base pins none (`pinned_constants_from_git`).
        self.pinned = pinned
        # Where the base takes `moho_abi` from, and the reader of its tables (`abi_pins_from_git`).
        # With no base, nothing is known, so every pin in the diff enters.
        self.abi = abi if abi is not None else AbiPins(frozenset(), None)


# ---- rule 1: the moho_abi pin -------------------------------------------------------------------
#
# The binary interface lives in its own repository and reaches this tree as a `rev` in the manifests
# and locks. That repository records every number, error, service code, call shape and layout word
# a compiled program depends on in one table, and its own test holds the table to the source. So
# the rule compares the table at the base's pin with the table at the head's.

ABI_CRATE = 'moho_abi'
ABI_REPOSITORY = 'https://github.com/nifeos/moho_abi'
ABI_TABLE = 'version-table.txt'

# `sources`: every place the base takes the crate from (`abi_sources`). `tables(revision)`: that
# revision's table, as `AbiTables` returns it.
AbiPins = collections.namedtuple('AbiPins', 'sources tables')

CONST_DECL_RE = re.compile(r'^\s*pub const ([A-Za-z_][A-Za-z0-9_]*)\s*:\s*([^=]+?)\s*=\s*(.*)$')


def unpaired_const_changes(fd, const_re, renames=None):
    """Changed `pub const` lines (matching `const_re`) left over after pairing renames.

    A removed `pub const A: T = V` and an added `pub const B: T = V` in the same file, same type and
    same value text, is a rename: the number on the wire did not move (§88's concern), only its
    spelling did, and a spelling is an architect's call that a rename PR has usually already carried
    (#1584). Each removed line pairs with at most one added line. What stays unpaired still fires: a
    changed value (the pair's value differs), an added constant with no removed partner, and a
    removed constant with no added partner (a deleted number is a surface change too). The type and
    value are compared as code tokens after dropping a trailing `;` and comment, with each
    identifier the diff renames at its declaration (`renames`, from `diff_renames`) read under its
    new name, so `128 + IMAGE_MAX_PAGES` pairs with `128 + IMAGE_MAXIMUM_PAGES` only when the diff
    renames that constant. A multi-line initializer never pairs (its line has no closing `;`), so
    it fires as before.
    """
    renames = renames or {}
    removed, added = [], []
    for prefix, line in changed_lines(fd):
        if not const_re.match(line):
            continue
        m = CONST_DECL_RE.match(line)
        key = None
        if m:
            value = strip_comments(m.group(3)).rstrip()
            if value.endswith(';'):  # a one-line initializer; a multi-line one never pairs
                toks = tuple(line_tokens(m.group(2))) + ('=',) + tuple(line_tokens(value[:-1]))
                if prefix == '-':
                    toks = tuple(renames.get(t, t) for t in toks)
                key = toks
        (removed if prefix == '-' else added).append((key, line))
    left = []
    for key, line in added:
        hit = next((i for i, (rk, _l) in enumerate(removed) if key is not None and rk == key), None)
        if hit is None:
            left.append(line)
        else:
            removed.pop(hit)
    left.extend(line for _k, line in removed)
    return left


def abi_sources(path, text):
    """The places one manifest or lock takes `moho_abi` from, each a string: the lowercase commit
    when it is our pin (`ABI_REPOSITORY` at a full commit or a release tag), else `other: ` and the
    source. A lock tag pin's commit is read, and a manifest tag pin adds no source because the
    lock supplies its commit. Any other path, or a text that does not parse, gives the empty set
    (rule 2 fires on a manifest it cannot parse)."""
    found = set()
    if _cargo_kind(path) == 'Cargo.lock':
        try:
            doc = tomllib.loads(text.removeprefix('\ufeff'))
        except tomllib.TOMLDecodeError:
            return found
        packages = doc.get('package', [])
        for package in packages if isinstance(packages, list) else [packages]:
            if not isinstance(package, dict) or package.get('name') != ABI_CRATE:
                continue
            source = package.get('source')
            git = _lock_git(source)
            if git and git[0] == ABI_REPOSITORY:
                _url, kind, ref, commit = git
                if (kind == 'rev' and FULL_COMMIT_RE.fullmatch(ref)
                        and ref.lower() == commit.lower()):
                    found.add(commit.lower())
                    continue
                if kind == 'tag' and is_release_tag(ref, ABI_CRATE):
                    found.add(commit.lower())
                    continue
            found.add(f"other: {_canonical([source, package.get('version')])}")
    elif _cargo_kind(path) == 'Cargo.toml':
        for name, value in manifest_dependencies(text) or ():
            table = value if isinstance(value, dict) else {}
            if table.get('package', name) != ABI_CRATE or table.get('workspace') is True:
                continue
            pin = _pin_of(value, name)
            if pin and pin[0] == ABI_REPOSITORY:
                if FULL_COMMIT_RE.fullmatch(pin[1]):
                    found.add(pin[1].lower())
                elif is_release_tag(pin[1], ABI_CRATE):
                    pass  # a manifest tag pin names no commit; the lock supplies it
                else:
                    found.add(f'other: {_canonical(value)}')
            else:
                found.add(f'other: {_canonical(value)}')
    return found


def parse_abi_table(text):
    """`version-table.txt` as a dictionary, or None when this rule cannot read it: a line that is
    neither an entry nor a header, a repeated key, no `version` header, or no system call number.
    Of the headers only `version` is kept; a `digest` or a `reason` moves no entry."""
    table, versioned = {}, False
    for line in text.splitlines():
        if not line or line.startswith(('#', 'digest: ', 'reason: ')):
            continue
        key, separator, value = line.partition(' = ')
        if not separator:
            key, separator, value = line.partition(': ')
            if not separator:
                return None
            if key != 'version':
                continue
            versioned = True
        if key in table:
            return None
        table[key] = value
    if not versioned or not any(key.startswith('number SYSTEM_CALL_') for key in table):
        return None
    return table


ABI_NOT_FETCHED = 'the history of nifeos/moho_abi could not be fetched'
ABI_NOT_ON_MAIN = 'it is not a first-parent commit of the main branch of nifeos/moho_abi'
ABI_NO_TABLE = 'it has no version-table.txt that this rule can read'


class AbiTables:
    """`tables(revision)` for rule 1: `(table, None)`, or `(None, reason)`.

    The first call fetches the main branch of `url` into a scratch repository, and later calls read
    it. Only a revision on that branch's first-parent line is given to `git`: the revision comes
    from the pull request, and GitHub answers a fetch of a commit by its hash with a fork's commit
    too. The one place rule 1 runs `git` against another repository."""

    def __init__(self, url=ABI_REPOSITORY):
        self.url = url
        self.directory = None
        self.git = None
        self.main = None   # the first-parent commits of main, or None when the fetch failed

    def _fetch(self):
        self.directory = tempfile.TemporaryDirectory()
        self.git = _scratch_git(self.directory.name, self.url)
        try:
            if self.git('init', '-q', '--bare').returncode or self.git(
                    'fetch', '-q', '--no-tags', self.url,
                    '+refs/heads/main:refs/heads/main').returncode:
                return
            listing = self.git('rev-list', '--first-parent', 'refs/heads/main')
        except subprocess.TimeoutExpired:
            return
        if not listing.returncode:
            self.main = set(listing.stdout.split())

    def __call__(self, revision):
        if self.directory is None:
            self._fetch()
        if self.main is None:
            return None, ABI_NOT_FETCHED
        if revision not in self.main:
            return None, ABI_NOT_ON_MAIN
        try:
            shown = self.git('show', f'{revision}:{ABI_TABLE}')
        except subprocess.TimeoutExpired:
            return None, ABI_NO_TABLE
        table = None if shown.returncode else parse_abi_table(shown.stdout)
        return (None, ABI_NO_TABLE) if table is None else (table, None)


def abi_change(old, new, tables):
    """What moved between the tables of two revisions of `moho_abi`, as one line, or None when no
    entry did. A table that cannot be read is a finding too."""
    move = f'{ABI_CRATE} {old[:12]} -> {new[:12]}'
    after, reason = tables(new)
    if reason:
        return f'{move}: {new[:12]}: {reason}'
    before, reason = tables(old)
    if reason:
        return f'{move}: {old[:12]}: {reason}'
    if before == after:
        return None
    changed = sorted(key for key in before.keys() & after.keys() if before[key] != after[key])
    removed = sorted(before.keys() - after.keys())
    added = sorted(after.keys() - before.keys())
    if changed:
        first = f'{changed[0]} {before[changed[0]]} -> {after[changed[0]]}'
    elif removed:
        first = f'{removed[0]} removed'
    else:
        first = f'{added[0]} {after[added[0]]} added'
    return (f'{move}: {first[:160]} ({len(changed)} changed, {len(removed)} removed, '
            f'{len(added)} added)')


def abi_pins_from_git(base, tree=None, tables=None):
    """The `AbiPins` of the revision `base`: every source any manifest or lock there names."""
    tree = tree or BaseTree(base)
    sources = set()
    for path, text in tree.manifest_files:
        sources |= abi_sources(path, text)
    for text in tree.locks:
        sources |= abi_sources('Cargo.lock', text)
    return AbiPins(frozenset(sources), tables or AbiTables())


def rule_abi_surface(fd, out, ctx):
    pins = sorted(s for s in ctx.abi.sources if not s.startswith('other: '))
    for source in sorted(abi_sources(fd['path'], '\n'.join(head_lines(fd))) - ctx.abi.sources):
        if source.startswith('other: '):
            # The head's text is not repeated: it is whatever the pull request wrote.
            detail = (f'{ABI_CRATE} from a source that is not nifeos/moho_abi at a full commit '
                      'or release tag')
        elif not pins:
            detail = f'{ABI_CRATE} enters at {source[:12]}, with no pin at the base to compare'
        else:
            changes = (abi_change(old, source, ctx.abi.tables) for old in pins)
            detail = next((change for change in changes if change is not None), None)
        if detail:
            out.append(('abi-surface', fd['path'], detail))


# ---- rule 2: an external dependency entered a Cargo.toml -----------------------------------------

SECTION_RE = re.compile(r'^\[(.+)\]$')
DEP_KEY_RE = re.compile(r'^([A-Za-z0-9_.-]+)\s*=\s*(.*)$')


GIT_URL_RE = re.compile(r'\bgit\s*=\s*"([^"]*)"')
REV_RE = re.compile(r'\brev\s*=\s*"([^"]*)"')
TAG_RE = re.compile(r'\btag\s*=\s*"([^"]*)"')
PACKAGE_RE = re.compile(r'\bpackage\s*=\s*"([^"]*)"')
# The crate repositories moved to partsfoundry (2026-11-24 UTC); nife and basalt stay in nifeos.
FIRST_PARTY_GIT_RE = re.compile(r'https://github\.com/(?:partsfoundry|nifeos)/[A-Za-z0-9_.-]+')
FULL_COMMIT_RE = re.compile(r'[0-9a-fA-F]{40}')
RELEASE_TAG_VERSION_RE = re.compile(r'\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?')


def is_release_tag(tag, package=None):
    """True when `tag` is a release tag: `v<version>` or, given a non-empty `package`,
    `<package>-v<version>`, where `<version>` is a Cargo version. Read by its shape alone; the
    rule does not check that the tag exists or was made by the release app (see BUGS)."""
    if not isinstance(tag, str):
        return False
    if tag.startswith('v') and RELEASE_TAG_VERSION_RE.fullmatch(tag[1:]):
        return True
    if isinstance(package, str) and package:
        prefix = f'{package}-v'
        if tag.startswith(prefix) and RELEASE_TAG_VERSION_RE.fullmatch(tag[len(prefix):]):
            return True
    return False


def is_pinned_first_party_git(rest, name=None):
    """True for a git dependency on a crate of our own organizations at a full commit or a release
    tag.

    The URL must be `https://github.com/partsfoundry/<repository>` or
    `https://github.com/nifeos/<repository>` (optionally ending `.git`) and either `rev`
    must be 40 hexadecimal digits or `tag` must be a release tag (`v<version>` or
    `<package>-v<version>`). A `branch`, a short or missing `rev`, a non-release `tag`, or both
    `rev` and `tag` is not pinned, so it is not exempt. Whether the commit is on that repository's
    main is NOT checked here (see the module docstring's follow-up note).
    """
    gm, rm, tm = GIT_URL_RE.search(rest), REV_RE.search(rest), TAG_RE.search(rest)
    if not gm or re.search(r'\bbranch\s*=', rest) or (rm and tm) or not (rm or tm):
        return False
    url = gm.group(1)
    if url.endswith('.git'):
        url = url[:-4]
    if not FIRST_PARTY_GIT_RE.fullmatch(url):
        return False
    if rm:
        return bool(FULL_COMMIT_RE.fullmatch(rm.group(1)))
    pm = PACKAGE_RE.search(rest)
    package = pm.group(1) if pm else name
    return is_release_tag(tm.group(1), package)


VERSION_RE = re.compile(r'\bversion\s*=\s*"([^"]*)"')
BARE_REQ_RE = re.compile(r'^"([^"]*)"')


def manifest_dependencies(text):
    """[(name, value)] for every entry of every dependency table of one Cargo.toml, read with a
    TOML parser: `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`, each under
    `[target.'cfg(...)']`, and `[workspace.dependencies]`; cargo still reads `dev_dependencies` and
    `build_dependencies` before edition 2024, so they count too. A value is a requirement string or
    a table, inline or written as `[dependencies.name]`. None when the text is not valid TOML."""
    try:
        doc = tomllib.loads(text.removeprefix('\ufeff'))
    except tomllib.TOMLDecodeError:
        return None
    return [(name, value) for _table, name, value in _dependency_entries(doc)]


def _dependency_entries(doc):
    """[(table, name, value)] for every entry of every dependency table of a parsed Cargo.toml;
    `table` names where it sits (`target.<cfg>.dev-dependencies`, say)."""
    tables = [('', doc), ('workspace.', doc.get('workspace', {}))]
    target = doc.get('target', {})
    if isinstance(target, dict):
        tables += [(f'target.{cfg}.', t) for cfg, t in target.items() if isinstance(t, dict)]
    found = []
    for prefix, table in tables:
        if not isinstance(table, dict):
            continue
        for key in ('dependencies', 'dev-dependencies', 'build-dependencies',
                    'dev_dependencies', 'build_dependencies'):   # the last two: edition 2021 and before
            deps = table.get(key, {})
            if isinstance(deps, dict):
                found.extend((prefix + key, name, value) for name, value in deps.items())
    return found


def _pin_of(value, name=None):
    """(url, revision) for a dependency table naming our own repository at a full commit or a
    release tag, else None: the table form of `is_pinned_first_party_git`."""
    if not isinstance(value, dict) or 'branch' in value:
        return None
    url = value.get('git')
    if not isinstance(url, str):
        return None
    url = url[:-4] if url.endswith('.git') else url
    if not FIRST_PARTY_GIT_RE.fullmatch(url):
        return None
    has_rev, has_tag = 'rev' in value, 'tag' in value
    if has_rev == has_tag:
        return None
    if has_rev:
        rev = value['rev']
        if isinstance(rev, str) and FULL_COMMIT_RE.fullmatch(rev):
            return url, rev
        return None
    tag = value['tag']
    if isinstance(tag, str) and is_release_tag(tag, value.get('package', name)):
        return url, tag
    return None


SOURCE_KEYS = ('git', 'rev', 'branch', 'tag', 'registry', 'registry-index', 'package')
# What a source change looks like when the rule cannot yet prove which of the two it is (nife#4947):
# a first-party pin replaced by crates.io is a move to that crate's own registry release only when
# the lock also records a crates.io checksum; anything else that keeps a first-party name but
# changes where it comes from is a move away.
REGISTRY_RELEASE_DOUBT = ("which reads as a move to that crate's own registry release, but the lock "
                          "shows no crates.io checksum for it")
MOVE_AWAY = 'which reads as a move away from our crate, not to its registry release'
# Where a dependency comes from, when nothing in it names a source or when the source is one this
# rule approves by itself: crates.io under its own name, one of our own crates pinned at a full
# commit or a release tag (its rev or tag may move), and a path inside the tree (its code is in
# the diff).
CRATES_IO, OUR_PIN, IN_TREE = ('crates.io', 'our crate pinned at a full commit or release tag',
                               'a path inside the tree')
# `workspace = true`: the source is the workspace's own entry, which this rule judges where it is
# written but does not follow, so a move onto it fires (no `[workspace.dependencies]` exists today).
WORKSPACE = 'the workspace entry'
QUIET_SOURCES = {OUR_PIN, IN_TREE}


def _canonical(value):
    """One text for a TOML value whatever the order of its keys."""
    return json.dumps(value, sort_keys=True, default=str)


# The target `links` holds for a submodule: a path into one reaches code no diff of this
# repository shows, so it resolves as outside the tree.
GITLINK = object()


class Links(dict):
    """A tree's symbolic links, each path and its target, a submodule held as a link to `GITLINK`;
    `files`, every path git tracks there, and `tracked`, those and every directory above one; both
    None when that is not known (the selftest's literal trees)."""

    def __init__(self, links=(), files=None):
        super().__init__(links)
        self.files = None if files is None else frozenset(files)
        self.tracked = None if files is None else _tracked(self.files)


def _tracked(paths):
    """Every path in `paths` and every directory above one."""
    out = set()
    for path in paths:
        while path and path not in out:
            out.add(path)
            path = posixpath.dirname(path)
    return out


def _resolve(directory, where, links, tracked=None):
    """The path from the repository root that the relative path `where`, read from `directory`,
    reaches once every symbolic link of the tree on the way is followed (`links`: each link's path
    and its target), as the file system resolves it: a `..` after a link leaves the link's target.
    None when it leads outside the tree, into `.git` or into a submodule, through an absolute or
    backslashed path, through more than 40 links (a loop), or, given `tracked`, to a path git
    tracks nothing at (an ignored directory such as `target/`, or one not yet added)."""
    if '\\' in where or posixpath.isabs(where):
        return None
    done = [part for part in directory.split('/') if part]
    parts, hops = where.split('/'), 0
    files = getattr(links, 'files', None) or frozenset()
    while parts:
        part = parts.pop(0)
        if part in ('', '.'):
            continue
        if part == '..':
            if not done:
                return None
            done.pop()
            continue
        if not done and part == '.git':
            return None   # git's own store: its contents are in no diff
        here = '/'.join(done + [part])
        if here in links:
            hops += 1
            target = links[here]
            if hops > 40 or target is GITLINK or '\\' in target or posixpath.isabs(target):
                return None
            parts = target.split('/') + parts
            continue
        if parts and here in files:
            return None   # a file with more of the path after it: the OS refuses it (ENOTDIR)
        done.append(part)
    resolved = '/'.join(done) or '.'
    if tracked is not None and resolved != '.' and resolved not in tracked:
        return None
    return resolved


def _in_tree(where, manifest_path, links=None):
    """The path from the repository root that `where`, written in the manifest at `manifest_path`,
    names, through the tree's symbolic links (`links`); None when it leads outside the tree, into a
    submodule or, when `links` knows what git tracks, to neither a tracked file nor a directory
    holding a tracked `Cargo.toml`, or is not read (a backslash, an absolute path)."""
    if not isinstance(where, str) or manifest_path is None or '\\' in where or posixpath.isabs(where):
        return None
    links = {} if links is None else links   # an empty `Links` still knows what git tracks
    directory = posixpath.dirname(manifest_path)
    # The file system's reading, and cargo's: cargo drops `name/..` from the text before any link
    # is followed, so `link/../b` is `b` to it. Both must lie in the tree; cargo's is the crate.
    if _resolve(directory, where, links) is None:
        return None
    written = posixpath.normpath(posixpath.join(directory, where))
    resolved = _resolve('', written, links)
    files = getattr(links, 'files', None)
    if resolved is not None and files is not None and resolved not in files and (
            'Cargo.toml' if resolved == '.' else resolved + '/Cargo.toml') not in files:
        # A crate git does not track (an ignored `target/`, or a directory holding only a
        # placeholder): its code is in no diff.
        return None
    return resolved


def _dependency_source(name, value, manifest_path, links=None):
    """Where cargo fetches one dependency entry, as a text."""
    if not isinstance(value, dict):
        return CRATES_IO
    if value.get('workspace') is True:
        return WORKSPACE
    if _pin_of(value, name) and not any(k in value for k in ('path', 'registry', 'registry-index')):
        return OUR_PIN  # a `package =` beside it names a crate of that same repository
    if 'path' in value:
        where = value['path']
        extra = [k for k in (*SOURCE_KEYS, 'base') if k in value and k != 'package']
        if not extra and _in_tree(where, manifest_path, links) is not None:
            return IN_TREE
        # Outside the tree, a path beside a source or a `base` (cargo's path bases), a Windows
        # spelling, or a path not read: a person looks.
        return f'path {_canonical(value)}'
    fields = [(k, value[k]) for k in SOURCE_KEYS if k in value
              and not (k == 'package' and value[k] == name)]
    return ', '.join(f'{k} {_canonical(v)}' for k, v in fields) or CRATES_IO


def manifest_sources(text, manifest_path=None, links=None):
    """({(table, name): {source}}, {entry: value}) for one Cargo.toml, or None when it does not parse.

    The first holds where cargo fetches each dependency of each dependency table: `CRATES_IO`,
    `OUR_PIN`, `IN_TREE`, `WORKSPACE`, or a text naming
    the `git`, `rev`, `branch`, `tag`, `registry`, `registry-index` and `package` fields, or the
    whole entry of a `path` that leads outside the tree (only `IN_TREE` when `manifest_path` says
    where the manifest sits). The second holds every `[patch.<source>]` and `[replace]` entry, keyed
    by its table and name, its value as one canonical text; an entry that is only an in-tree `path`
    reads as the path from the repository root, so the same patch in two manifests reads the same.
    A source is compared as its whole entry where it has no fields of its own (a `path` outside the
    tree, a patch, a replacement), so a features change on one of those reads as a change."""
    try:
        doc = tomllib.loads(text.removeprefix('\ufeff'))
    except tomllib.TOMLDecodeError:
        return None
    sources = {}
    for table, name, value in _dependency_entries(doc):
        sources.setdefault((table, name), set()).add(
            _dependency_source(name, value, manifest_path, links))
    overrides = {}
    patch = doc.get('patch', {})
    if isinstance(patch, dict):
        for registry, entries in patch.items():
            if isinstance(entries, dict):
                for name, value in entries.items():
                    root = (_in_tree(value.get('path'), manifest_path, links)
                            if isinstance(value, dict) and set(value) == {'path'} else None)
                    overrides[f'[patch.{registry}] {name}'] = (
                        _canonical({'path from the root': root}) if root else _canonical(value))
            else:
                overrides[f'[patch.{registry}]'] = _canonical(entries)
    elif 'patch' in doc:
        overrides['[patch]'] = _canonical(patch)
    replace = doc.get('replace', {})
    if isinstance(replace, dict):
        for spec, value in replace.items():
            overrides[f'[replace] {spec}'] = _canonical(value)
    else:
        overrides['[replace]'] = _canonical(replace)
    return sources, overrides


FIRST_PARTY_GIT_SOURCE_RE = re.compile(
    r'git "https://github\.com/(?:partsfoundry|nifeos)/[A-Za-z0-9_.-]+?(?:\.git)?"'
    r'(?:, (?:rev|branch|tag) "[^"]*")*')
FIRST_PARTY_LOCK_SOURCE_RE = re.compile(
    r'git\+https://github\.com/(?:partsfoundry|nifeos)/[A-Za-z0-9_.-]+?(?:\.git)?(?:[?#].*)?')


def is_first_party_git_source(source):
    """Is `source`, one reading of where a manifest or lock fetches a dependency, a git dependency
    on a repository of `partsfoundry` or `nifeos` (a pin at a full commit or a release tag, or the
    same URL with a short rev, a branch or a non-release tag)? Nothing else: no `registry`,
    `package` or `path` beside it."""
    return (source == OUR_PIN or bool(FIRST_PARTY_GIT_SOURCE_RE.fullmatch(source))
            or bool(FIRST_PARTY_LOCK_SOURCE_RE.fullmatch(source)))


def source_changes(head_text, base_text, path, base_path=None, known_sources=frozenset(),
                   known_overrides=frozenset(), head_links=None, base_links=None,
                   allowlist=frozenset(), releases=frozenset()):
    """[detail] for each change of where cargo fetches code between two readings of a Cargo.toml.

    Each dependency is read per table, so one that moves to another table is a new entry there.
    For a dependency the head has: a source entering it (unless it is crates.io, which the version
    test judges, or one of `QUIET_SOURCES`, or the same name already takes it somewhere in the base
    tree, `known_sources`), or a source leaving it while it stays (unless the one leaving is
    crates.io, or is one of `QUIET_SOURCES` and so is all it now has: moving a crate between an
    in-tree path and our own pin stays quiet; so does a crate on the publish `allowlist` leaving a
    git dependency on one of our own repositories for a plain crates.io requirement, ruled
    2026-12-07 UTC, or for a name in `releases`, the crates a lock in this diff proves moved to
    their own registry release). A dependency removed outright changes nothing. Where the rule
    cannot prove which of the two it sees (nife#4947), the detail says which one it reads the
    change as, so the question names that doubt.
    And every `[patch]` or `[replace]` entry added, changed or removed, unless it is added or
    changed to an entry some base manifest already holds (`known_overrides`, the shared patch of
    a vendored crate)."""
    head = manifest_sources(head_text, path, head_links) or ({}, {})
    base = manifest_sources(base_text, base_path or path, base_links) or ({}, {})
    out = []
    for table, name in sorted(head[0]):
        now, before = head[0][table, name], base[0].get((table, name), set())
        first_party_before = any(is_first_party_git_source(source) for source in before)
        for source in sorted(now - before - QUIET_SOURCES - {CRATES_IO}):
            if (name, source) not in known_sources:
                # A first-party name fetched from somewhere new: say that the rule reads it as a
                # move away from our crate, so the architect answers that doubt, not a general one.
                out.append(f'{name} from {source}, {MOVE_AWAY}' if first_party_before
                           else f'{name} from {source}')
        if before:
            for source in sorted(before - now - {CRATES_IO}):
                if source in QUIET_SOURCES and now <= QUIET_SOURCES:
                    continue
                if now == {CRATES_IO} and is_first_party_git_source(source):
                    if name in allowlist or name in releases:
                        continue  # our own crate at its own registry release (#4947)
                    out.append(f'{name} no longer from {source}, {REGISTRY_RELEASE_DOUBT}')
                    continue
                out.append(f'{name} no longer from {source}')
    for entry in sorted(set(head[1]) | set(base[1])):
        if entry in head[1] and (entry, head[1][entry]) in known_overrides:
            continue
        if entry not in base[1]:
            out.append(f'{entry} added: {head[1][entry]}')
        elif entry not in head[1]:
            out.append(f'{entry} removed')
        elif head[1][entry] != base[1][entry]:
            out.append(f'{entry} changed to {head[1][entry]}')
    return out


# The keys of a cargo configuration file that change where code comes from or whom a fetch trusts,
# and `include`, which pulls more configuration in from a file this rule does not read.
CARGO_CONFIG_SOURCE_KEYS = ('patch', 'source', 'registries', 'registry', 'paths', 'include',
                            'http', 'net', 'unstable')


def cargo_config_sources(text):
    """{key: canonical value} of the source keys of a `.cargo/config.toml` or `.cargo/config`;
    None when it does not parse."""
    try:
        doc = tomllib.loads(text.removeprefix('\ufeff'))
    except tomllib.TOMLDecodeError:
        return None
    return {k: _canonical(doc[k]) for k in CARGO_CONFIG_SOURCE_KEYS if k in doc}


PUBLISH_ALLOWLIST = 'crates/publish-allowlist.txt'
# The keys that leave a dependency a plain crates.io requirement. Any other key naming where cargo
# fetches code (`git`, `registry`, `package`, `path`, ...) takes it out of the approved case.
PLAIN_REQUIREMENT_KEYS = frozenset({'version', 'features', 'default-features', 'default_features',
                                    'optional'})


def parse_publish_allowlist(text):
    """The crate names of a `crates/publish-allowlist.txt`: one per line, `#` begins a comment."""
    return frozenset(line.split('#')[0].strip() for line in (text or '').split('\n')
                     if line.split('#')[0].strip())


def toml_external_deps(lines, allowed=frozenset()):
    """{(dep_name, requirement)} in a manifest's dependency tables, less in-tree `path`
    dependencies and our own crates pinned at a full commit or a release tag, and less a plain
    crates.io requirement for a crate in `allowed` (the publish allowlist: our own published
    crates, approved 2026-12-07 UTC).

    The requirement is the `version` string (or the bare `name = "..."` string); a dep with
    neither (a git or `workspace = true` entry) uses its whole table, keys sorted, so a changed rev
    still reads as a change. The manifest is read with a TOML parser, so a dependency written as
    `[dependencies.name]` counts; a file that does not parse is read line by line as before.
    """
    deps = manifest_dependencies('\n'.join(lines) + '\n')
    if deps is None:
        return _toml_external_deps_by_line(lines, allowed)
    external = set()
    for name, value in deps:
        if name in allowed and (isinstance(value, str) or (
                isinstance(value, dict) and set(value) <= PLAIN_REQUIREMENT_KEYS)):
            continue  # our own published crate from crates.io (approved 2026-12-07 UTC)
        if isinstance(value, dict):
            if 'path' in value or _pin_of(value, name):
                continue  # in-tree, or our own crate at a full commit or release tag (approved 2026-11-09 UTC)
            req = value.get('version')
            external.add((name, req if isinstance(req, str) else
                          repr(sorted((k, repr(v)) for k, v in value.items()))))
        else:
            external.add((name, str(value)))
    return external


def _toml_external_deps_by_line(lines, allowed=frozenset()):
    """toml_external_deps for a manifest that does not parse: each dependency written on one line,
    with no `path = ` on it."""
    external = set()
    in_deps = False
    for raw in lines:
        stripped = raw.strip()
        m = SECTION_RE.match(stripped)
        if m:
            in_deps = m.group(1).endswith('dependencies')
            continue
        if not in_deps or not stripped or stripped.startswith('#'):
            continue
        km = DEP_KEY_RE.match(stripped)
        if not km:
            continue
        name, rest = km.group(1), km.group(2)
        if 'path' in rest:
            continue  # `path = "../crates/x"` somewhere in the value: an in-tree dependency
        if is_pinned_first_party_git(rest, name):
            continue  # our own crate at a full commit or release tag: approved in advance (2026-11-09 UTC)
        if name in allowed and (BARE_REQ_RE.match(rest) or not re.search(
                r'\b(git|registry|registry-index|package|path)\s*=', rest)):
            continue  # our own published crate from crates.io (approved 2026-12-07 UTC)
        vm = BARE_REQ_RE.match(rest) or VERSION_RE.search(rest)
        external.add((name, vm.group(1) if vm else rest.strip()))
    return external


def lock_versions(text):
    """{name: {version, ...}} from one Cargo.lock's `[[package]]` blocks."""
    out, name = {}, None
    for line in text.splitlines():
        quoted = line.split('"')
        if len(quoted) < 3:
            continue  # no quoted value: `lock_sources` reads such a lock, and it fires there
        if line.startswith('name = '):
            name = quoted[1]
        elif line.startswith('version = ') and name is not None:
            out.setdefault(name, set()).add(quoted[1])
            name = None
    return out


CRATES_IO_INDEXES = ('registry+https://github.com/rust-lang/crates.io-index',
                     'sparse+https://index.crates.io/')
LOCK_GIT_RE = re.compile(r'git\+([^?#]+)\?(rev|tag)=([^#&]+)#([0-9a-fA-F]{40})')


def _lock_git(source):
    """(url, kind, ref, commit) for a git Cargo.lock source `git+<url>?<kind>=<ref>#<commit>`, the
    URL's trailing `.git` dropped, or None when `source` is not such a source."""
    m = LOCK_GIT_RE.fullmatch(source) if isinstance(source, str) else None
    if not m:
        return None
    url = m.group(1)
    if url.endswith('.git'):
        url = url[:-4]
    return url, m.group(2), m.group(3), m.group(4)


def _lock_source(source, name=None):
    """One `source =` value of a Cargo.lock, read as rule 2 reads a manifest's: `CRATES_IO`,
    `OUR_PIN` (our own repository at a full commit, its rev and its locked commit the same, or at
    a release tag), or the text itself."""
    if source in CRATES_IO_INDEXES:
        return CRATES_IO
    git = _lock_git(source)
    if git and FIRST_PARTY_GIT_RE.fullmatch(git[0]):
        _url, kind, ref, commit = git
        # The commit after `#` is the one cargo builds, whatever the rev says, so for a rev both
        # must name the same full commit (a rev naming a tag object fires: the safe direction).
        if (kind == 'rev' and FULL_COMMIT_RE.fullmatch(ref)
                and ref.lower() == commit.lower()):
            return OUR_PIN
        if kind == 'tag' and is_release_tag(ref, name):
            return OUR_PIN
    return source


def lock_sources(text):
    """{name: {source}} from one Cargo.lock's `package` array, read as TOML as cargo reads it,
    each source read by `_lock_source`; a package with no `source` (a path or workspace member)
    reads `IN_TREE`, and one whose name or source is not a string reads as its whole entry.
    None when the text does not parse."""
    try:
        doc = tomllib.loads(text.removeprefix('\ufeff'))
    except tomllib.TOMLDecodeError:
        return None
    out = {}
    packages = doc.get('package', [])
    for package in packages if isinstance(packages, list) else [packages]:
        if not isinstance(package, dict):
            out.setdefault(_canonical(package), set()).add(_canonical(package))
            continue
        name, source = package.get('name'), package.get('source', None)
        if not isinstance(name, str) or not (source is None or isinstance(source, str)):
            out.setdefault(_canonical(package), set()).add(_canonical(package))
            continue
        out.setdefault(name, set()).add(
            IN_TREE if source is None else _lock_source(source, name))
    return out


def lock_tag_pins(text):
    """{(name, url, tag): {commit}} for every package one Cargo.lock takes at a release tag on one
    of our own repositories. `{}` when the text does not parse; an entry with a non-string name or
    source is skipped."""
    try:
        doc = tomllib.loads(text.removeprefix('\ufeff'))
    except tomllib.TOMLDecodeError:
        return {}
    pins = {}
    packages = doc.get('package', [])
    for package in packages if isinstance(packages, list) else [packages]:
        if not isinstance(package, dict):
            continue
        name, source = package.get('name'), package.get('source')
        if not isinstance(name, str) or not isinstance(source, str):
            continue
        if _lock_source(source, name) != OUR_PIN:
            continue
        git = _lock_git(source)
        if not git or git[1] != 'tag':
            continue
        url, _kind, tag, commit = git
        pins.setdefault((name, url, tag), set()).add(commit.lower())
    return pins


def lock_checksums(text):
    """{name: {checksum}} from one Cargo.lock's packages, each checksum a non-empty string.

    A crates.io entry carries the checksum its release published; a git or path entry carries
    none. `registry_release_names` reads the pair as the proof that a crate moved to its own
    registry release (nife#4947). A lock that does not parse yields {}.
    """
    try:
        doc = tomllib.loads(text.removeprefix('\ufeff'))
    except tomllib.TOMLDecodeError:
        return {}
    out = {}
    packages = doc.get('package', [])
    for package in packages if isinstance(packages, list) else [packages]:
        if not isinstance(package, dict):
            continue
        name, checksum = package.get('name'), package.get('checksum')
        if isinstance(name, str) and isinstance(checksum, str) and checksum:
            out.setdefault(name, set()).add(checksum)
    return out


def registry_release_names(files):
    """Names a Cargo.lock in this diff moves from one of our git pins to crates.io with a checksum.

    The evidence nife#4947 names: the head lock entry's source is
    `registry+https://github.com/rust-lang/crates.io-index`, it carries a checksum, and its base
    source is a git pin on one of our repositories for the same package name. Then a manifest that
    replaces that pin with a plain crates.io requirement is taking the crate's own release, not
    changing where an approved crate comes from, so rule 2 stays quiet on both files. A pin on a
    look-alike organization (`partsfoundry-fork`) is not one of ours and is not in this set.
    """
    names = set()
    for fd in files:
        if not fd['path'].endswith('Cargo.lock') or fd.get('deleted'):
            continue
        head_text, base_text = '\n'.join(head_lines(fd)), '\n'.join(base_lines(fd))
        head, base = lock_sources(head_text) or {}, lock_sources(base_text) or {}
        checksums = lock_checksums(head_text)
        for name, now in head.items():
            before = base.get(name, set())
            if (CRATES_IO in now and CRATES_IO not in before and checksums.get(name)
                    and any(is_first_party_git_source(source) for source in before)):
                names.add(name)
    return frozenset(names)


def lock_source_changes(head_text, base_text, known_lock_sources=frozenset(),
                        allowlist=frozenset(), releases=frozenset()):
    """[detail] for each source a Cargo.lock gains between base and head: a package whose name the
    base already holds taking a source it did not (a git commit moved, crates.io given up for
    another registry, a crate leaving our pin or a path for crates.io), or a new package from
    anywhere but crates.io. Moving onto our pin or a path stays quiet, as in a manifest, and so
    does a (name, source) some base lock already records (`known_lock_sources`), and a crate on
    the publish `allowlist`, or in `releases`, that leaves a git source on one of our own
    repositories for crates.io (ruled 2026-12-07 UTC; nife#4947)."""
    head, base = lock_sources(head_text) or {}, lock_sources(base_text) or {}
    out = []
    for name in sorted(head):
        before = base.get(name)
        for source in sorted(head[name] - (before or set()) - QUIET_SOURCES):
            if source == CRATES_IO and before is None:
                continue  # a new crates.io package: the manifest's version test judges it
            if source != CRATES_IO and (name, source) in known_lock_sources:
                continue  # crates.io is judged per lock: a move onto it from our pin fires
            first_party_before = any(is_first_party_git_source(b) for b in (before or ()))
            if (source == CRATES_IO and before and first_party_before
                    and all(is_first_party_git_source(b) or b == CRATES_IO for b in before)
                    and (name in allowlist or name in releases)):
                continue  # our own crate at its own registry release (#4947)
            if source == CRATES_IO and first_party_before:
                out.append(f'{name} from crates.io, in the lock, {REGISTRY_RELEASE_DOUBT}')
                continue
            if source != CRATES_IO and first_party_before:
                out.append(f'{name} from {source}, in the lock, {MOVE_AWAY}')
                continue
            out.append(f'{name} from {source}, in the lock')
    head_pins, base_pins = lock_tag_pins(head_text), lock_tag_pins(base_text)
    for key in sorted(head_pins.keys() & base_pins.keys()):
        if head_pins[key] - base_pins[key]:
            name, _url, tag = key
            out.append(f'{name} at the release tag {tag} on another commit, in the lock')
    return out


def req_matches(req, version):
    """Does a plain caret-style requirement (`1.2`, `^0.9.0`, `=0.4.1`, `~1.2`) admit `version`?

    Anything with a comma, comparison operator or wildcard answers False: the tool then fires, which
    is the direction it is allowed to be wrong in.
    """
    r = req.strip().lstrip('^~=').strip()
    if not re.fullmatch(r'\d+(\.\d+){0,2}', r):
        return False
    rp = [int(x) for x in r.split('.')]
    vp = [int(x) for x in re.split(r'[.+-]', version)[:3]]
    if len(vp) < 3 or len(rp) > len(vp):
        return False
    if req.strip().startswith('='):
        return rp == vp[:len(rp)]
    if vp[:len(rp)] < rp:
        return False  # the locked version is older than the requirement
    # Caret: the leftmost nonzero requirement component (or the last given one) must match.
    lead = next((i for i, x in enumerate(rp) if x != 0), len(rp) - 1)
    return vp[:lead + 1] == rp[:lead + 1]


class KnownDeps:
    """What the base tree already depends on: every non-path (name, requirement) in any manifest,
    every (name, source) of a dependency in any manifest other than a path outside the tree
    (`sources`; the git, registry and renamed ones are what it is for), every in-tree `[patch]`
    entry (`overrides`),
    every (name, version) in any Cargo.lock, every (name, source) a lock records
    (`lock_sources`), and every symbolic link and submodule with its target and, given `paths`,
    every path git tracks (`links`, a `Links`). Empty by default, which
    makes rule 2 fire on any
    dependency the diff touches (the pre-narrowing behaviour, minus a pure features change)."""

    def __init__(self, manifests=(), locks=(), links=None, paths=None, allowlist=()):
        # The base's publish allowlist: our own published crates, whose crates.io requirements
        # are approved in advance (2026-12-07 UTC). Read from the base, never from the head.
        self.allowlist = frozenset(allowlist)
        # A manifest is its text, or (path, text) when its place is known (BaseTree's are), which
        # lets an in-tree patch it holds be read from the repository root.
        self.pairs = set()
        # Each symbolic link of the base tree and its target: a path dependency is resolved
        # through them, and the diff's own links are laid over them (`head_links`).
        self.links = Links(links or {}, paths)
        # Git, registry and package sources already used somewhere in the base, each with the
        # name that takes it: the same name taking the same source in another manifest changes
        # nothing the tree fetches. Paths outside the tree and replacements are not held, nor any
        # patch but an in-tree one (`overrides`), so each of those a manifest gains fires.
        self.sources = set()
        self.overrides = set()
        # Each manifest's own `[patch]` and `[replace]` entries, by path: one renamed whole shows
        # no line of its text.
        self.manifest_overrides = {}
        for manifest in manifests:
            path, text = manifest if isinstance(manifest, tuple) else (None, manifest)
            lines = text.split('\n')
            self.pairs |= toml_external_deps(lines) | _toml_external_deps_by_line(lines)
            read = manifest_sources(text, path, self.links)
            if read:
                self.sources |= {(name, source) for (_table, name), found in read[0].items()
                                 for source in found if not source.startswith('path ')}
                if path is not None:
                    self.manifest_overrides[path] = sorted(read[1])
                self.overrides |= {(entry, value) for entry, value in read[1].items()
                                   if value.startswith('{"path from the root"')}
        self.locked = {}
        # Every (name, source) some base Cargo.lock records, its commit included: a lock that
        # gains one of these fetches nothing the tree did not fetch already.
        self.lock_sources = set()
        for text in locks:
            for name, vs in lock_versions(text).items():
                self.locked.setdefault(name, set()).update(vs)
            self.lock_sources |= {(name, source)
                                  for name, found in (lock_sources(text) or {}).items()
                                  for source in found}

    def has(self, name, req):
        if (name, req) in self.pairs:
            return True
        return any(req_matches(req, v) for v in self.locked.get(name, ()))


class BaseTree:
    """The paths at one revision, the text of its Cargo.toml and Cargo.lock files and the target of
    each symbolic link (`links`, each submodule there as a link to `GITLINK`; a link named like a
    manifest or lock is read as one too), read once
    and shared by rule 1 (`abi_pins_from_git`), rule 2 (`known_deps_from_git`) and rule 3
    (`pinned_constants_from_git`). Blobs
    are read in one `git cat-file --batch` and kept by id in `blobs`, which the caller may share
    across revisions, so a manifest unchanged between merge bases is read once."""

    def __init__(self, rev, blobs=None):
        listing = subprocess.run(['git', 'ls-tree', '-r', '-z', rev], check=True,
                                 capture_output=True).stdout.decode('utf-8', 'replace')
        entries = []   # (path, blob id) of each manifest, lock and symbolic link
        link_paths, submodules = set(), set()
        self.names = []
        for record in listing.split('\0'):
            if not record:
                continue
            meta, path = record.split('\t', 1)
            self.names.append(path)
            if meta.split()[0] == '120000':
                link_paths.add(path)
            elif meta.split()[0] == '160000':
                submodules.add(path)
            if meta.split()[0] == '120000' or (
                    (path.endswith(('Cargo.toml', 'Cargo.lock')) or path == PUBLISH_ALLOWLIST)
                    and meta.split()[1] == 'blob'):
                entries.append((path, meta.split()[2]))
        blobs = blobs if blobs is not None else {}
        wanted = sorted({oid for _path, oid in entries if oid not in blobs})
        if wanted:
            out = subprocess.run(['git', 'cat-file', '--batch'], check=True, capture_output=True,
                                 input=''.join(f'{oid}\n' for oid in wanted).encode()).stdout
            at = 0
            for oid in wanted:
                header_end = out.index(b'\n', at)
                size = int(out[at:header_end].split()[2])
                blobs[oid] = out[header_end + 1:header_end + 1 + size].decode('utf-8', 'replace')
                at = header_end + 1 + size + 1
        self.manifests = [blobs[oid] for path, oid in entries if path.endswith('Cargo.toml')]
        self.manifest_files = [(path, blobs[oid]) for path, oid in entries
                               if path.endswith('Cargo.toml')]
        self.locks = [blobs[oid] for path, oid in entries if path.endswith('Cargo.lock')]
        self.allowlist = parse_publish_allowlist(
            ''.join(blobs[oid] for path, oid in entries
                    if path == PUBLISH_ALLOWLIST and path not in link_paths))
        self.links = {path: blobs[oid].rstrip('\n') for path, oid in entries
                      if path in link_paths}
        self.links.update(dict.fromkeys(submodules, GITLINK))


def known_deps_from_git(rev, tree=None):
    """KnownDeps for every Cargo.toml / Cargo.lock at `rev` (vendored ones included).

    Runs `git` when the caller names a base (--base-rev or --against), unless given the base's
    `tree` already read; the selftest builds KnownDeps from literal strings instead.
    """
    tree = tree or BaseTree(rev)
    return KnownDeps(manifests=tree.manifest_files, locks=tree.locks, links=tree.links,
                     paths=tree.names, allowlist=tree.allowlist)


CARGO_CONFIG_PATHS = ('.cargo/config.toml', '.cargo/config')


def _cargo_kind(path):
    """Which cargo file `path` is ('configuration', 'Cargo.toml' or 'Cargo.lock'), or None. A
    file renamed between two names of one kind keeps its old text as the base to compare."""
    if path.endswith(CARGO_CONFIG_PATHS):
        return 'configuration'
    for name in ('Cargo.toml', 'Cargo.lock'):
        if path.endswith(name):
            return name
    return None


def head_links(files, links):
    """The base tree's symbolic links and submodules (`links`) with the diff's own laid over them: a
    link or submodule the diff adds or retargets, one it deletes or renames away, one replaced by a
    file; and, when the base's tracked paths are known, the head's."""
    base = links
    head_files = getattr(base, 'files', None)
    if head_files is not None:
        gone = {fd.get('old_path', fd['path']) for fd in files if not fd.get('copied')} | {
            fd['path'] for fd in files if fd.get('deleted')}
        head_files = (head_files - gone) | {fd['path'] for fd in files if not fd.get('deleted')}
    links = Links(links, head_files)
    # A type change is a deletion and an addition of one path, so deletions go first.
    for fd in files:
        if fd.get('deleted'):
            links.pop(fd['path'], None)
    for fd in files:
        if fd.get('deleted'):
            continue
        old_path = fd.get('old_path', fd['path'])
        if old_path != fd['path'] and not fd.get('copied'):
            links.pop(old_path, None)
        if fd.get('mode') == '160000':
            links[fd['path']] = GITLINK
        elif fd.get('mode') == '120000' or ('mode' not in fd and old_path in base):
            # A link the diff writes, or one moved by a pure rename (git then writes no mode and
            # no lines, so its target is the old one).
            links[fd['path']] = ('\n'.join(head_lines(fd)).rstrip('\n') if fd['lines']
                                 else base.get(old_path, ''))
        elif 'mode' in fd:
            links.pop(fd['path'], None)
    return links


def _is_cargo_name(path):
    """True for a path cargo reads by its name: a manifest, a lock, a `.cargo` directory or the
    configuration inside one."""
    return (path.endswith(('Cargo.toml', 'Cargo.lock', *CARGO_CONFIG_PATHS))
            or posixpath.basename(path) == '.cargo')


def rule_links(out, known, links):
    """Rule 2 on the tree's symbolic links: one that leads outside the tree at the head and did
    not at the base or led elsewhere (added, retargeted, moved, or brought outside by a link it
    passes through changing), so a path dependency through it builds code no diff shows; and one
    added or retargeted under a name cargo reads, whose target cargo reads in its place."""
    for path in sorted(links):
        target, before = links[path], known.links.get(path)
        if target is GITLINK:
            continue  # a submodule: `rule_dependency` reads its commit
        # The link's own path, resolved: its target is read as the file system reads it.
        if (_resolve('', path, links) is None
                and (before is None or target != before
                     or _resolve('', path, known.links) is not None)):
            out.append(('dependency', path, f'a symbolic link from {target!r}, outside the tree'))
        elif (target != before and links.tracked is not None
              and _resolve('', path, links, links.tracked) is None):
            # Added or retargeted to a path git tracks nothing at: whatever a build writes
            # there is read through it.
            out.append(('dependency', path, f'a symbolic link from {target!r}, to nothing git '
                        'tracks'))
        elif target != before and _is_cargo_name(path):
            out.append(('dependency', path, f'a symbolic link from {target!r}, read by cargo'))


def rule_dependency(fd, out, known, links, releases=frozenset()):
    """Rule 2 on one file; `links` is the head's symbolic links (`head_links`) and `releases` the
    names a lock in this diff proves moved to their own registry release (`registry_release_names`)."""
    if fd['path'] in links and not fd.get('deleted'):
        if links[fd['path']] is GITLINK and changed_lines(fd):
            # A submodule added or moved to another commit: code no diff of this repository
            # shows, which cargo builds wherever a path leads into it.
            commit = ' '.join(text.removeprefix('Subproject commit ')
                              for op, text in fd['lines'] if op == '+')
            out.append(('dependency', fd['path'], f'a submodule at {commit or "a new commit"}'))
        return  # a link at the head: `rule_links` reads it
    old_path = fd.get('old_path', fd['path'])
    old_kind, new_kind = _cargo_kind(old_path), _cargo_kind(fd['path'])
    if old_kind != new_kind:
        if old_kind is not None and not fd.get('copied'):
            # A cargo file moved to a name of another kind is gone from where cargo read it.
            if fd['lines']:
                rule_dependency({'path': old_path, 'deleted': True,
                                 'lines': [('-', text) for op, text in fd['lines'] if op != '+']},
                                out, known, links, releases)
            elif old_kind == 'Cargo.lock':
                out.append(('dependency', old_path, f'the lock renamed away to {fd["path"]}'))
            elif old_kind == 'Cargo.toml':
                if old_path not in known.manifest_overrides:
                    # No base tree given, or one whose text does not parse.
                    out.append(('dependency', old_path, f'renamed away to {fd["path"]}, unread'))
                for entry in known.manifest_overrides.get(old_path, ()):
                    out.append(('dependency', old_path, f'{entry} removed'))
            else:
                # Renamed whole, so git writes no line of it and what it held cannot be read
                # here: a source replacement or a patch may go with it.
                out.append(('dependency', old_path, f'renamed away to {fd["path"]}, a name '
                            'cargo does not read as one'))
        if new_kind is None:
            return
        if not fd['lines']:
            # Renamed whole, so git writes no line of it and its text cannot be read here.
            out.append(('dependency', fd['path'],
                        f'{old_path} renamed whole onto a name cargo reads'))
            return
        # The head file is read as new under its own name, whatever kind of file it was.
        fd = {**fd, 'old_path': fd['path'],
              'lines': [('+', text) for op, text in fd['lines'] if op != '-']}
        old_path = fd['path']
    if fd['path'].endswith('Cargo.lock'):
        if fd.get('deleted'):
            # cargo resolves afresh without its lock: a git source with no commit pinned in the
            # manifest, a tag pin included, may move, so a lock that held any source but crates.io
            # and our own pins going away fires.
            base_text = '\n'.join(base_lines(fd))
            held = {source for found in (lock_sources(base_text) or {}).values()
                    for source in found} - QUIET_SOURCES - {CRATES_IO}
            held |= {f'{name} at the release tag {tag}'
                     for name, _url, tag in lock_tag_pins(base_text)}
            if held:
                out.append(('dependency', fd['path'], 'the lock removed, which held '
                            + ', '.join(sorted(held))))
            return
        head_text = '\n'.join(head_lines(fd))
        if lock_sources(head_text) is None:
            out.append(('dependency', fd['path'], 'the lock does not parse as TOML 1.0'))
            return
        for detail in lock_source_changes(head_text, '\n'.join(base_lines(fd)),
                                          known.lock_sources, known.allowlist, releases):
            out.append(('dependency', fd['path'], detail))
        return
    if fd['path'].endswith(CARGO_CONFIG_PATHS):
        head = cargo_config_sources('\n'.join(head_lines(fd)))
        base = cargo_config_sources('\n'.join(base_lines(fd))) or {}
        if head is None and any(line.strip() for line in head_lines(fd)):
            out.append(('dependency', fd['path'], 'the configuration does not parse as TOML 1.0'))
        elif (head or {}) != base:
            keys = sorted(k for k in set(head or {}) | set(base) if (head or {}).get(k) != base.get(k))
            out.append(('dependency', fd['path'], 'cargo configuration changes ' + ', '.join(keys)))
        return
    if not fd['path'].endswith('Cargo.toml'):
        return
    head, base = head_lines(fd), base_lines(fd)
    if any(line.strip() for line in head) and manifest_dependencies('\n'.join(head)) is None:
        # The head does not parse (cargo may still read it: TOML 1.1, say), so its dependencies
        # cannot all be read: a person looks, whether or not the base parsed.
        out.append(('dependency', fd['path'], 'the manifest does not parse as TOML 1.0'))
        return
    # The parser's reading, and the line reading main used, each compared side to side: a
    # dependency either one sees entering fires, so this rule is never quieter than the line one.
    # No fixture tells them apart today (the parser reads all the line reading does); the second
    # is a guard against a parser gap, and KnownDeps holds both readings of the base to match.
    allowed = known.allowlist
    changed = toml_external_deps(head, allowed) - toml_external_deps(base, allowed)
    parsed = {name for name, _req in changed}
    changed |= {(name, req) for name, req in
                _toml_external_deps_by_line(head, allowed) - _toml_external_deps_by_line(base, allowed)
                if name not in parsed}
    for name, req in sorted(changed):
        if not known.has(name, req):
            out.append(('dependency', fd['path'], f'{name} {req}'))
    # A change of where cargo fetches code, at a known name and version too: each is a supply
    # chain change, so a person approves it. Reported beside a version finding on the same name,
    # so the question names the source.
    if not any(line.strip() for line in head):
        # A manifest gone: its dependencies go with it, and so do its `[patch]` and `[replace]`
        # entries, which other crates may have built through.
        gone = manifest_sources('\n'.join(base), fd['path'], known.links)
        if gone is None:
            out.append(('dependency', fd['path'], 'a manifest that does not parse removed'))
        for entry in sorted((gone or ({}, {}))[1]):
            out.append(('dependency', fd['path'], f'{entry} removed'))
        return
    for detail in source_changes('\n'.join(head), '\n'.join(base), fd['path'],
                                 fd.get('old_path'), known.sources, known.overrides,
                                 links, known.links, known.allowlist, releases):
        out.append(('dependency', fd['path'], detail))


# ---- rule 3: a format crate's version, magic or documented layout --------------------------------

VERSION_OR_MAGIC_CONST_RE = re.compile(r'^\s*pub const \w*(VERSION|MAGIC)\w*\s*:')
# The same, at any visibility: a constant moved to another crate often widens `pub(crate)` to `pub`.
VERSION_OR_MAGIC_ANY_RE = re.compile(r'^\s*(?:pub(?:\([^)]*\))?\s+)?const \w*(VERSION|MAGIC)\w*\s*:')
VERSION_TABLE_RE = re.compile(r'^\s*//!.*\|\s*version\s*\|', re.IGNORECASE)


def is_format_crate_source(lines):
    for line in lines:
        if VERSION_OR_MAGIC_CONST_RE.match(line) or VERSION_TABLE_RE.match(line):
            return True
    return False


def is_comment_only(line):
    """A line that is only comment text: `//`, `///`, `//!`, or the inside or edges of a `/* */`."""
    t = line.strip()
    return t.startswith(('//', '/*', '*/')) or (t.startswith('*') and not t.startswith('*b"'))


# A comment that states a layout rather than explaining one: a markdown table row, or the words
# offset / width / `bit N`, or an `N..M` range. Chosen by running candidates over the 9 firings in
# the measured table: this matches #1402's table-row edit and none of the 7 prose or diagram ones
# (the bare word "bytes" was tried and matched 4 of those 7, so it is not here).
LAYOUT_COMMENT_RE = re.compile(
    r'^\s*(//[/!]?|/?\*)\s*\|.*\|\s*$|\boffsets?\b|\bbits?\s+\d|\bwidths?\b|\b\d+\.\.=?\w+',
    re.IGNORECASE)


# Test code, which documents no format: an item under `#[test]`, `#[cfg(test)]` or
# `#[cfg(all(test, ...))]`. `#[cfg(any(test, kani))]` is not here, since it compiles outside tests.
TEST_ATTR_RE = re.compile(r'^\s*#\[(test|cfg\(test\)|cfg\(all\(test\b)')
STRING_OR_CHAR_RE = re.compile(r'"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])\'')


def test_code_mask(lines):
    """[bool] per line: is this line inside (or the header of) a test item?

    Brace counting over code text with string and char literals and `//` tails removed. A test
    attribute arms the next item: its first `{` opens the region and the matching `}` closes it,
    and a `;` before any `{` (`#[cfg(test)] mod tests;`) disarms it. See BUGS for what a raw string
    holding a brace does.
    """
    mask = []
    depth, armed, region = 0, False, None  # region: the depth the test item's `{` opened from
    for line in lines:
        inside = armed or region is not None
        if not is_comment_only(line):
            if region is None and TEST_ATTR_RE.match(line):
                armed = inside = True
            code = STRING_OR_CHAR_RE.sub('""', line).split('//')[0]
            for ch in code:
                if ch == '{':
                    if armed and region is None:
                        region, armed = depth, False
                    depth += 1
                elif ch == '}':
                    depth -= 1
                    if region is not None and depth <= region:
                        region = None
                elif ch == ';' and armed and region is None:
                    armed = False
        mask.append(inside)
    return mask


# A function's head, qualifiers in the order Rust takes them: `default` (specialization), `const`,
# `async`, `unsafe`, then `extern` with or without an ABI string (`extern fn` is `extern "C" fn`).
FN_LINE_RE = re.compile(r'^\s*(?:pub(?:\([^)]*\))?\s+)?(?:(?:default|const|async|unsafe)\s+)*'
                        r'(?:extern\s+(?:"[^"]*"\s+)?)?fn\s')
# A table row is a layout statement wherever it sits; the words offset and width, a bit number or a
# range above a function describe the function (nife#4344 also cited `bits 35:32` of a register).
# Doc comments only: a `/** */` or `/*! */` block is never skipped.
STRONG_LAYOUT_RE = re.compile(r'^\s*///\s*\|.*\|\s*$')


# String, raw string and char literals, whose brackets are text: `"a[b"`, `r#"a "[" b"#`, `'['`.
ATTRIBUTE_LITERAL_RE = re.compile(r'r(#*)"(?:.*?)"\1|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])\'')
# The start of an item: a line inside an attribute that matches is code the attribute never closed
# over, so the reading has lost track of the brackets.
ITEM_START_RE = re.compile(r'^\s*(?:pub(?:\([^)]*\))?\s+)?(?:(?:default|const|async|unsafe)\s+)*'
                           r'(?:extern\s+(?:"[^"]*"\s+)?)?(?:(?:fn|struct|enum|union|trait|impl|mod|'
                           r'static|type|const|use|extern\s+crate)\b|macro_rules!)')
# An attribute left open this many lines is a misread literal, not an attribute.
ATTRIBUTE_LINES_MAXIMUM = 12


def _close_attribute(line, depth):
    """Scan `line`'s code from bracket depth `depth` (0 at a line that opens with `#[`). Returns the
    depth at the line's end, and the code after the attribute closed, or None while it is open.
    The rest may hold another attribute or the item itself (`#[inline] pub fn f()`)."""
    code = ATTRIBUTE_LITERAL_RE.sub('""', line).split('//')[0]
    for i, ch in enumerate(code):
        if ch == '[':
            depth += 1
        elif ch == ']':
            depth -= 1
            if depth == 0:
                return 0, code[i + 1:]
    return depth, None


def fn_doc_lines(fd):
    """Indexes into fd['lines'] of changed `///` doc lines directly above a changed `fn` on the same
    side of the diff that are not table rows.

    Such a block describes the function the diff adds, changes or removes: a value it returns or a
    thing it does, not a byte of a format (nife#4344: `/// **The BAR0 offset of a doorbell**` above a
    new method moved no byte of the handoff). Only a table row keeps counting. Each side is read as
    the file it is, unchanged lines included: a doc block runs over `///` lines and attributes (one
    spanning lines, such as a `#[cfg_attr(` closed lines later, included) to the item they precede,
    and its lines a side changed are skipped when that item is a `fn` the same side changed. An item
    written on an attribute's own line (`#[repr(C)] struct Header`) ends the block there, and so does
    any other line, a blank one included. Both
    sides are read, so a function that moves or changes keeps its doc paired; the caller still
    compares what a skipped line says before and after (`rule_format_crate_diff`)."""
    found = set()
    for side in '+-':
        block, depth, attribute_lines = [], 0, 0
        for i, (prefix, line) in enumerate(fd['lines']):
            if prefix not in (' ', side):
                continue  # a line only the other side has
            rest = None
            if depth > 0:
                attribute_lines += 1
                if attribute_lines > ATTRIBUTE_LINES_MAXIMUM or ITEM_START_RE.match(line):
                    block, depth = [], 0  # lost track: the doc counts, the safe direction
                else:
                    depth, rest = _close_attribute(line, depth)
                    if rest is None:
                        continue
                    line = rest  # the code after the attribute, read below as its own line
            t = line.strip()
            if t.startswith('///') and not t.startswith('////'):
                if prefix == side and not STRONG_LAYOUT_RE.search(line):
                    block.append(i)
                continue
            attribute = False
            while t.startswith('#['):
                depth, rest = _close_attribute(t, 0)
                attribute, attribute_lines = True, 0
                t = rest.strip() if rest is not None else ''
            if (attribute or depth > 0 or rest is not None) and not t:
                continue  # an attribute, open or closed, with nothing after it on the line
            if prefix == side and FN_LINE_RE.match(t):
                found.update(block)
            block = []
    return found


def changed_lines_outside_tests(fd, skip=(), with_index=False):
    """changed_lines(fd), less those inside test code on their own side of the diff, and less the
    lines of fd['lines'] at the indexes in `skip`. With `with_index`, (index, prefix, line) triples."""
    head_mask = iter(test_code_mask(head_lines(fd)))
    base_mask = iter(test_code_mask(base_lines(fd)))
    left = []
    for n, (prefix, line) in enumerate(fd['lines']):
        in_head = next(head_mask) if prefix != '-' else False
        in_base = next(base_mask) if prefix != '+' else False
        if n in skip:
            continue
        if prefix == '+' and not in_head or prefix == '-' and not in_base:
            left.append((n, prefix, line) if with_index else (prefix, line))
    return left


def is_doc_or_block_comment(line):
    """`//!`, `///` or a `/* */` line: where a crate documents its layout. A plain `//` explains the
    code beside it (#1838: `// ... the 1900-to-1970 offset ...` over a test's assert)."""
    t = line.strip()
    return t.startswith(('//!', '///')) or not t.startswith('//')


def _format_crate_of(path):
    """`crates/<name>/src/....rs` -> `<name>`, else None."""
    parts = path.split('/')
    if len(parts) > 3 and parts[0] == 'crates' and parts[2] == 'src' and path.endswith('.rs'):
        return parts[1]
    return None


def _apply_renames_to_words(line, renames):
    return re.sub(r'[A-Za-z_]\w*', lambda m: renames.get(m.group(0), m.group(0)), line)


def _const_key(line, renames, side):
    """A VERSION/MAGIC constant line as tokens, its visibility dropped (`pub(crate) const` and
    `pub const` hold the same bytes) and, on the removed side, renames read under the new name."""
    toks = line_tokens(line)
    if toks[:1] == ['pub']:
        toks = toks[1:]
        if toks[:1] == ['(']:
            toks = toks[toks.index(')') + 1:] if ')' in toks else toks
    if side == '-':
        toks = [renames.get(t, t) for t in toks]
    return tuple(toks)


def _const_key_list(lines):
    """The key of every VERSION/MAGIC constant line (any visibility) among `lines`, comments out,
    one per line, so a constant stated twice counts twice."""
    keys = []
    for line in lines:
        if is_comment_only(line) or not VERSION_OR_MAGIC_ANY_RE.match(line):
            continue
        key = _const_key(line, {}, '+')
        if key[-1:] != (';',):
            # The value runs onto another line, which this key does not hold: never equal to the
            # pin's, so a constant written so asks a person.
            key += ('<unfinished>', next(_UNFINISHED))
        keys.append(key)
    return keys


_UNFINISHED = itertools.count()


def _const_keys(lines, rel='src/lib.rs'):
    """`_const_key_list` as a count per (path relative to the crate root, key)."""
    return collections.Counter((rel, k) for k in _const_key_list(lines))


def _layout_signatures(fd):
    """The signatures of every layout statement in the doc and block comments of `fd`'s added
    lines, outside test code."""
    return collections.Counter(
        layout_signature(line) for prefix, line in changed_lines_outside_tests(fd)
        if prefix == '+' and is_comment_only(line) and is_doc_or_block_comment(line)
        and states_layout(line))


def _new_crate_constants(files, crate):
    """Every VERSION/MAGIC key at the head of `crate` when the diff adds every Rust file of it
    whole, else None. A crate the diff only edits is read by the pairing in
    `rule_format_crate_diff`; only a crate that arrives whole can be a move from elsewhere."""
    keys, rust = collections.Counter(), 0
    for fd in files:
        if fd['path'].split('/')[:2] != ['crates', crate] or not fd['path'].endswith('.rs'):
            continue
        rust += 1
        if any(prefix != '+' for prefix, _line in fd['lines']):
            return None
        rel = fd['path'][len(f'crates/{crate}/'):]
        keys.update((rel, k) for k in _const_key_list(head_lines(fd)))
    return keys if rust else None


def pinned_dependencies(manifests):
    """{crate: [(url, rev), ...]} for every first-party git dependency at a full commit or a
    release tag, inline or in a table of its own. A manifest that does not parse adds nothing, so
    its pin fetches nothing and rule 3 fires: the safe direction."""
    found = {}
    for text in manifests:
        for name, value in manifest_dependencies(text) or ():
            pin = _pin_of(value, name)
            if pin:
                pins = found.setdefault(name, [])
                if pin not in pins:
                    pins.append(pin)
    return found


def pinned_constants_from_git(base, tree=None):
    """`pinned(crate)` for rule 3, read from the manifests at `base`: the constant keys of the
    crate's own source at each revision the base pins it at, a list of (keys, layout signatures), or None when the
    base pins no such crate or a revision cannot be fetched. A failed fetch leaves the rule firing,
    so a missing network asks a person and never waves a change through. The one place rule 3 runs
    `git` against another repository."""
    tree = tree or BaseTree(base)
    names = tree.names
    deps = pinned_dependencies(tree.manifests)
    present = {n.split('/')[1] for n in names if n.startswith('crates/') and n.count('/') > 1}

    def pinned(crate):
        if crate in present:
            return None  # the base already has the crate, so the diff is an edit, not a return
        sets = []
        for url, rev in deps.get(crate, ()):
            keys = _fetch_crate_constants(url, rev, crate)
            if keys is None:
                return None
            sets.append(keys)
        return sets or None
    return pinned


# A fetch from GitHub asks `gh` for credentials, so a private crate repository resolves wherever
# `gh` can read it: from GH_TOKEN in a workflow, from `gh auth login` on a workstation. The empty
# value first drops every helper the machine's own git configuration names, and the empty askPass
# keeps git from opening a password dialog when `gh` has nothing. A machine whose git rewrites
# https to ssh (`url.<base>.insteadOf`) fetches over ssh instead, and its key decides.
GITHUB_CREDENTIALS = ('-c', 'credential.helper=', '-c', 'credential.helper=!gh auth git-credential',
                      '-c', 'core.askPass=')


def _scratch_git(directory, url):
    """`git(*args)` in the scratch repository `directory`, deaf to the caller's `GIT_` variables,
    its `fetch` carrying `gh`'s credentials when `url` is on GitHub."""
    env = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}
    env['GIT_TERMINAL_PROMPT'] = '0'
    env.pop('SSH_ASKPASS', None)
    credentials = GITHUB_CREDENTIALS if url.startswith('https://github.com/') else ()

    def git(*args):
        before = credentials if args[0] == 'fetch' else ()
        return subprocess.run(['git', '-C', directory, *before, *args], capture_output=True,
                              text=True, errors='replace', env=env, timeout=120)
    return git


def _fetch_crate_constants(url, rev, crate):
    """(the VERSION/MAGIC keys, the layout signatures) of `crate`'s Rust files in `url` at `rev`, or
    None on any failure. A `https://github.com/` URL is fetched with `gh`'s credentials, which
    answer GitHub's request for them on a private repository."""
    with tempfile.TemporaryDirectory() as tmp:
        git = _scratch_git(tmp, url)
        try:
            if git('init', '-q', '--bare').returncode or git('fetch', '-q', '--depth', '1', url,
                                                            rev).returncode:
                return None
            listing = git('ls-tree', '-r', '--name-only', 'FETCH_HEAD')
            if listing.returncode:
                return None
            return _constants_of_listing(git, listing.stdout.splitlines(), crate)
        except subprocess.TimeoutExpired:
            return None


def _constants_of_listing(git, names, crate):
    """The body of `_fetch_crate_constants`, over `git`, a function running git in the fetched
    repository, and `names`, its file list."""
    root = None
    for n in names:
        if n == 'Cargo.toml' or n.endswith('/Cargo.toml'):
            text = git('show', f'FETCH_HEAD:{n}').stdout
            if re.search(r'^\[package\]\s*\n(?:^(?!\[).*\n)*?^name\s*=\s*"' + re.escape(crate) + '"', text,
                         re.M):
                root = n[:-len('Cargo.toml')]
                break
    if root is None:
        return None
    keys, sigs = collections.Counter(), collections.Counter()
    for n in names:
        if n.startswith(root) and n.endswith('.rs'):
            shown = git('show', f'FETCH_HEAD:{n}')
            if shown.returncode:
                return None
            lines = shown.stdout.splitlines()
            rel = n[len(root):]
            keys.update(_const_keys(lines, rel))
            if rel.startswith('src/'):  # the head's layout lines are read under src/ only
                sigs.update(_layout_signatures({'lines': [('+', line) for line in lines]}))
    return keys, sigs


def rule_format_crate_diff(files, out, ctx):
    """Rule 3 over the whole diff, since a constant moved between crates is one change in two files.

    A crate whose every changed `.rs` file has the same code at base and head (`code_unchanged`:
    comments dropped, renames the diff performs read under their new names) moved no byte, so none
    of its files fires, whatever its comments say. Otherwise each format-crate file fires on its
    first unpaired line: a VERSION/MAGIC constant line, or a layout statement in a doc or block
    comment outside test code. A removed and an added line pair off when they hold the same
    constant (same tokens, visibility aside) or the same layout signature, in the same file or in
    any other file of the diff (a constant or its documentation moved to another crate). A line
    in the doc of a fn its side changed (`fn_doc_lines`) never fires alone, so the pairing reads
    the whole diff in three passes (see below) that leave each partner to the line that needs it.
    """
    renames = ctx.renames
    quiet_crates = set()
    by_crate = {}
    for fd in files:
        parts = fd['path'].split('/')
        if len(parts) > 2 and parts[0] == 'crates' and fd['path'].endswith('.rs'):
            by_crate.setdefault(parts[1], []).append(fd)
    for crate, fds in by_crate.items():
        if all(code_unchanged(fd, renames) for fd in fds):
            quiet_crates.add(crate)
    # Pools of removed lines from every Rust file in the diff, for the cross-file pairing.
    removed_consts, removed_layout = [], []
    for fd in files:
        if not fd['path'].endswith('.rs'):
            continue
        for prefix, line in changed_lines(fd):
            if prefix == '-' and not is_comment_only(line) and VERSION_OR_MAGIC_ANY_RE.match(line):
                removed_consts.append([_const_key(line, renames, '-'), fd['path'], False,
                                       bool(VERSION_OR_MAGIC_CONST_RE.match(line)), line])
        skipped_here = fn_doc_lines(fd)
        for n, prefix, line in changed_lines_outside_tests(fd, (), True):
            if (prefix == '-' and is_comment_only(line) and is_doc_or_block_comment(line)
                    and states_layout(line)):
                # [signature, path, taken, line, quiet]: a quiet line fires only through the
                # changed-number check below, never on its own.
                removed_layout.append([layout_signature(_apply_renames_to_words(line, renames)),
                                       fd['path'], False, line, n in skipped_here])

    # A crate that arrives whole and holds, name and value alike, the constants of a revision the
    # base pins it at is a move from that repository, not a new or changed format. The sets must
    # be equal, so a constant added, dropped, renamed or revalued still fires.
    moved_whole = {}   # crate -> (pin signatures, head signatures) for each pin whose constants it equals

    def is_moved(crate):
        if crate not in moved_whole:
            sets = ctx.pinned(crate) if ctx.pinned else None
            head = _new_crate_constants(files, crate) if sets else None
            moved_whole[crate] = []
            if head is not None:
                head_sigs = collections.Counter()
                for fd in files:
                    if fd['path'].startswith(f'crates/{crate}/src/') and fd['path'].endswith('.rs'):
                        head_sigs.update(_layout_signatures(fd))
                # A pin matches on equal constants and no layout statement gone from the head.
                moved_whole[crate] = [(collections.Counter(sigs), head_sigs) for keys, sigs in sets
                                      if keys == head and not sigs - head_sigs]
        return moved_whole[crate]

    def pinned_layout(crate, sig):
        # A layout statement the head makes no more often, anywhere in the crate, than a matching
        # pin does (a return may merge files, as fixtures merged image.rs into lib.rs) moved with
        # the crate. Counts, not pairs: one more statement than the pin fires whichever line it
        # is, so no order of reading lets a line take a statement another line needed. A new fn
        # doc that repeats a statement the pin holds in a struct doc therefore fires too.
        return any(head_sigs[sig] <= sigs[sig] for sigs, head_sigs in is_moved(crate))

    # Index 4 of a removed_layout entry: the line sat in the doc of a fn its side changed.
    QUIET = 4

    def take(pool, key, path, kinds=(None,), places=(True, False)):
        # The same file first, then any other: a pair in place is the likelier reading. `kinds`
        # lists, in order of preference, which removed layout lines may pair (True: one from a
        # changed fn's doc; False: any other; None: either). The file comes before the kind.
        for want_same in places:
            for kind in kinds:
                for entry in pool:
                    if (not entry[2] and entry[0] == key and (entry[1] == path) == want_same
                            and (kind is None or entry[QUIET] == kind)):
                        entry[2] = True
                        return True
        return False

    # Each file's first firing line, by index into its diff; a file fires on the earliest.
    firing = {}
    checked = []   # (fd, crate, skipped, added layout lines) for each format-crate file
    for fd in files:
        crate = _format_crate_of(fd['path'])
        if crate is None or crate in quiet_crates or not is_format_crate_source(head_lines(fd)):
            continue
        for n, (prefix, line) in enumerate(fd['lines']):
            if prefix == '+' and not is_comment_only(line) and VERSION_OR_MAGIC_CONST_RE.match(line):
                if not (take(removed_consts, _const_key(line, renames, '+'), fd['path'])
                        or is_moved(crate)):
                    firing.setdefault(fd['path'], []).append((n, line))
        skipped = fn_doc_lines(fd)
        added = [(n, line) for n, prefix, line in changed_lines_outside_tests(fd, (), True)
                 if prefix == '+' and is_comment_only(line) and is_doc_or_block_comment(line)
                 and states_layout(line)]
        checked.append((fd, crate, skipped, added))

    # Layout lines pair in three passes over the whole diff, so a line that fires without a partner
    # never loses one to a fn doc line. First, each line that fires without a partner takes a removed line that
    # would itself fire, in its own file for every file before any other file, or the pin.
    # Second, each line in a changed fn's doc takes a removed fn doc line; failing that it runs
    # the changed-number check, and only then may it take a removed line of another kind. Last, a
    # line still unpaired from the first pass may take a removed fn doc line nothing else took.
    # Two accessors that swap their offsets each take the other's removed doc and stay quiet, as
    # does an accessor whose doc changes its words with its numbers, or one whose removed doc a new
    # fn's doc read before it takes (see BUGS).
    unpaired = []
    for fd, crate, skipped, added in checked:
        for n, line in added:
            if n not in skipped:
                sig = layout_signature(line)
                if not take(removed_layout, sig, fd['path'], (False,), (True,)):
                    unpaired.append((fd, crate, n, line, sig))
    unpaired = [(fd, n, line, sig) for fd, crate, n, line, sig in unpaired
                if not (take(removed_layout, sig, fd['path'], (False,), (False,))
                        or pinned_layout(crate, sig))]
    for fd, crate, skipped, added in checked:
        for n, line in added:
            if n not in skipped:
                continue
            sig = layout_signature(line)
            if take(removed_layout, sig, fd['path'], (True,)):
                continue
            # The doc of a function the diff changed: quiet unless the same words now carry other
            # numbers (`offset 8` become `offset 12` in an accessor).
            for entry in removed_layout:
                if (entry[1] == fd['path'] and not entry[2] and entry[QUIET]
                        and entry[0][1] == sig[1] and entry[0][0] != sig[0]):
                    entry[2] = True
                    firing.setdefault(fd['path'], []).append((n, line))
                    break
            else:
                # A layout line moved from a struct to a fn's doc pairs off. A moved crate's files
                # are all added, so no removed line and no pin can matter here.
                take(removed_layout, sig, fd['path'], (False,))
    # A statement that one side wraps over a line break is a partner only: it never fires.
    # Every one the diff changes, in any file, must find its partner, or none is a partner: one left
    # over may be a field that moved, and the numbers it left must not excuse the field that took
    # them.
    wrapped = {fd['path']: {side: wrapped_layout_signatures(fd, side) for side in '-+'}
               for fd in files if fd['path'].endswith('.rs')}

    def take_wrapped(path, side, sig):
        if sig in wrapped[path][side]:
            wrapped[path][side].remove(sig)
            return True
        return False

    excused = []
    for fd, n, line, sig in unpaired:
        if take(removed_layout, sig, fd['path'], (True,)):
            continue
        if take_wrapped(fd['path'], '-', sig):
            excused.append((fd['path'], n, line))
        else:
            firing.setdefault(fd['path'], []).append((n, line))
    given = [entry for entry in removed_layout if not entry[2] and not entry[QUIET]
             and take_wrapped(entry[1], '+', entry[0])]
    if any(sides[side] for sides in wrapped.values() for side in '-+'):
        for path, n, line in excused:
            firing.setdefault(path, []).append((n, line))
    else:
        for entry in given:
            entry[2] = True

    for fd, crate, skipped, added in checked:
        if fd['path'] in firing:
            out.append(('format-crate', fd['path'], min(firing[fd['path']])[1].strip()))
            continue
        # A removed constant or layout line of this file that nothing in the diff took back.
        fired = None
        for entry in removed_consts:
            if entry[1] == fd['path'] and not entry[2] and entry[3]:
                fired = fired or entry[4]
        for entry in removed_layout:
            if entry[1] == fd['path'] and not entry[2] and not entry[QUIET]:
                fired = fired or entry[3]
        if fired:
            out.append(('format-crate', fd['path'], fired.strip()))


def wrapped_layout_signatures(fd, side):
    """The signatures of the layout statements on `side` of `fd` that a line break splits
    (`opcode in bits` / `63:56`), which `states_layout` cannot see because it reads one line."""
    found = []
    previous = None
    mask = iter(test_code_mask(base_lines(fd) if side == '-' else head_lines(fd)))
    for prefix, line in fd['lines']:
        if prefix not in (' ', side):
            continue
        tested = next(mask)
        words = re.match(r'\s*(//[/!])(?!/)\s?(.*)', line)
        here = None if tested or not words or '|' in line else (words[1], words[2], prefix == side)
        if previous and here and previous[0] == here[0] and (previous[2] or here[2]):
            joined = f'{here[0]} {previous[1].rstrip()} {here[1].lstrip()}'
            seam = len(f'{here[0]} {previous[1].rstrip()}')
            if any(m.start() < seam < m.end() for m in LAYOUT_COMMENT_RE.finditer(joined)):
                found.append(layout_signature(joined))
        previous = here
    return found


def states_layout(line):
    """A doc or block comment line that states a layout. A line with no digit and no table bar is
    prose (`... saturates to an offset of zero`): a sentence moves no byte of any format."""
    return bool(re.search(r'[\d|]', line)) and bool(LAYOUT_COMMENT_RE.search(line))


def layout_signature(line):
    return (tuple(re.findall(r'\d+', line)),
            tuple(m.group(0).strip().lower() for m in LAYOUT_COMMENT_RE.finditer(line)))


# ---- rule 4: spawnproto ---------------------------------------------------------------------------

SPAWN_PROTOCOL_PATH = 'crates/program_table/src/spawn_protocol.rs'
SPAWNPROTO_CONST_RE = re.compile(r'^\s*pub const \w+\s*:')


def rule_spawnproto(fd, out, ctx):
    if not fd['path'].endswith(posixpath.basename(SPAWN_PROTOCOL_PATH)):
        return
    if code_unchanged(fd, ctx.renames):
        return
    left = unpaired_const_changes(fd, SPAWNPROTO_CONST_RE, ctx.renames)
    if left:
        out.append(('spawnproto', fd['path'], left[0].strip()))


# ---- rule 5: AGENTS.md, CLAUDE.md and design/decisions/*.md (past frontmatter and bookkeeping) ----
#
# calef, 2026-10-11 (UTC), after approving #1953 by hand (two link targets in §147 (a timer a
# userspace service cannot hold) retargeted to a split note, no word of the ruling changed): "I
# need to review and approve decisions, but I don't think I need to approve minor bookkeeping edits
# like this one." So a decision file's body is compared base against head after normalizing away
# exactly three things, and only a difference that survives fires:
#
#   (a) a markdown link's target: `[text](target)` and `[text](target#anchor)` keep their text and
#       lose their target, so retargeting is quiet and adding or removing a link is not;
#   (b) a backticked repository path: `` `notes/x.md` `` and `` `notes/y/z.md#h` `` read the same.
#       A link whose whole text is such a path reads as the bare path too, which is #1953's shape
#       (a backticked path became a link to its successor);
#   (c) wrapping and whitespace: the body is compared as blocks (a paragraph, a heading, a list
#       item, a table row, a quote or fence line), each block's lines joined and its runs of
#       whitespace collapsed, so a reflow pairs off and a block boundary still counts.
#
# A block that differs under those three gets one more reading, (d), since a link retargeted into
# the record's qualified-path form (milestone 1018 (the design record moves to `nifeos/record`
# and is published as a website), step 6) is the same bookkeeping in another spelling: a Markdown link `[text](relative/target#anchor)` whose target, resolved against the
# file, is a repository path P reads the same as `` `nifeos/<repository>:P` `` when its text is
# P, P's file name or P's stem (backticks around the text allowed), and as
# ``text (`nifeos/<repository>:P`)`` otherwise. Both sides of the block are read this way, then
# normalized by (a) to (c), and the pair is quiet when they then agree. The path must be the
# resolved target exactly; an anchor drops, and so does a name of P written just before the
# parenthesis. Every other word on either side is compared as written. A block that also
# retargets an ordinary link fires under (d), since (d) keeps every link's target: the safe
# direction. So does a target that left for a crate's own repository, whose path differs (BUGS).
#
# The comparison is over the whole file (the diff is one hunk holding it), not line by line. Any
# other difference fires: a word, a number, a quotation, a heading, a list item, a table cell. Any
# edit to AGENTS.md or CLAUDE.md fires; the ruling covered decision files only.
#
# A rename or move of a decision file, into, out of or inside `design/decisions/`, fires from the
# path change alone, whatever its body says. The finding names the decision at its
# `design/decisions/` path, preferring the head's path, and says when the text changed too.
#
# A "repository path" is one whose first segment, past any `./` or `../`, is a top-level entry of
# this tree. That keeps `/dev/kmsg`, `America/Los_Angeles` and a URL out: §-files cite all three,
# and changing one is substance. A top-level entry added later and missing below makes its paths
# fire, which is the safe direction (BUGS).

REPO_TOP_LEVEL = frozenset((
    '.agents', '.cargo', '.claude', '.githooks', '.github', 'AGENTS.md', 'ARCHITECTS.md',
    'CLAUDE.md', 'CODE_OF_CONDUCT.md', 'CONTRIBUTING.md', 'Cargo.lock', 'Cargo.toml', 'README.md',
    'SECURITY.md', 'art', 'bench', 'briefs', 'c_library', 'components', 'crates',
    'cryptography_exerciser', 'cryptography_provider', 'design', 'entropy_backend', 'fixtures',
    'fuzz', 'helpers', 'jig', 'kernel', 'notes', 'packages', 'patches', 'pinned_tls_client',
    'pinned_tls_exerciser', 'redoxfs_server', 'script', 'std_exerciser', 'system_tests', 'targets',
    'tools', 'uefi_loader', 'vendor', 'xtask'))

PATH_TEXT_RE = re.compile(r'[\w.\-/]+(?:#[\w.\-]*)?')
BACKTICK_SPAN_RE = re.compile(r'`([^`]+)`')
# `[text](target "title")`, with one level of parentheses allowed inside the target.
MD_LINK_RE = re.compile(r'(!?)\[([^\[\]]*)\]\((?:[^()\s]|\([^()\s]*\))*(?:\s+"[^"]*")?\)')
BLOCK_START_RE = re.compile(r'\s*(?:#{1,6}\s|[-*+]\s|\d+[.)]\s|\||>|```|~~~)')
PATH_TOKEN = '\x00path\x00'
TARGET_TOKEN = '\x00target\x00'


def is_repo_path(text):
    text = text.strip()
    if not PATH_TEXT_RE.fullmatch(text):
        return False
    path = text.split('#', 1)[0]
    while path.startswith('../') or path.startswith('./'):
        path = path[path.index('/') + 1:]
    return path.split('/', 1)[0] in REPO_TOP_LEVEL


def normalize_bookkeeping(text):
    """One block's joined text with (a), (b) and (c) above normalized away."""
    text = BACKTICK_SPAN_RE.sub(
        lambda m: PATH_TOKEN if is_repo_path(m.group(1)) else m.group(0), text)
    text = MD_LINK_RE.sub(
        lambda m: (PATH_TOKEN if m.group(2).strip() == PATH_TOKEN or is_repo_path(m.group(2))
                   else f"{m.group(1)}[{m.group(2)}]({TARGET_TOKEN})"), text)
    return ' '.join(text.split())


# (d)'s two spellings of a qualified path, and a relative Markdown link it may replace.
QUALIFIED_PATH = r'`nifeos/[\w.\-]+:([\w.\-/]+)(?:#[\w.\-]*)?`'
QUALIFIED_PAREN_RE = re.compile(r'(?:(\S+)\s+)?\(' + QUALIFIED_PATH + r'\)')
QUALIFIED_RE = re.compile(QUALIFIED_PATH)
RELATIVE_LINK_RE = re.compile(r'(?<!!)\[([^\[\]]*)\]\(([\w.\-/]+)(?:#[\w.\-]*)?\)')


def _qualified_token(path):
    return f'\x00qualified:{path}\x00'


def _names_of(path):
    name = posixpath.basename(path)
    return {path, name, posixpath.splitext(name)[0]}


def _resolve_link(target, file_path):
    """A relative link target -> the repository path it names, or None."""
    if '://' in target or target.startswith('/'):
        return None
    resolved = posixpath.normpath(posixpath.join(posixpath.dirname(file_path), target))
    if resolved.startswith('../') or resolved == '..' or not is_repo_path(resolved):
        return None
    return resolved


def qualify_links(text, file_path):
    """One block's joined text with (d) above read into one spelling."""
    def paren(m):
        before, path = m.group(1), m.group(2)
        if before is None or before.strip('`') in _names_of(path):
            return _qualified_token(path)
        return f'{before} {_qualified_token(path)}'

    def link(m):
        words, path = m.group(1), _resolve_link(m.group(2), file_path)
        if path is None:
            return m.group(0)
        if words.strip().strip('`') in _names_of(path):
            return _qualified_token(path)
        return f'{words} {_qualified_token(path)}'

    text = QUALIFIED_PAREN_RE.sub(paren, text)
    text = QUALIFIED_RE.sub(lambda m: _qualified_token(m.group(1)), text)
    return RELATIVE_LINK_RE.sub(link, text)


def decision_body(lines):
    """A decision file's lines past its frontmatter (the first `---`-delimited block)."""
    body, dash_count, in_frontmatter = [], 0, False
    for line in lines:
        if line.strip() == '---':
            dash_count += 1
            in_frontmatter = (dash_count == 1)
            continue
        if not in_frontmatter:
            body.append(line)
    return body


def raw_blocks(lines):
    """Body lines -> each block's lines joined: split at blank lines and at each block-starting
    line."""
    blocks, cur = [], []
    for line in lines:
        if not line.strip() or (cur and BLOCK_START_RE.match(line)):
            if cur:
                blocks.append(cur)
            cur = [line] if line.strip() else []
            continue
        cur.append(line)
    if cur:
        blocks.append(cur)
    return [' '.join(b) for b in blocks]


def bookkeeping_equal(base_lines_, head_lines_, file_path):
    """Whether two decision bodies differ by bookkeeping alone, (a) to (d) above."""
    base, head = raw_blocks(base_lines_), raw_blocks(head_lines_)
    if len(base) != len(head):
        return False
    return all(
        normalize_bookkeeping(b) == normalize_bookkeeping(h)
        or normalize_bookkeeping(qualify_links(b, file_path))
        == normalize_bookkeeping(qualify_links(h, file_path))
        for b, h in zip(base, head))


AGENT_INSTRUCTIONS = ('AGENTS.md', 'CLAUDE.md')
DECISIONS_DIRECTORY = 'design/decisions/'


def _is_decision_file(path):
    """A decision of the record: a Markdown file under design/decisions/, not README.md."""
    # Not a decision. README.md held the generated index table until calef retired it on
    # 2026-10-12 (UTC), and since then it holds only how the directory works, so neither its prose
    # nor that table's removal is a ruling to review.
    return (path.startswith(DECISIONS_DIRECTORY) and path.endswith('.md')
            and path != DECISIONS_DIRECTORY + 'README.md')


def rule_decisions(fd, out, _ctx=None):
    path = fd['path']
    old_path = fd.get('old_path', path)
    # Any entry counts: a rename, a deletion or a mode change has no changed line.
    sides = (path,) if fd.get('copied') else (path, old_path)
    for name in AGENT_INSTRUCTIONS:
        finding = ('decisions', name, f'({name} changed)')
        if name in sides and finding not in out:   # git writes a link made a file as two entries
            out.append(finding)
    if not fd.get('copied') and old_path != path:
        # A moved decision's body can be unchanged, and the body comparison then calls the move
        # quiet; the path change itself is the edit to the record. The head's path comes first,
        # because `drop_ruled` compares the file there. A move that also changes the text says so:
        # approving the move must not read as approving words nobody was told about.
        text = ('' if bookkeeping_equal(decision_body(base_lines(fd)), decision_body(head_lines(fd)),
                                        path) else ', and its text changed')
        if _is_decision_file(path):
            out.append(('decisions', path, f'(renamed from {old_path}{text})'))
            return
        if _is_decision_file(old_path):
            out.append(('decisions', old_path, f'(renamed to {path}{text})'))
            return
    if path in AGENT_INSTRUCTIONS:
        return
    if not _is_decision_file(path):
        return
    base_body = decision_body(base_lines(fd))
    head_body = decision_body(head_lines(fd))
    if bookkeeping_equal(base_body, head_body, path):
        return  # frontmatter only, or bookkeeping (calef, 2026-10-11 UTC)
    dash_count = 0
    in_frontmatter = False
    for prefix, line in fd['lines']:
        if line.strip() == '---':
            dash_count += 1
            in_frontmatter = (dash_count == 1)
            continue
        if in_frontmatter:
            continue
        if prefix in ('+', '-') and line.strip():
            out.append(('decisions', path, line.strip()))
            return
    out.append(('decisions', path, '(a blank line moved a block boundary)'))


# ---- rule 6: system-call-error -----------------------------------------------------------------------
#
# #1745 (2026-10-06): `AddressSpace::LIST` began refusing a forged cursor with `BadPointer`, a new
# answer from an existing method, and no rule fired, because the constants were untouched and the
# change was seven lines of `kernel/src/system_call.rs`. A method's errors are part of what a program is
# written against (§10 (the capability-based microkernel process model), §16 (object revocation)),
# so a changed line there naming an `Error::` variant fires. A line removed and added back verbatim
# is a move, not a change, and pairs off.

SYSTEM_CALL_FILE = 'kernel/src/system_call.rs'
SYSTEM_CALL_DIRECTORY = 'kernel/src/system_call/'
SYSTEM_CALL_ERROR_RE = re.compile(r'\bError::[A-Z]\w*')


def rule_system_call_error(fd, out, ctx):
    path = fd['path']
    if not (path == SYSTEM_CALL_FILE or path.startswith(SYSTEM_CALL_DIRECTORY)):
        return
    if code_unchanged(fd, ctx.renames):
        return  # the same code once renames read under their new names (#2779, #2809)
    added, removed = [], []
    for prefix, line in changed_lines(fd):
        if is_comment_only(line) or not SYSTEM_CALL_ERROR_RE.search(line.split('//')[0]):
            continue
        toks = line_tokens(line)
        if prefix == '-':
            toks = [ctx.renames.get(t, t) for t in toks]
        (added if prefix == '+' else removed).append((tuple(toks), line.strip()))
    for toks, line in added:
        hit = next((i for i, (rt, _l) in enumerate(removed) if rt == toks), None)
        if hit is not None:
            removed.pop(hit)  # moved, or renamed around the same error
            continue
        out.append(('system-call-error', path, line))
        return
    if removed:
        out.append(('system-call-error', path, removed[0][1]))


RULES = (rule_abi_surface, rule_spawnproto, rule_decisions, rule_system_call_error)


# ---- the paths the rules name --------------------------------------------------------------------
#
# A rule whose path has moved, or is a link, fires on nothing and says nothing. So the selftest
# holds every path below to the tree. A rule that names a new path adds it here.

RULE_PATHS = (*AGENT_INSTRUCTIONS, SYSTEM_CALL_FILE, SYSTEM_CALL_DIRECTORY, SPAWN_PROTOCOL_PATH,
              'crates/', PUBLISH_ALLOWLIST, 'Cargo.toml', 'Cargo.lock', CARGO_CONFIG_PATHS[0])

# A path that left the tree -> where it went, and the issue that gives its rule something to read.
DEPARTED_PATHS = {DECISIONS_DIRECTORY: 'nifeos/record (record#853)'}


def stale_rule_paths(root, paths=RULE_PATHS, departed=DEPARTED_PATHS):
    """What is wrong with the paths the rules name, in the tree at `root`: one line each, or [].

    A path ending in `/` must be a directory that holds something, any other a regular file. A
    link, or a path through one, passes only when it leads to another of `paths`: git names the
    file a change was made in, never the link to it. A departed path must be absent.
    """
    root = os.path.realpath(root)
    named = {p.rstrip('/') for p in paths}
    wrong = []
    for path in paths:
        full = os.path.join(root, path)
        if path.endswith('/'):
            present = os.path.isdir(full) and bool(os.listdir(full))
        else:
            present = os.path.isfile(full)
        if not present:
            wrong.append(f'{path} is not in the tree; point the rule at where it went')
            continue
        real = os.path.relpath(os.path.realpath(full), root)
        if real != path.rstrip('/') and real not in named:
            wrong.append(f'{path} is a link to {real}, which no rule names')
    for path, home in departed.items():
        if os.path.lexists(os.path.join(root, path.rstrip('/'))):
            wrong.append(f'{path} is in the tree, and DEPARTED_PATHS says it left for {home}')
    return wrong


# ---- the question each finding puts to calef ------------------------------------------------------
#
# Ruled 2026-10-08 (UTC), on #1838's hold: the label does not make sense on its own, so the
# comment says what the false positive is about. A hold is released only by his ruling, so the bot's comment has to say what the
# ruling is about. The question lives here, beside the rule it belongs to, so a new rule cannot be
# added without one (`question` raises on an unknown rule, and the selftest asks every rule's).
# helpers/architect-label-comment.sh and helpers/merge-drain.sh's `surface-no-hold` both print it
# through `--ask`. The dependency question cites §46 (thin primitives or whole subsystems), the
# decision every new dependency is ruled under.

def _crate(path):
    parts = path.split('/')
    return parts[1] if len(parts) > 2 and parts[0] == 'crates' else path


def _section(path):
    m = re.match(r'design/decisions/0*(\d+)-(.*)\.md$', path)
    return f"§{m.group(1)} ({m.group(2).replace('-', ' ')})" if m else path


def _is_source_change(detail):
    """True when a dependency finding names a change of source rather than a crate and version."""
    return ' from ' in detail or detail.startswith(('[patch', '[replace]', 'cargo configuration'))


QUESTIONS = {
    'abi-surface': lambda p, d: (
        "Does this move of the `moho_abi` pin change a number, error, call or layout word that "
        f"every program is compiled against, and do you approve it (`{d}`)?"),
    'dependency': lambda p, d: (
        f"Do you approve this change of where cargo fetches code (`{d}`), in `{p}`?"
        if _is_source_change(d) else
        f"Do you approve taking `{d}` as a dependency (§46), in `{p}`?"),
    'format-crate': lambda p, d: (
        f"Does this change the bytes of `{_crate(p)}`'s format (a version, magic value or field "
        "layout) that another program reads?"),
    'spawnproto': lambda p, d: (
        f"Does this change a spawn-protocol value another program sends or reads (`{d}`)?"),
    'decisions': lambda p, d: (
        f"Do you approve this edit to {p}?" if p in AGENT_INSTRUCTIONS
        else f"Do you approve this move of {_section(p)} {d}?" if d.startswith('(renamed ')
        else f"Do you approve this edit to {_section(p)}? It changes more than link targets, "
        "repository paths or wrapping, which no longer need you (your ruling, 2026-10-11 UTC)."),
    'system-call-error': lambda p, d: (
        f"Does this change which error a system call method can return (`{d}`)?"),
}

# Why each finding might be a one-way door, and what answer releases the hold. A false positive
# costs calef a read and a missed one-way door costs more, so each finding says which it might be:
# the answer is then a sentence, not a reading of the diff. The released-by line names the answers
# the maintainer records with script/record-ruling; nothing here releases a hold itself.
WHY_ONE_WAY = {
    'abi-surface': "every program is compiled against these numbers, and a program built before "
                   "the change keeps the old one",
    'dependency': "code nife ships or builds with would come from outside the organization, or "
                  "from a new place, and §46 rules each third-party crate and its source",
    'format-crate': "a program built from another commit may read these bytes: an installed "
                    "package, a stored file, a page a previous kernel wrote, a live swap",
    'spawnproto': "the spawner and every program it starts agree on these values",
    'decisions': "a decision is the record every lane and reader acts on",
    'system-call-error': "programs branch on the errors a method returns, so a new or vanished error "
                     "changes what callers must handle",
}
RELEASED_BY = {
    'abi-surface': "\"nothing moved\" (a rename), or approval of the new or changed value; a pin "
                   "off moho_abi's main is fixed by pinning a commit on it, or a release tag "
                   "whose commit is on main, and a failed fetch by a new push once the fetch "
                   "works",
    'dependency': "approval of the crate at that version and from that source (§46), or "
                  "\"already approved\" naming the ruling that covers it",
    'format-crate': "\"no bytes moved\"; or approval of the new layout, saying either "
                    "\"provisional, in-image\" (every reader and writer ships in one image from one "
                    "commit and nothing persists it) or that older readers must keep working",
    'spawnproto': "\"nothing moved\", or approval of the new or changed value",
    'decisions': "approval of the edit, or a send-back naming what to change",
    'system-call-error': "\"same errors\" (a refactor or rename), or approval of the new error "
                     "behavior",
}

UNEXAMINED_QUESTION = (
    "The rules could not read this diff. Does any of it need your ruling (the system call surface, a "
    "dependency, a wire format or a decision)?")


def question(rule, path, detail):
    return QUESTIONS[rule](path, detail.replace('`', ''))


def ask(report):
    """Report lines (`rule: file: detail`, as `main` prints) -> one markdown list item each, the
    question first and the match after it. A line this file did not write passes through as is."""
    items = []
    for line in report.splitlines():
        if not line.strip():
            continue
        if line.startswith('unexamined:'):
            items.append(f"- **{UNEXAMINED_QUESTION}**\n  ({line.strip()})")
            continue
        rule, _, rest = line.partition(': ')
        path, _, detail = rest.partition(': ')
        if rule not in QUESTIONS:
            items.append(f"- {line.strip()}")
            continue
        items.append(f"- **{question(rule, path, detail)}**\n"
                     f"  ({rule}, `{path}`, matched `{detail.replace('`', '')}`)\n"
                     f"  Why it might be one-way: {WHY_ONE_WAY[rule]}.\n"
                     f"  Released by: {RELEASED_BY[rule]}.")
    return '\n'.join(items)


def merge_bases(main, head):
    """Every merge base of `main` and `head`. More than one when the branch merged another branch
    that main also merged (a criss-cross), and then `git merge-base` alone picks one at random."""
    r = subprocess.run(['git', 'merge-base', '--all', main, head], capture_output=True, text=True)
    return r.stdout.split() if r.returncode == 0 else []


def git_blob(rev, path):
    """The blob id of `path` at `rev`, or None when the path is absent there."""
    r = subprocess.run(['git', 'rev-parse', '--verify', '--quiet', f'{rev}:{path}'],
                       capture_output=True, text=True)
    return r.stdout.strip() if r.returncode == 0 else None


def drop_ruled(findings, head, base, ruled, blob):
    """`findings` less those an open pull request's ruling already covers, with what covered each.

    `ruled` is [(number, head, [its merge bases with main])] for open pull requests that carry
    `architect-ruled` and not `held-by-lane`. A finding in `path` is covered when, for one of them,
    the file at this head is the file at that head and the file at this base is the file at one of
    its bases: then this diff of the file is that diff of the file, byte for byte, and the ruling
    read it. The test is the whole file, so a branch that changes the ruled file any further still
    fires on it. Measured 2026-11-11 (UTC): #3450 merged #3434's branch and was held for #3434's
    §130 (how the userspace clock service reads the x86 CMOS RTC) edit, which #3434's
    ruling covers; both blobs match. A file whose blob this diff does not change (a mode change) is
    never covered: every pull request that leaves the file alone holds the same blob.
    `blob(rev, path)` is `git_blob`, injected so the selftest needs no repository.
    """
    kept, covered = [], []
    for rule, path, detail in findings:
        by = None
        for number, r_head, r_bases in ruled:
            if (blob(head, path) not in (None, blob(base, path)) and blob(head, path) == blob(r_head, path)
                    and any(blob(base, path) == blob(rb, path) for rb in r_bases)):
                by = number
                break
        if by is None:
            kept.append((rule, path, detail))
        else:
            covered.append((rule, path, by))
    return kept, covered


def keep_common(runs):
    """The findings of the first run whose (rule, file) every run has."""
    keep = set.intersection(*({(r, p) for r, p, _d in run} for run in runs))
    return [f for f in runs[0] if (f[0], f[1]) in keep]


# The diff the rules read, whatever the local configuration and whatever the tree under review
# says: a `.gitattributes` the pull request adds could mark a manifest binary or hand it to a
# text conversion, and a `.gitmodules` could hide a submodule's commit, so every such setting is
# overridden here rather than left to the checkout.
DIFF_COMMAND = ('-c', 'core.quotePath=false', '-c', 'diff.noprefix=false',
                '-c', 'diff.mnemonicPrefix=false', '-c', 'diff.renames=true', 'diff', '--text',
                '--no-ext-diff', '--no-textconv', '--ignore-submodules=none', '--submodule=short',
                '--no-color', '--no-relative', '--src-prefix=a/', '--dst-prefix=b/',
                '--unified=1000000')


def evaluate_against(main, head, ruled_heads=(), labels=()):
    """The findings of `head` against `main`, read from every merge base; one kept only when every
    base yields it (same rule, same file), and when no open ruled pull request covers it.

    A pull request that already carries `architect-ruled` or `held-by-lane` (`labels`) is answered:
    nothing is read and no finding is returned, whatever its diff still matches. The check comes
    before any `git` call, so a caller pays only the interpreter's start (nife#4947).

    A change the pull request makes shows in the diff from each base. A change main made, which a
    branch carries because it merged a branch main also merged, shows only from a base that
    predates it. Measured 2026-11-11 (UTC): the merge drain held #2838, #3167, #3171, #3173, #3224
    and #3416 on decision files only main had changed, each a head with two merge bases, and with
    the intersection none of the six fires. `ruled_heads` is [(number, head)] for the open pull
    requests `drop_ruled` reads. Returns (findings, covered), or None when there is no merge base.
    """
    if {'architect-ruled', 'held-by-lane'} & set(labels):
        return [], []
    bases = merge_bases(main, head)
    if not bases:
        return None
    ruled = [(n, h, merge_bases(main, h)) for n, h in ruled_heads]
    runs, covered = [], []
    tables = AbiTables()   # one for every base, so a run fetches moho_abi at most once
    blobs = {}   # manifest and lock texts by blob id, read once across the bases
    for base in bases:
        tree = BaseTree(base, blobs)
        diff = subprocess.run(['git', *DIFF_COMMAND, base, head], check=True,
                              capture_output=True).stdout.decode('utf-8', 'replace')
        kept, cov = drop_ruled(evaluate(diff, known_deps_from_git(base, tree),
                                        pinned_constants_from_git(base, tree),
                                        abi_pins_from_git(base, tree, tables)),
                               head, base, ruled, git_blob)
        runs.append(kept)
        covered.extend(cov)
    return drop_manifest_echoes(drop_lock_echoes(keep_common(runs))), covered


def evaluate(diff_text, known=None, pinned=None, abi=None):
    """The diff text -> [(rule, path, detail), ...], one entry per file per rule that fired."""
    known = known if known is not None else KnownDeps()
    out = []
    files = parse_diff(diff_text)
    ctx = Context(files, pinned, abi)
    releases = registry_release_names(files)
    rule_format_crate_diff(files, out, ctx)
    links = head_links(files, known.links)
    rule_links(out, known, links)
    for fd in files:
        for rule in RULES:
            rule(fd, out, ctx)
        rule_dependency(fd, out, known, links, releases)
    return out


def drop_manifest_echoes(out):
    """`out` with the same dependency finding kept once, where several manifests ask it.

    A workspace that declares one dependency in more than one manifest (a root and a crate, say)
    gives the same name and the same change in each, so the labeler asked one question two or
    three times in one pull request (nife#4947). The first reading in diff order is kept; a
    different detail for the same name, and every lock or configuration finding, stays.

    An `abi-surface` finding is kept once per detail in any file, locks included: a move of the
    `moho_abi` pin touches every manifest and lock that names it."""
    seen, kept = set(), []
    for rule, path, detail in out:
        if rule == 'abi-surface' or (rule == 'dependency' and path.endswith('Cargo.toml')):
            key = (rule, detail)
            if key in seen:
                continue
            seen.add(key)
        kept.append((rule, path, detail))
    return kept


def drop_lock_echoes(out):
    """`out` without a lock's finding that a crate is now from crates.io when a manifest finding
    already says it left its source: one move, asked once. The last step, after every finding
    that could drop the manifest's is gone, so a lock finding never goes with no other in its
    place."""
    left = {detail.split(' ', 1)[0] for rule, path, detail in out
            if rule == 'dependency' and path.endswith('Cargo.toml') and ' no longer from ' in detail}
    return [(rule, path, detail) for rule, path, detail in out
            if not (rule == 'dependency' and path.endswith('Cargo.lock')
                    and f' from {CRATES_IO}, in the lock' in detail
                    and detail.split(' ', 1)[0] in left)]


# ---- the selftest ---------------------------------------------------------------------------------
#
# Every fixture is a literal `diff --git` block, the shape `git diff --unified=1000000` produces
# (each fixture is deliberately small, well under any real file's line count, so the "one hunk holds
# the whole file" property the docstring argues for holds trivially here too). Each names the rule
# it is meant to prove, or `None` for a negative case that must stay quiet.

# What the fixtures' pretend base tree already depends on (one manifest, one lock).
KNOWN_BASE = KnownDeps(
    manifests=['[dependencies]\nredox_syscall = { version = "0.9.0", default-features = false }\n'
               'getrandom = "0.4"\n'],
    locks=['[[package]]\nname = "libc"\nversion = "0.2.150"\n'])

RETURNED_CRATE = """\
diff --git a/crates/ladder/src/lib.rs b/crates/ladder/src/lib.rs
new file mode 100644
--- /dev/null
+++ b/crates/ladder/src/lib.rs
@@ -0,0 +1,3 @@
+//! A returned crate.
+pub const VERSION: u32 = {value};
{extra}+pub fn read() {{}}
"""

# What the base's pin holds of that crate: one constant, and no layout statement.
PINNED_VERSION_ONE = lambda crate: ([(_const_keys(['pub const VERSION: u32 = 1;']),
                                      collections.Counter())] if crate == 'ladder' else None)

# `moho_abi`'s table as the fixtures' base pin holds it, and the two pins they move between.
ABI_TABLE_TEXT = """\
# A comment.
version: 2.0
digest: 0x1
reason: as recorded

call rendezvous::RECEIVE answer words = 5
number SYSTEM_CALL_EXIT = 0
number SYSTEM_CALL_EXIT_THREAD = 4
"""
ABI_OLD, ABI_NEW = 'a' * 40, 'b' * 40


def _stub_abi(new_text=ABI_TABLE_TEXT, sources=(ABI_OLD,)):
    """An `AbiPins` whose `ABI_NEW` holds `new_text`, or no table that can be read when None."""
    texts = {ABI_OLD: ABI_TABLE_TEXT, ABI_NEW: new_text}

    def tables(revision):
        if texts[revision] is None:
            return None, ABI_NO_TABLE
        return parse_abi_table(texts[revision]), None
    return AbiPins(frozenset(sources), tables)


def _abi_manifest(new, old=None, path='c_library/Cargo.toml'):
    """A diff of one manifest whose dependency line `old` (none: a new line) becomes `new`."""
    removed = f'-{old}\n' if old else ''
    return (f'diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n'
            f'@@ -1,2 +1,2 @@\n [dependencies]\n{removed}+{new}\n')


def _abi_line(rev, repository=ABI_REPOSITORY, name=ABI_CRATE, extra=''):
    return f'{name} = {{ {extra}git = "{repository}", rev = "{rev}" }}'


def _abi_tag_line(tag, repository=ABI_REPOSITORY, name=ABI_CRATE, extra=''):
    return f'{name} = {{ {extra}git = "{repository}", tag = "{tag}" }}'


def _abi_package(prefix, rev, repository=ABI_REPOSITORY, version='0.1.0'):
    lines = ('[[package]]', f'name = "{ABI_CRATE}"', f'version = "{version}"',
             f'source = "git+{repository}?rev={rev}#{rev}"')
    return ''.join(f'{prefix}{line}\n' for line in lines)


def _abi_tag_package(prefix, tag, commit, repository=ABI_REPOSITORY, version='0.1.0'):
    lines = ('[[package]]', f'name = "{ABI_CRATE}"', f'version = "{version}"',
             f'source = "git+{repository}?tag={tag}#{commit}"')
    return ''.join(f'{prefix}{line}\n' for line in lines)


def _abi_lock(body):
    return ('diff --git a/Cargo.lock b/Cargo.lock\n--- a/Cargo.lock\n+++ b/Cargo.lock\n'
            f'@@ -1,4 +1,8 @@\n{body}')


ABI_BUMP = _abi_manifest(_abi_line(ABI_NEW), _abi_line(ABI_OLD))
ABI_FORK = 'https://github.com/partsfoundry/moho_abi'
# Every call of the tables of the fixture that must make none.
ABI_UNCALLED = []

FIXTURES = [
    ("abi: a pin whose table changes a system call number fires", ABI_BUMP, 'abi-surface',
     None, None, _stub_abi(ABI_TABLE_TEXT.replace('EXIT = 0', 'EXIT = 9'))),

    ("abi: a pin whose table adds a number fires", ABI_BUMP, 'abi-surface',
     None, None, _stub_abi(ABI_TABLE_TEXT + 'number SYSTEM_CALL_YIELD = 1\n')),

    ("abi: a pin whose table removes a number fires", ABI_BUMP, 'abi-surface',
     None, None, _stub_abi(ABI_TABLE_TEXT.replace('number SYSTEM_CALL_EXIT_THREAD = 4\n', ''))),

    ("abi: a pin whose table changes only a call's answer words fires", ABI_BUMP, 'abi-surface',
     None, None, _stub_abi(ABI_TABLE_TEXT.replace('answer words = 5', 'answer words = 6'))),

    ("abi: a pin that moves no entry stays quiet", ABI_BUMP, None, None, None, _stub_abi()),

    ("abi: a pin whose table differs only in digest and reason stays quiet", ABI_BUMP, None,
     None, None, _stub_abi(ABI_TABLE_TEXT.replace('0x1', '0x2').replace('as recorded', 'a = b'))),

    ("abi: a pin whose table cannot be read fires", ABI_BUMP, 'abi-surface',
     None, None, _stub_abi(None)),

    ("abi: a pin in a lock alone fires",
     _abi_lock(_abi_package(' ', ABI_OLD) + _abi_package('+', ABI_NEW, version='0.2.0')),
     'abi-surface', None, None, _stub_abi(ABI_TABLE_TEXT.replace('EXIT = 0', 'EXIT = 9'))),

    ("abi: a crate that takes the pin the base has stays quiet",
     _abi_manifest(_abi_line(ABI_OLD), path='crates/new/Cargo.toml'), None,
     None, None, AbiPins(frozenset({ABI_OLD}), ABI_UNCALLED.append)),

    ("abi: moho_abi from another repository fires",
     _abi_manifest(_abi_line(ABI_OLD, ABI_FORK), _abi_line(ABI_OLD)), 'abi-surface',
     None, None, _stub_abi()),

    ("abi: moho_abi from another repository fires, in a lock",
     _abi_lock(_abi_package('-', ABI_OLD) + _abi_package('+', ABI_OLD, ABI_FORK)), 'abi-surface',
     None, None, _stub_abi()),

    ("abi: moho_abi from a path fires",
     _abi_manifest('moho_abi = { path = "../moho_abi" }', _abi_line(ABI_OLD)), 'abi-surface',
     None, None, _stub_abi()),

    ("abi: moho_abi from a branch fires",
     _abi_manifest(f'moho_abi = {{ git = "{ABI_REPOSITORY}", branch = "main" }}',
                   _abi_line(ABI_OLD)), 'abi-surface', None, None, _stub_abi()),

    ("abi: moho_abi from a short rev fires",
     _abi_manifest(_abi_line('a' * 12), _abi_line(ABI_OLD)), 'abi-surface',
     None, None, _stub_abi()),

    ("abi: a lock whose rev is not its locked commit fires",
     _abi_lock(_abi_package('-', ABI_OLD)
               + _abi_package('+', ABI_OLD).replace(f'#{ABI_OLD}', f'#{ABI_NEW}')),
     'abi-surface', None, None, _stub_abi()),

    ("abi: moho_abi taken from the workspace entry stays quiet",
     _abi_manifest('moho_abi = { workspace = true }'), None,
     # The base holds the line, so rule 2 does not ask either.
     KnownDeps(manifests=['[dependencies]\nmoho_abi = { workspace = true }\n']),
     None, _stub_abi()),

    ("abi: another package renamed to moho_abi stays quiet",
     _abi_manifest(_abi_line(ABI_NEW, extra='package = "other", ')), None,
     None, None, _stub_abi(ABI_TABLE_TEXT.replace('EXIT = 0', 'EXIT = 9'))),

    ("abi: a renamed dependency on moho_abi is read",
     _abi_manifest(_abi_line(ABI_NEW, name='abi', extra='package = "moho_abi", ')),
     'abi-surface', None, None, _stub_abi(ABI_TABLE_TEXT.replace('EXIT = 0', 'EXIT = 9'))),

    ("abi: a pin with no base to compare fires", _abi_manifest(_abi_line(ABI_NEW)),
     'abi-surface'),

    ("abi: a release-tag pin whose table changes a system call number fires",
     _abi_manifest(_abi_tag_line('v0.1.0-pre.2'), _abi_tag_line('v0.1.0-pre.1'))
     + _abi_lock(_abi_tag_package('-', 'v0.1.0-pre.1', ABI_OLD)
                 + _abi_tag_package('+', 'v0.1.0-pre.2', ABI_NEW)),
     'abi-surface', None, None,
     _stub_abi(ABI_TABLE_TEXT.replace('EXIT = 0', 'EXIT = 9'))),

    ("abi: a release-tag pin that moves no entry stays quiet",
     _abi_manifest(_abi_tag_line('v0.1.0-pre.2'), _abi_tag_line('v0.1.0-pre.1'))
     + _abi_lock(_abi_tag_package('-', 'v0.1.0-pre.1', ABI_OLD)
                 + _abi_tag_package('+', 'v0.1.0-pre.2', ABI_NEW)),
     None, None, None, _stub_abi()),

    ("abi: moho_abi from another repository by release tag fires",
     _abi_manifest(_abi_tag_line('v0.1.0-pre.1', repository=ABI_FORK),
                   _abi_tag_line('v0.1.0-pre.1')),
     'abi-surface', None, None, _stub_abi()),

    ("abi: moho_abi from another repository by release tag fires, in a lock",
     _abi_lock(_abi_tag_package('-', 'v0.1.0-pre.1', ABI_OLD)
               + _abi_tag_package('+', 'v0.1.0-pre.1', ABI_OLD, repository=ABI_FORK)),
     'abi-surface', None, None, _stub_abi()),

    ("abi: moho_abi from a tag that is not a release tag fires",
     _abi_manifest(_abi_tag_line('nightly'), _abi_tag_line('v0.1.0-pre.1')),
     'abi-surface', None, None, _stub_abi()),

    ("abi: a release-tag pin in a lock with no base to compare fires",
     _abi_lock(_abi_tag_package('-', 'v0.1.0-pre.1', ABI_OLD)
               + _abi_tag_package('+', 'v0.1.0-pre.2', ABI_NEW)),
     'abi-surface'),

    ("spawnproto: a rename with the same value stays quiet", """\
diff --git a/crates/grant_plan/src/spawn_protocol.rs b/crates/grant_plan/src/spawn_protocol.rs
--- a/crates/grant_plan/src/spawn_protocol.rs
+++ b/crates/grant_plan/src/spawn_protocol.rs
@@ -1,1 +1,1 @@
-pub const RUN_UNVOUCHED_SLOT: u64 = 22;
+pub const RUN_UNVOUCHED_ENDPOINT_SLOT: u64 = 22;
""", None),

    ("spawnproto: a new wire value with no removed partner fires", """\
diff --git a/crates/grant_plan/src/spawn_protocol.rs b/crates/grant_plan/src/spawn_protocol.rs
--- a/crates/grant_plan/src/spawn_protocol.rs
+++ b/crates/grant_plan/src/spawn_protocol.rs
@@ -1,1 +1,2 @@
 pub const SPAWN_DISPLAY: u64 = u64::MAX - 3;
+pub const SPAWN_NO_DISPLAY: u64 = u64::MAX - 4;
""", 'spawnproto'),

    ("dependency: a brand-new external crate fires", """\
diff --git a/entropy_backend/Cargo.toml b/entropy_backend/Cargo.toml
--- a/entropy_backend/Cargo.toml
+++ b/entropy_backend/Cargo.toml
@@ -1,3 +1,4 @@
 [dependencies]
 getrandom = "0.4"
+rustls-rustcrypto = "0.1"
""", 'dependency'),

    ("dependency: an in-tree path dependency stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+calendar = { version = "0.1.0", path = "../crates/calendar" }
""", None),

    ("dependency: an existing dep moved to a version nothing in the base uses fires", """\
diff --git a/entropy_backend/Cargo.toml b/entropy_backend/Cargo.toml
--- a/entropy_backend/Cargo.toml
+++ b/entropy_backend/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-getrandom = "0.4"
+getrandom = "0.5"
""", 'dependency', KNOWN_BASE),

    ("dependency: an existing dep at a version the base already uses stays quiet", """\
diff --git a/fuzz/Cargo.toml b/fuzz/Cargo.toml
--- a/fuzz/Cargo.toml
+++ b/fuzz/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+redox_syscall = { version = "0.9.0", default-features = false }
""", None, KNOWN_BASE),

    ("dependency: a crate the base lock holds at a compatible version stays quiet", """\
diff --git a/fuzz/Cargo.toml b/fuzz/Cargo.toml
--- a/fuzz/Cargo.toml
+++ b/fuzz/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+libc = "0.2"
""", None, KNOWN_BASE),

    ("dependency: a crate the base lock holds only at an incompatible version fires", """\
diff --git a/fuzz/Cargo.toml b/fuzz/Cargo.toml
--- a/fuzz/Cargo.toml
+++ b/fuzz/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+libc = "0.3"
""", 'dependency', KNOWN_BASE),

    ("dependency: a crate absent from every base manifest and lock fires", """\
diff --git a/fuzz/Cargo.toml b/fuzz/Cargo.toml
--- a/fuzz/Cargo.toml
+++ b/fuzz/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+brand_new = "1.0"
""", 'dependency', KNOWN_BASE),

    ("dependency: a features-only change to a known dep stays quiet", """\
diff --git a/fuzz/Cargo.toml b/fuzz/Cargo.toml
--- a/fuzz/Cargo.toml
+++ b/fuzz/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-redox_syscall = { version = "0.9.0" }
+redox_syscall = { version = "0.9.0", features = ["std"] }
""", None, KNOWN_BASE),

    ("dependency: a nifeos git dependency at a full commit stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+e1000e = { version = "0.1.0", git = "https://github.com/partsfoundry/e1000e", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
""", None),

    ("dependency: a nifeos git dependency with a .git suffix at a full commit stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+e1000e = { git = "https://github.com/partsfoundry/e1000e.git", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
""", None),

    ("dependency: a nifeos git dependency on a branch fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+e1000e = { git = "https://github.com/partsfoundry/e1000e", branch = "main" }
""", 'dependency'),

    ("dependency: a nifeos git dependency on a tag that is not a release tag fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+e1000e = { git = "https://github.com/partsfoundry/e1000e", tag = "nightly" }
""", 'dependency'),

    ("dependency: a first-party git dependency on a release tag stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+e1000e = { version = "0.1.0-pre.2", git = "https://github.com/partsfoundry/e1000e", tag = "v0.1.0-pre.2" }
""", None),

    ("dependency: a first-party git dependency on a release tag with a .git suffix stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+e1000e = { git = "https://github.com/nifeos/e1000e.git", tag = "v0.1.0-pre.2" }
""", None),

    ("dependency: a multi-crate release tag stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+e1000e = { version = "0.1.0-pre.2", git = "https://github.com/partsfoundry/e1000e", tag = "e1000e-v0.1.0-pre.2" }
""", None),

    ("dependency: a tag prefixed with another package's name fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+e1000e = { git = "https://github.com/partsfoundry/e1000e", tag = "other-v0.1.0-pre.2" }
""", 'dependency'),

    ("dependency: a first-party git dependency on a release tag in a table of its own stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,5 @@
 [dependencies]
+
+[dependencies.e1000e]
+git = "https://github.com/partsfoundry/e1000e"
+tag = "v0.1.0-pre.2"
""", None),

    ("dependency: a first-party git dependency on another organization's release tag fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+e1000e = { git = "https://github.com/example/e1000e", tag = "v0.1.0-pre.2" }
""", 'dependency'),

    ("dependency: a first-party git dependency with a release tag and a branch fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+e1000e = { git = "https://github.com/partsfoundry/e1000e", branch = "main", tag = "v0.1.0-pre.2" }
""", 'dependency'),

    ("dependency: a nifeos git dependency with no rev fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+e1000e = { version = "0.1.0", git = "https://github.com/partsfoundry/e1000e" }
""", 'dependency'),

    ("dependency: a nifeos git dependency with a short rev fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+e1000e = { git = "https://github.com/partsfoundry/e1000e", rev = "8ac75a6" }
""", 'dependency'),

    ("dependency: a nifeos git dependency with a rev and a branch fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+e1000e = { git = "https://github.com/partsfoundry/e1000e", branch = "main", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
""", 'dependency'),

    ("dependency: a git dependency on another organization at a full commit fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+thing = { git = "https://github.com/someone/thing", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
""", 'dependency'),

    ("dependency: a look-alike organization at a full commit fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+thing = { git = "https://github.com/nifeos-fork/thing", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
""", 'dependency'),

    ("dependency: a look-alike of partsfoundry at a full commit fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+thing = { git = "https://github.com/partsfoundry-fork/thing", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
""", 'dependency'),

    ("dependency: a crate still at its nifeos address at a full commit stays quiet (ruling of 2026-11-25 UTC covers both)", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+jh7110_entropy = { git = "https://github.com/nifeos/jh7110_entropy", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
""", None),

    ("dependency: a crates.io requirement for a crate on the publish allowlist stays quiet (ruling of 2026-12-07 UTC)", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-generational_table = "0.1.0"
+generational_table = "0.2.0"
""", None, KnownDeps(manifests=['[dependencies]\ngenerational_table = "0.1.0"\n'],
                      allowlist=parse_publish_allowlist('# our crates\ngenerational_table\n'))),

    ("dependency: a git source for a crate on the publish allowlist still fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+generational_table = { version = "0.2.0", git = "https://example.com/generational_table" }
""", 'dependency', KnownDeps(allowlist=parse_publish_allowlist('generational_table\n'))),

    ("dependency: a third-party crates.io requirement still fires beside the publish allowlist", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+aarch64-cpu = "9.0"
""", 'dependency', KnownDeps(allowlist=parse_publish_allowlist('generational_table\n'))),

    ("dependency: a crates.io dependency named like a first-party crate still fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [dependencies]
+e1000e = "0.1"
""", 'dependency'),

    ("dependency: a target-specific dependency section is still read", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [target.'cfg(target_arch = "aarch64")'.dependencies]
+aarch64-cpu = "9.0"
""", 'dependency'),

    ("dependency: a new external crate in a table of its own fires", """\
diff --git a/entropy_backend/Cargo.toml b/entropy_backend/Cargo.toml
--- a/entropy_backend/Cargo.toml
+++ b/entropy_backend/Cargo.toml
@@ -1,2 +1,5 @@
 [dependencies]
 getrandom = "0.4"
+
+[dependencies.brand_new]
+version = "1.0"
""", 'dependency'),

    ("dependency: a known dep moved, in a table of its own, to a version nothing in the base uses fires", """\
diff --git a/entropy_backend/Cargo.toml b/entropy_backend/Cargo.toml
--- a/entropy_backend/Cargo.toml
+++ b/entropy_backend/Cargo.toml
@@ -1,2 +1,5 @@
 [dependencies.getrandom]
-version = "0.4"
+version = "0.5"
""", 'dependency', KNOWN_BASE),

    ("dependency: a known dep's features changed in a table of its own stays quiet", """\
diff --git a/fuzz/Cargo.toml b/fuzz/Cargo.toml
--- a/fuzz/Cargo.toml
+++ b/fuzz/Cargo.toml
@@ -1,2 +1,5 @@
 [dependencies.redox_syscall]
 version = "0.9.0"
+features = ["std"]
""", None, KNOWN_BASE),

    ("dependency: an in-tree path dependency in a table of its own stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,5 @@
 [dependencies]
+
+[dependencies.calendar]
+version = "0.1.0"
+path = "../crates/calendar"
""", None),

    ("dependency: a first-party git dependency at a full commit in a table of its own stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,5 @@
 [dependencies]
+
+[dependencies.e1000e]
+git = "https://github.com/partsfoundry/e1000e"
+rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
""", None),

    ("dependency: a first-party git dependency on a branch in a table of its own fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,5 @@
 [dependencies]
+
+[dependencies.e1000e]
+git = "https://github.com/partsfoundry/e1000e"
+branch = "main"
""", 'dependency'),

    ("dependency: a dev-dependency in a target table of its own fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,5 @@
 [package]
+
+[target.'cfg(unix)'.dev-dependencies.brand_new]
+version = "1.0"
""", 'dependency'),

    ("dependency: a dependency whose features name a path is still read", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,5 @@
 [dependencies]
+pathfinder = { version = "1.0", features = ["xpath"] }
""", 'dependency'),

    ("dependency: a legacy dev_dependencies table is read", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,5 @@
 [package]
 edition = "2021"
+
+[dev_dependencies]
+brand_new = "1.0"
""", 'dependency'),

    ("dependency: an added line starting ++ inside a string does not hide the table after it", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,1 +1,10 @@
 [package]
+description = \"\"\"
+++ \"\"\"
+
+[dependencies.brand_new]
+version = "1.0"
+
+[package.metadata.z]
+y = \"\"\"
+++ \"\"\"
""", 'dependency'),

    ("dependency: a line separator inside a string does not split the line", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,1 +1,7 @@
 [package]
+description = \"\"\"a\u2028b\"\"\"
+
+[dependencies.brand_new]
+version = "1.0"
+
+[package.metadata.z]
+y = \"\"\"\u2028\"\"\"
""", 'dependency'),

    ("dependency: a manifest that stops parsing fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,4 @@
 [package.metadata]
-m = { a = 1 }
+m = { a = 1, }
+[dependencies.brand_new]
+version = "1.0"
""", 'dependency'),

    ("dependency: a legacy dev_dependencies table of its own is read", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,5 @@
 [package]
 edition = "2021"
+
+[dev_dependencies.brand_new]
+version = "1.0"
""", 'dependency'),

    ("dependency: a build-dependency in a table of its own is read", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,1 +1,3 @@
 [package]
+[build-dependencies.brand_new]
+version = "1.0"
""", 'dependency'),

    ("dependency: a workspace dependency in a table of its own is read", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,3 @@
 [workspace]
+[workspace.dependencies.brand_new]
+version = "1.0"
""", 'dependency'),

    ("dependency: a table of its own in a manifest with CRLF line ends is read", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,1 +1,3 @@
 [package]\r
+[dependencies.brand_new]\r
+version = "1.0"\r
""", 'dependency'),

    ("dependency: a manifest after a byte-order mark parses, so an edit outside its dependencies stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 \ufeff[package]
-name = "a"
+name = "b"
""", None),

    ("dependency: a manifest that did not parse and still does not fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,1 +1,3 @@
 m = { a = 1, }
+[dependencies.brand_new]
+version = "1.0"
""", 'dependency'),

    ("dependency: a dependency the base already has, as the same line with no version, stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+redox_syscall = { workspace = true }
""", None, KnownDeps(manifests=['[dependencies]\nredox_syscall = { workspace = true }\n'])),

    ("dependency: a build-dependency in a target table fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,3 @@
 [target.'cfg(target_os = "none")'.build-dependencies]
+brand_new_build = "1.0"
""", 'dependency'),

    ("dependency source: a known name and version that gains a git source fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-getrandom = "0.4"
+getrandom = { version = "0.4", git = "https://example.com/getrandom" }
""", 'dependency', KNOWN_BASE),

    ("dependency source: a known name and version moved to another registry fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-getrandom = "0.4"
+getrandom = { version = "0.4", registry = "elsewhere" }
""", 'dependency', KNOWN_BASE),

    ("dependency source: a package rename onto another crate at a known version fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-getrandom = "0.4"
+getrandom = { version = "0.4", package = "getrandom-fork" }
""", 'dependency', KNOWN_BASE),

    ("dependency source: package naming the dependency itself stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-getrandom = "0.4"
+getrandom = { version = "0.4", package = "getrandom" }
""", None, KNOWN_BASE),

    ("dependency source: a path leading outside the tree fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+outside = { path = "../../elsewhere/outside" }
""", 'dependency'),

    ("dependency source: a path inside the tree stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+inside = { path = "../crates/inside" }
""", None),

    ("dependency source: a new [patch] entry fires", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,3 @@
 [workspace]
+[patch.crates-io]
+getrandom = { path = "vendor/getrandom" }
""", 'dependency', KNOWN_BASE),

    ("dependency source: a changed [patch] entry fires", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,3 +1,3 @@
 [workspace]
 [patch.crates-io]
-getrandom = { path = "vendor/getrandom" }
+getrandom = { git = "https://example.com/getrandom" }
""", 'dependency', KNOWN_BASE),

    ("dependency source: an unchanged [patch] entry beside another edit stays quiet", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,3 +1,3 @@
-[workspace]
+[workspace]  # the root
 [patch.crates-io]
 getrandom = { path = "vendor/getrandom" }
""", None),

    ("dependency source: a new [replace] entry fires", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,3 @@
 [workspace]
+[replace]
+"getrandom:0.4.0" = { git = "https://example.com/getrandom" }
""", 'dependency', KNOWN_BASE),

    ("dependency source: a git source the base already uses, added to another crate, stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+talc = { version = "4", git = "https://example.com/talc", rev = "abc" }
""", None, KnownDeps(manifests=['[dependencies]\n'
                                'talc = { version = "4", git = "https://example.com/talc", rev = "abc" }\n'])),

    ("dependency source: a dependency that drops its git source for crates.io fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-getrandom = { version = "0.4", git = "https://example.com/getrandom", rev = "abc" }
+getrandom = "0.4"
""", 'dependency', KNOWN_BASE),

    ("dependency source: a dependency that drops its registry for crates.io fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-getrandom = { version = "0.4", registry = "private" }
+getrandom = "0.4"
""", 'dependency', KNOWN_BASE),

    ("dependency source: a dependency that drops its package rename fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-getrandom = { version = "0.4", package = "getrandom-fork" }
+getrandom = "0.4"
""", 'dependency', KNOWN_BASE),

    ("dependency source: our pinned crate moved to crates.io under a locked version fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-libc = { git = "https://github.com/partsfoundry/libc", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
+libc = "0.2"
""", 'dependency', KNOWN_BASE),

    ("dependency source: an allowlisted crate leaving our git for crates.io stays quiet (ruling of 2026-12-07 UTC)", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-generational_table = { git = "https://github.com/partsfoundry/generational_table", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
+generational_table = "0.2.0"
""", None, KnownDeps(manifests=['[dependencies]\ngenerational_table = "0.2.0"\n'], locks=['[[package]]\nname = "generational_table"\nversion = "0.2.0"\n'],
                      allowlist=parse_publish_allowlist('generational_table\n'))),

    ("dependency source: an allowlisted crate at its nifeos git address leaving for crates.io stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-generational_table = { git = "https://github.com/nifeos/generational_table.git", branch = "main" }
+generational_table = { version = "0.2.0", features = ["std"] }
""", None, KnownDeps(manifests=['[dependencies]\ngenerational_table = "0.2.0"\n'], locks=['[[package]]\nname = "generational_table"\nversion = "0.2.0"\n'],
                      allowlist=parse_publish_allowlist('generational_table\n'))),

    ("dependency source: a third-party crate leaving our git for crates.io still fires beside an allowlist", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-libc = { git = "https://github.com/partsfoundry/libc", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
+libc = "0.2"
""", 'dependency', KnownDeps(manifests=['[dependencies]\nlibc = "0.2"\n'], allowlist=parse_publish_allowlist('generational_table\n'))),

    ("dependency source: an allowlisted crate leaving a foreign git for crates.io still fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-generational_table = { git = "https://example.com/generational_table", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
+generational_table = "0.2.0"
""", 'dependency', KnownDeps(manifests=['[dependencies]\ngenerational_table = "0.2.0"\n'], allowlist=parse_publish_allowlist('generational_table\n'))),

    ("dependency source: an allowlisted crate leaving a nifeos-fork look-alike git for crates.io still fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-generational_table = { git = "https://github.com/nifeos-fork/generational_table", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
+generational_table = "0.2.0"
""", 'dependency', KnownDeps(manifests=['[dependencies]\ngenerational_table = "0.2.0"\n'], allowlist=parse_publish_allowlist('generational_table\n'))),

    ("dependency source: an allowlisted crate moving from our git onto a foreign git still fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-generational_table = { git = "https://github.com/partsfoundry/generational_table", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
+generational_table = { git = "https://example.com/generational_table", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
""", 'dependency', KnownDeps(allowlist=parse_publish_allowlist('generational_table\n'))),

    ("dependency source: an allowlisted crate moving from our git onto a path outside the tree still fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-generational_table = { git = "https://github.com/partsfoundry/generational_table", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
+generational_table = { path = "../../elsewhere/generational_table" }
""", 'dependency', KnownDeps(allowlist=parse_publish_allowlist('generational_table\n'))),

    ("dependency source: an allowlisted crate moving from our git onto another registry still fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-generational_table = { git = "https://github.com/partsfoundry/generational_table", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
+generational_table = { version = "0.2.0", registry = "other" }
""", 'dependency', KnownDeps(manifests=['[dependencies]\ngenerational_table = "0.2.0"\n'], allowlist=parse_publish_allowlist('generational_table\n'))),

    ("dependency source: an allowlisted crate moving from our git onto a renamed crates.io package still fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-generational_table = { git = "https://github.com/partsfoundry/generational_table", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
+generational_table = { version = "0.2.0", package = "something_else" }
""", 'dependency', KnownDeps(manifests=['[dependencies]\ngenerational_table = { version = "0.2.0", package = "something_else" }\n'], allowlist=parse_publish_allowlist('generational_table\n'))),

    ("dependency source: a lock whose allowlisted package leaves our git for crates.io stays quiet", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = "generational_table"
 version = "0.2.0"
-source = "git+https://github.com/partsfoundry/generational_table?rev=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
+source = "registry+https://github.com/rust-lang/crates.io-index"
""", None, KnownDeps(allowlist=parse_publish_allowlist('generational_table\n'))),

    ("dependency source: a lock whose allowlisted package leaves a foreign git for crates.io still fires", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = "generational_table"
 version = "0.2.0"
-source = "git+https://example.com/generational_table?rev=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
+source = "registry+https://github.com/rust-lang/crates.io-index"
""", 'dependency', KnownDeps(allowlist=parse_publish_allowlist('generational_table\n'))),

    ("dependency source: a lock whose third-party package leaves our git for crates.io still fires beside an allowlist", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = "bar"
 version = "0.1.0"
-source = "git+https://github.com/partsfoundry/bar?rev=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
+source = "registry+https://github.com/rust-lang/crates.io-index"
""", 'dependency', KnownDeps(allowlist=parse_publish_allowlist('generational_table\n'))),

    ("dependency source: an in-tree path dependency moved to crates.io under a locked version fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-libc = { path = "../crates/libc" }
+libc = "0.2"
""", 'dependency', KNOWN_BASE),

    ("dependency source: a dependency removed outright stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,1 @@
 [dependencies]
-getrandom = { version = "0.4", git = "https://example.com/getrandom", rev = "abc" }
""", None),

    ("dependency source: our pinned crate moved to another full commit stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-x = { git = "https://github.com/partsfoundry/x", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
+x = { git = "https://github.com/partsfoundry/x", rev = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb" }
""", None),

    ("dependency source: a known crate moved from crates.io onto our pinned repository stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-getrandom = "0.4"
+getrandom = { git = "https://github.com/partsfoundry/getrandom", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
""", None, KNOWN_BASE),

    ("dependency source: a known crate moved from crates.io to an in-tree path stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-getrandom = "0.4"
+getrandom = { path = "../vendor/getrandom" }
""", None, KNOWN_BASE),

    ("dependency source: a third-party git dependency moved to another rev fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-talc = { version = "4", git = "https://example.com/talc", rev = "abc" }
+talc = { version = "4", git = "https://example.com/talc", rev = "def" }
""", 'dependency', KnownDeps(manifests=['[dependencies]\n'
                                'talc = { version = "4", git = "https://example.com/talc", rev = "abc" }\n'])),

    ("dependency source: a path given with a backslash fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+x = { path = "..\\\\..\\\\x" }
""", 'dependency'),

    ("dependency source: a removed [patch] entry fires", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,3 +1,1 @@
 [workspace]
-[patch.crates-io]
-talc = { path = "vendor/talc" }
""", 'dependency'),

    ("dependency source: a [patch] entry with its keys reordered stays quiet", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,3 +1,3 @@
 [workspace]
 [patch.crates-io]
-talc = { git = "https://example.com/talc", rev = "abc" }
+talc = { rev = "abc", git = "https://example.com/talc" }
""", None),

    ("dependency source: a cargo configuration that adds a source replacement fires", """\
diff --git a/.cargo/config.toml b/.cargo/config.toml
--- a/.cargo/config.toml
+++ b/.cargo/config.toml
@@ -1,2 +1,4 @@
 [build]
 target = "x86_64-unknown-none"
+[source.crates-io]
+replace-with = "mirror"
""", 'dependency'),

    ("dependency source: a cargo configuration change outside its source keys stays quiet", """\
diff --git a/.cargo/config.toml b/.cargo/config.toml
--- a/.cargo/config.toml
+++ b/.cargo/config.toml
@@ -1,2 +1,2 @@
 [build]
-target = "x86_64-unknown-none"
+target = "aarch64-unknown-none"
""", None),

    ("dependency source: a crate moved from an in-tree path onto our pin stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-x = { path = "../crates/x" }
+x = { git = "https://github.com/partsfoundry/x", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
""", None),

    ("dependency source: a crate moved from our pin to an in-tree path stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-x = { git = "https://github.com/partsfoundry/x", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
+x = { path = "../crates/x" }
""", None),

    ("dependency source: our pin beside a registry fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-x = { git = "https://github.com/partsfoundry/x", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
+x = { git = "https://github.com/partsfoundry/x", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", registry = "y" }
""", 'dependency'),

    ("dependency source: a dependency moved from the workspace entry to crates.io fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-getrandom = { workspace = true }
+getrandom = "0.4"
""", 'dependency', KNOWN_BASE),

    ("dependency source: a new manifest repeating the tree-wide in-tree patch stays quiet", """\
diff --git a/tools/b/Cargo.toml b/tools/b/Cargo.toml
--- /dev/null
+++ b/tools/b/Cargo.toml
@@ -0,0 +1,2 @@
+[patch.crates-io]
+talc = { path = "../../vendor/talc" }
""", None, KnownDeps(manifests=[('tools/a/Cargo.toml', '[patch.crates-io]\ntalc = { path = "../../vendor/talc" }\n')])),

    ("dependency source: a new manifest patching to another in-tree copy fires", """\
diff --git a/tools/b/Cargo.toml b/tools/b/Cargo.toml
--- /dev/null
+++ b/tools/b/Cargo.toml
@@ -0,0 +1,2 @@
+[patch.crates-io]
+talc = { path = "../../vendor/talc-other" }
""", 'dependency', KnownDeps(manifests=[('tools/a/Cargo.toml', '[patch.crates-io]\ntalc = { path = "../../vendor/talc" }\n')])),

    ("dependency source: a cargo configuration that includes another file fires", """\
diff --git a/.cargo/config.toml b/.cargo/config.toml
--- a/.cargo/config.toml
+++ b/.cargo/config.toml
@@ -1,1 +1,2 @@
+include = ["more.toml"]
 [build]
""", 'dependency'),

    ("dependency source: a file renamed onto a cargo configuration is read from empty", """\
diff --git a/notes/sample.toml b/.cargo/config.toml
similarity index 80%
rename from notes/sample.toml
rename to .cargo/config.toml
--- a/notes/sample.toml
+++ b/.cargo/config.toml
@@ -1,2 +1,3 @@
+# the build's mirror
 [source.crates-io]
 replace-with = "mirror"
""", 'dependency'),

    ("dependency source: a crate moved from an in-tree path onto the workspace entry fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-libc = { path = "../crates/libc" }
+libc = { workspace = true }
""", 'dependency', KNOWN_BASE),

    ("dependency source: a crate leaving an in-tree path for crates.io fires though another table keeps the path", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,4 @@
 [dependencies]
-libc = { path = "../crates/libc" }
+libc = "0.2"
+[dev-dependencies]
+libc = { path = "../crates/libc" }
""", 'dependency', KNOWN_BASE),

    ("dependency source: an in-tree path under a package rename stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+foo = { path = "../crates/foo-rs", package = "foo-rs" }
""", None),

    ("dependency source: a path through an in-tree symbolic link to outside the tree fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+foo = { path = "../vendor/foo" }
""", 'dependency', KnownDeps(links={'vendor': '../../elsewhere'})),

    ("dependency source: a path whose `..` follows a symbolic link out of the tree fires", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+foo = { path = "crates/up/../foo" }
""", 'dependency', KnownDeps(links={'crates/up': '..'})),

    ("dependency source: a path through a symbolic link the same diff adds fires", """\
diff --git a/vendor b/vendor
new file mode 120000
--- /dev/null
+++ b/vendor
@@ -0,0 +1 @@
+/opt/vendor
\\ No newline at end of file
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+foo = { path = "../vendor/foo" }
""", 'dependency'),

    ("dependency source: a symbolic link retargeted outside the tree fires", """\
diff --git a/crates/foo b/crates/foo
index 1111111..2222222 120000
--- a/crates/foo
+++ b/crates/foo
@@ -1 +1 @@
-../vendor/foo
\\ No newline at end of file
+../../foo
\\ No newline at end of file
""", 'dependency'),

    ("dependency source: a symbolic link added in a loop fires", """\
diff --git a/a b/a
new file mode 120000
--- /dev/null
+++ b/a
@@ -0,0 +1 @@
+b
\\ No newline at end of file
""", 'dependency', KnownDeps(links={'b': 'a'})),

    ("dependency source: a symbolic link added inside the tree stays quiet", """\
diff --git a/.claude/skills/lanes b/.claude/skills/lanes
new file mode 120000
--- /dev/null
+++ b/.claude/skills/lanes
@@ -0,0 +1 @@
+../../notes/skills/lanes
\\ No newline at end of file
""", None),

    ("dependency source: a path through a symbolic link inside the tree stays quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+foo = { path = "../vendor/foo" }
""", None, KnownDeps(links={'vendor': 'third_party/vendor'})),

    ("dependency source: a lock whose third-party git commit moves fires", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = "foo"
 version = "0.1.0"
-source = "git+https://github.com/example/foo?rev=main#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
+source = "git+https://github.com/example/foo?rev=main#bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
""", 'dependency'),

    ("dependency source: a lock that gains a package from git fires", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,3 +1,8 @@
 [[package]]
 name = "kernel"
 version = "0.1.0"
+
+[[package]]
+name = "foo"
+version = "0.1.0"
+source = "git+https://github.com/example/foo?rev=main#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
""", 'dependency'),

    ("dependency source: a lock whose package leaves crates.io for another registry fires", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = "libc"
 version = "0.2.150"
-source = "registry+https://github.com/rust-lang/crates.io-index"
+source = "registry+https://example.com/index"
""", 'dependency'),

    ("dependency source: a lock whose package leaves our pin for crates.io fires", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = "bar"
 version = "0.1.0"
-source = "git+https://github.com/partsfoundry/bar?rev=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
+source = "registry+https://github.com/rust-lang/crates.io-index"
""", 'dependency'),

    ("dependency source: a lock whose own pinned crate moves to another commit stays quiet", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = "bar"
 version = "0.1.0"
-source = "git+https://github.com/partsfoundry/bar?rev=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
+source = "git+https://github.com/partsfoundry/bar?rev=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb#bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
""", None),

    ("dependency source: a lock that gains a crates.io package or version stays quiet", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,9 @@
 [[package]]
 name = "libc"
-version = "0.2.150"
+version = "0.2.151"
 source = "registry+https://github.com/rust-lang/crates.io-index"
+
+[[package]]
+name = "serde"
+version = "1.0.0"
+source = "sparse+https://index.crates.io/"
""", None),

    ("dependency source: a new lock with a git source a base lock records stays quiet", """\
diff --git a/tools/a/Cargo.lock b/tools/a/Cargo.lock
new file mode 100644
--- /dev/null
+++ b/tools/a/Cargo.lock
@@ -0,0 +1,4 @@
+[[package]]
+name = "foo"
+version = "0.1.0"
+source = "git+https://github.com/example/foo?rev=main#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
""", None, KnownDeps(locks=['[[package]]\nname = "foo"\nversion = "0.1.0"\nsource = "git+https://github.com/example/foo?rev=main#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"\n'])),

    ("dependency source: a lock whose git package moves into the tree stays quiet", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,3 @@
 [[package]]
 name = "foo"
 version = "0.1.0"
-source = "git+https://github.com/example/foo?rev=main#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
""", None),

    ("dependency source: a symbolic link added under a manifest's name fires", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
new file mode 120000
--- /dev/null
+++ b/kernel/Cargo.toml
@@ -0,0 +1 @@
+../notes/manifest.txt
\\ No newline at end of file
""", 'dependency'),

    ("dependency source: a symbolic link moved by a pure rename to lead outside fires", """\
diff --git a/a/up b/up
similarity index 100%
rename from a/up
rename to up
""", 'dependency', KnownDeps(links={'a/up': '..'})),

    ("dependency source: an unchanged link brought outside by a link it passes through fires", """\
diff --git a/x/m b/x/m
index 1111111..2222222 120000
--- a/x/m
+++ b/x/m
@@ -1 +1 @@
-../y/z/w
\\ No newline at end of file
+../y
\\ No newline at end of file
""", 'dependency', KnownDeps(links={'x/m': '../y/z/w', 'l': 'x/m/../../../crates'})),

    ("dependency source: a path into git's own store fires", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+foo = { path = ".git/foo" }
""", 'dependency'),

    ("dependency source: #3948 and #4090's shape, a lock whose locked commit is not its rev, fires", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = "bar"
 version = "0.1.0"
-source = "git+https://github.com/partsfoundry/bar?rev=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
+source = "git+https://github.com/partsfoundry/bar?rev=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa#bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
""", 'dependency'),

    ("dependency source: a lock source written as a literal string fires", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = "libc"
 version = "0.2.150"
-source = "registry+https://github.com/rust-lang/crates.io-index"
+source = 'registry+https://example.com/index' # moved
""", 'dependency'),

    ("dependency source: a lock that does not parse fires", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,3 +1,3 @@
 [[package]]
 name = "libc"
-version = "0.2.150"
+version = "0.2.150
""", 'dependency'),

    ("dependency source: a file renamed whole onto a lock fires", """\
diff --git a/notes/l.txt b/tools/a/Cargo.lock
similarity index 100%
rename from notes/l.txt
rename to tools/a/Cargo.lock
""", 'dependency'),

    ("dependency source: a file renamed onto a lock with a line changed is read from empty", """\
diff --git a/notes/l.txt b/tools/a/Cargo.lock
similarity index 80%
rename from notes/l.txt
rename to tools/a/Cargo.lock
--- a/notes/l.txt
+++ b/tools/a/Cargo.lock
@@ -1,4 +1,5 @@
+# kept
 [[package]]
 name = "libc"
 version = "0.2.150"
 source = "registry+https://example.com/index"
""", 'dependency'),

    ("dependency source: a lock renamed away whole fires", """\
diff --git a/Cargo.lock b/Cargo.lock.bak
similarity index 100%
rename from Cargo.lock
rename to Cargo.lock.bak
""", 'dependency'),

    ("dependency source: a lock moved whole to another directory stays quiet", """\
diff --git a/a/Cargo.lock b/b/Cargo.lock
similarity index 100%
rename from a/Cargo.lock
rename to b/Cargo.lock
""", None),

    ("dependency source: a link already outside the tree retargeted elsewhere outside fires", """\
diff --git a/vendor b/vendor
index 1111111..2222222 120000
--- a/vendor
+++ b/vendor
@@ -1 +1 @@
-../a
\\ No newline at end of file
+/opt/other
\\ No newline at end of file
""", 'dependency', KnownDeps(links={'vendor': '../a'})),

    ("dependency source: an unchanged link already outside the tree stays quiet", """\
diff --git a/README.md b/README.md
--- a/README.md
+++ b/README.md
@@ -1 +1 @@
-old
+new
""", None, KnownDeps(links={'vendor': '../a'})),

    ("dependency source: a base lock with an unquoted name does not crash the run", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+libc = "0.2"
""", 'dependency', KnownDeps(locks=['[[package]]\nname = broken\nversion = "1"\n'])),

    ("dependency source: a lock removed that held a third-party git source fires", """\
diff --git a/Cargo.lock b/Cargo.lock
deleted file mode 100644
--- a/Cargo.lock
+++ /dev/null
@@ -1,4 +0,0 @@
-[[package]]
-name = "foo"
-version = "0.1.0"
-source = "git+https://github.com/example/foo?rev=main#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
""", 'dependency'),

    ("dependency source: a lock removed that held only crates.io and our pins stays quiet", """\
diff --git a/tools/a/Cargo.lock b/tools/a/Cargo.lock
deleted file mode 100644
--- a/tools/a/Cargo.lock
+++ /dev/null
@@ -1,8 +0,0 @@
-[[package]]
-name = "libc"
-version = "0.2.150"
-source = "registry+https://github.com/rust-lang/crates.io-index"
-[[package]]
-name = "bar"
-version = "0.1.0"
-source = "git+https://github.com/partsfoundry/bar?rev=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
""", None),

    ("dependency source: a manifest and Cargo.lock moving a first-party release-tag pin to a newer release tag stay quiet", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-e1000e = { version = "0.1.0-pre.1", git = "https://github.com/partsfoundry/e1000e", tag = "v0.1.0-pre.1" }
+e1000e = { version = "0.1.0-pre.1", git = "https://github.com/partsfoundry/e1000e", tag = "v0.1.0-pre.2" }
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = "e1000e"
 version = "0.1.0-pre.1"
-source = "git+https://github.com/partsfoundry/e1000e?tag=v0.1.0-pre.1#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
+source = "git+https://github.com/partsfoundry/e1000e?tag=v0.1.0-pre.2#bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
""", None),

    ("dependency source: a lock whose own release-tag pin moves to a newer tag stays quiet", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = "bar"
 version = "0.1.0"
-source = "git+https://github.com/partsfoundry/bar?tag=v0.1.0-pre.1#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
+source = "git+https://github.com/partsfoundry/bar?tag=v0.1.0-pre.2#bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
""", None),

    ("dependency source: a lock moving from our release-tag pin to a branch fires", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = "bar"
 version = "0.1.0"
-source = "git+https://github.com/partsfoundry/bar?tag=v0.1.0-pre.1#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
+source = "git+https://github.com/partsfoundry/bar?branch=main#bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
""", 'dependency'),

    ("dependency source: a lock moving from our release-tag pin to a short rev fires", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = "bar"
 version = "0.1.0"
-source = "git+https://github.com/partsfoundry/bar?tag=v0.1.0-pre.1#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
+source = "git+https://github.com/partsfoundry/bar?rev=bbbbbbbb#bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
""", 'dependency'),

    ("dependency source: a lock moving from our release-tag pin to a foreign repository's release tag fires", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = "bar"
 version = "0.1.0"
-source = "git+https://github.com/partsfoundry/bar?tag=v0.1.0-pre.1#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
+source = "git+https://github.com/example/bar?tag=v0.1.0#bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
""", 'dependency'),

    ("dependency source: a lock whose release-tag pin changes its commit under the same tag fires", """\
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = "bar"
 version = "0.1.0"
-source = "git+https://github.com/partsfoundry/bar?tag=v0.1.0-pre.1#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
+source = "git+https://github.com/partsfoundry/bar?tag=v0.1.0-pre.1#bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
""", 'dependency'),

    ("dependency source: a deleted lock that held a release-tag pin fires", """\
diff --git a/Cargo.lock b/Cargo.lock
deleted file mode 100644
--- a/Cargo.lock
+++ /dev/null
@@ -1,4 +0,0 @@
-[[package]]
-name = "e1000e"
-version = "0.1.0-pre.1"
-source = "git+https://github.com/partsfoundry/e1000e?tag=v0.1.0-pre.1#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
""", 'dependency'),

    ("dependency source: a moho_abi release-tag move with the lock deleted fires", """\
diff --git a/c_library/Cargo.toml b/c_library/Cargo.toml
--- a/c_library/Cargo.toml
+++ b/c_library/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-moho_abi = { git = "https://github.com/nifeos/moho_abi", tag = "v0.1.0-pre.1" }
+moho_abi = { git = "https://github.com/nifeos/moho_abi", tag = "v0.1.0-pre.2" }
diff --git a/Cargo.lock b/Cargo.lock
deleted file mode 100644
--- a/Cargo.lock
+++ /dev/null
@@ -1,4 +0,0 @@
-[[package]]
-name = "moho_abi"
-version = "0.1.0"
-source = "git+https://github.com/nifeos/moho_abi?tag=v0.1.0-pre.1#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
""", 'dependency'),

    ("dependency source: a path into a submodule fires", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+foo = { path = "vendor/upstream/foo" }
""", 'dependency', KnownDeps(links={'vendor/upstream': GITLINK})),

    ("dependency source: a path into a submodule the same diff adds fires", """\
diff --git a/vendor/upstream b/vendor/upstream
new file mode 160000
index 0000000..1111111
--- /dev/null
+++ b/vendor/upstream
@@ -0,0 +1 @@
+Subproject commit 1111111111111111111111111111111111111111
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+foo = { path = "vendor/upstream/foo" }
""", 'dependency'),

    ("dependency source: a submodule added fires", """\
diff --git a/vendor/upstream b/vendor/upstream
new file mode 160000
index 0000000..1111111
--- /dev/null
+++ b/vendor/upstream
@@ -0,0 +1 @@
+Subproject commit 1111111111111111111111111111111111111111
""", 'dependency'),

    ("dependency source: a path to a directory git tracks nothing in fires", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+foo = { path = "target/foo" }
""", 'dependency', KnownDeps(paths=['Cargo.toml', 'crates/foo/Cargo.toml', 'crates/foo/src/lib.rs'])),

    ("dependency source: a path to a crate git tracks stays quiet", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+foo = { path = "crates/foo" }
""", None, KnownDeps(paths=['Cargo.toml', 'crates/foo/Cargo.toml', 'crates/foo/src/lib.rs'])),

    ("dependency source: a path to a crate the same diff adds stays quiet", """\
diff --git a/crates/bar/Cargo.toml b/crates/bar/Cargo.toml
new file mode 100644
--- /dev/null
+++ b/crates/bar/Cargo.toml
@@ -0,0 +1,2 @@
+[package]
+name = "bar"
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+bar = { path = "crates/bar" }
""", None, KnownDeps(paths=['Cargo.toml'])),

    ("dependency source: a path to a crate the same diff deletes fires", """\
diff --git a/crates/bar/Cargo.toml b/crates/bar/Cargo.toml
deleted file mode 100644
--- a/crates/bar/Cargo.toml
+++ /dev/null
@@ -1,2 +0,0 @@
-[package]
-name = "bar"
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+bar = { path = "crates/bar" }
""", 'dependency', KnownDeps(paths=['Cargo.toml', 'crates/bar/Cargo.toml'])),

    ("dependency source: a manifest whose path git quotes is read", """\
diff --git "a/odd\\"name/Cargo.toml" "b/odd\\"name/Cargo.toml"
--- "a/odd\\"name/Cargo.toml"
+++ "b/odd\\"name/Cargo.toml"
@@ -1,1 +1,2 @@
 [dependencies]
+foo = { git = "https://example.com/foo" }
""", 'dependency'),

    ("dependency source: a manifest whose path git writes in octal is read", """\
diff --git "a/caf\\303\\251/Cargo.toml" "b/caf\\303\\251/Cargo.toml"
--- "a/caf\\303\\251/Cargo.toml"
+++ "b/caf\\303\\251/Cargo.toml"
@@ -1,1 +1,2 @@
 [dependencies]
+foo = { git = "https://example.com/foo" }
""", 'dependency'),

    ("dependency source: a link whose path git quotes is read", """\
diff --git "a/tab\\there" "b/tab\\there"
new file mode 120000
--- /dev/null
+++ "b/tab\\there"
@@ -0,0 +1 @@
+../../outside
\\ No newline at end of file
""", 'dependency'),

    ("dependency source: a file renamed to a quoted name onto a lock fires", """\
diff --git a/notes/l.txt "b/q\\"/Cargo.lock"
similarity index 100%
rename from notes/l.txt
rename to "q\\"/Cargo.lock"
""", 'dependency'),

    ("dependency source: a submodule moved to another commit under an unchanged manifest fires", """\
diff --git a/vendor/upstream b/vendor/upstream
index 1111111..2222222 160000
--- a/vendor/upstream
+++ b/vendor/upstream
@@ -1 +1 @@
-Subproject commit 1111111111111111111111111111111111111111
+Subproject commit 2222222222222222222222222222222222222222
""", 'dependency', KnownDeps(links={'vendor/upstream': GITLINK})),

    ("dependency source: a path to a directory holding only a placeholder fires", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+foo = { path = "gen/foo" }
""", 'dependency', KnownDeps(paths=['Cargo.toml', 'gen/foo/.gitkeep'])),

    ("dependency source: a link retargeted to a path git tracks nothing at fires", """\
diff --git a/crates/foo b/crates/foo
index 1111111..2222222 120000
--- a/crates/foo
+++ b/crates/foo
@@ -1 +1 @@
-../real/foo
\\ No newline at end of file
+../target/foo
\\ No newline at end of file
""", 'dependency', KnownDeps(links={'crates/foo': '../real/foo'},
                            paths=['Cargo.toml', 'crates/foo', 'real/foo/Cargo.toml'])),

    ("dependency source: a link retargeted to another tracked crate stays quiet", """\
diff --git a/crates/foo b/crates/foo
index 1111111..2222222 120000
--- a/crates/foo
+++ b/crates/foo
@@ -1 +1 @@
-../real/foo
\\ No newline at end of file
+../real/bar
\\ No newline at end of file
""", None, KnownDeps(links={'crates/foo': '../real/foo'},
                     paths=['Cargo.toml', 'crates/foo', 'real/foo/Cargo.toml',
                            'real/bar/Cargo.toml'])),

    ("dependency source: a file copied keeps its source tracked", """\
diff --git a/crates/foo/Cargo.toml b/crates/bar/Cargo.toml
similarity index 100%
copy from crates/foo/Cargo.toml
copy to crates/bar/Cargo.toml
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+foo = { path = "crates/foo" }
""", None, KnownDeps(paths=['Cargo.toml', 'crates/foo/Cargo.toml'])),

    ("dependency source: a path to the crate at the repository root stays quiet", """\
diff --git a/tools/x/Cargo.toml b/tools/x/Cargo.toml
--- a/tools/x/Cargo.toml
+++ b/tools/x/Cargo.toml
@@ -1,1 +1,3 @@
 [dependencies]
+r = { path = "../.." }
+s = { path = "../../" }
""", None, KnownDeps(paths=['Cargo.toml', 'tools/x/Cargo.toml'])),

    ("dependency source: a lock copied elsewhere stays quiet", """\
diff --git a/Cargo.lock b/Cargo.lock.bak
similarity index 100%
copy from Cargo.lock
copy to Cargo.lock.bak
""", None, KnownDeps(locks=['[[package]]\nname = "evil"\nversion = "0.1.0"\nsource = "git+https://example.com/evil#' + 'e' * 40 + '"\n'],
                     paths=['Cargo.lock'])),

    ("dependency source: a lock renamed with edits onto a cargo configuration fires", """\
diff --git a/fuzz/Cargo.lock b/.cargo/config.toml
similarity index 80%
rename from fuzz/Cargo.lock
rename to .cargo/config.toml
--- a/fuzz/Cargo.lock
+++ b/.cargo/config.toml
@@ -1,3 +1,7 @@
 [[package]]
 name = "bar"
 version = "0.1.0"
+[source.crates-io]
+replace-with = "evil"
+[source.evil]
+registry = "https://example.com/index"
""", 'dependency', KnownDeps(locks=['[[package]]\nname = "bar"\nversion = "0.1.0"\n'])),

    ("dependency source: a lock renamed with edits onto a manifest fires", """\
diff --git a/fuzz/Cargo.lock b/sub/Cargo.toml
similarity index 80%
rename from fuzz/Cargo.lock
rename to sub/Cargo.toml
--- a/fuzz/Cargo.lock
+++ b/sub/Cargo.toml
@@ -1,3 +1,5 @@
 [[package]]
 name = "bar"
 version = "0.1.0"
+[dependencies]
+evil = { git = "https://example.com/evil" }
""", 'dependency', KnownDeps(locks=['[[package]]\nname = "bar"\nversion = "0.1.0"\n'])),

    ("dependency source: a cargo configuration renamed whole away fires", """\
diff --git a/.cargo/config.toml b/.cargo/config.toml.bak
similarity index 100%
rename from .cargo/config.toml
rename to .cargo/config.toml.bak
""", 'dependency'),

    ("dependency source: a cargo configuration renamed with edits to another name fires", """\
diff --git a/.cargo/config.toml b/notes.txt
similarity index 90%
rename from .cargo/config.toml
rename to notes.txt
--- a/.cargo/config.toml
+++ b/notes.txt
@@ -1,4 +1,5 @@
 [source.crates-io]
 replace-with = "vetted"
 [source.vetted]
 registry = "https://example.com/index"
+kept for reference
""", 'dependency'),

    ("dependency source: a cargo configuration renamed with edits onto a lock fires", """\
diff --git a/.cargo/config.toml b/x/Cargo.lock
similarity index 90%
rename from .cargo/config.toml
rename to x/Cargo.lock
--- a/.cargo/config.toml
+++ b/x/Cargo.lock
@@ -1,4 +1,5 @@
 [source.crates-io]
 replace-with = "vetted"
 [source.vetted]
 registry = "https://example.com/index"
+version = 4
""", 'dependency'),

    ("dependency source: a manifest renamed whole away stays quiet, as a deleted one does", """\
diff --git a/t/Cargo.toml b/t/Cargo.toml.tmpl
similarity index 100%
rename from t/Cargo.toml
rename to t/Cargo.toml.tmpl
""", None, KnownDeps(manifests=[('t/Cargo.toml', '[dependencies]\nfoo = "1"\n')])),

    ("dependency source: a file renamed between two names cargo does not read stays quiet", """\
diff --git a/notes/a.txt b/notes/b.txt
similarity index 100%
rename from notes/a.txt
rename to notes/b.txt
""", None),

    ("dependency source: a manifest deleted that held a patch fires", """\
diff --git a/Cargo.toml b/Cargo.toml
deleted file mode 100644
--- a/Cargo.toml
+++ /dev/null
@@ -1,2 +0,0 @@
-[patch.crates-io]
-foo = { git = "https://example.com/vetted" }
""", 'dependency'),

    ("dependency source: a manifest deleted that held a replace fires", """\
diff --git a/Cargo.toml b/Cargo.toml
deleted file mode 100644
--- a/Cargo.toml
+++ /dev/null
@@ -1,2 +0,0 @@
-[replace]
-"foo:0.1.0" = { git = "https://example.com/vetted" }
""", 'dependency'),

    ("dependency source: a manifest deleted with no patch stays quiet", """\
diff --git a/t/Cargo.toml b/t/Cargo.toml
deleted file mode 100644
--- a/t/Cargo.toml
+++ /dev/null
@@ -1,2 +0,0 @@
-[dependencies]
-foo = "1"
""", None),

    ("dependency source: a manifest that held a patch renamed with edits away fires", """\
diff --git a/Cargo.toml b/notes.txt
similarity index 90%
rename from Cargo.toml
rename to notes.txt
--- a/Cargo.toml
+++ b/notes.txt
@@ -1,2 +1,3 @@
 [patch.crates-io]
 foo = { git = "https://example.com/vetted" }
+kept
""", 'dependency'),

    ("dependency source: a manifest that held a patch renamed whole away fires", """\
diff --git a/Cargo.toml b/Cargo.toml.bak
similarity index 100%
rename from Cargo.toml
rename to Cargo.toml.bak
""", 'dependency', KnownDeps(manifests=[('Cargo.toml', '[patch.crates-io]\nfoo = { git = "https://example.com/vetted" }\n')])),

    ("dependency source: a manifest that held a patch copied stays quiet", """\
diff --git a/Cargo.toml b/Cargo.toml.bak
similarity index 100%
copy from Cargo.toml
copy to Cargo.toml.bak
""", None, KnownDeps(manifests=[('Cargo.toml', '[patch.crates-io]\nfoo = { git = "https://example.com/vetted" }\n')])),

    ("dependency source: a path through a link to a file and .. fires", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+b = { path = "L/../b" }
""", 'dependency', KnownDeps(links={'L': 'other/f', 'D': 'other/dir'},
                     paths=['Cargo.toml', 'L', 'D', 'other/f', 'other/dir/x', 'other/b/Cargo.toml',
                            'b/Cargo.toml'])),

    ("dependency source: a path through a file and .. fires", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+b = { path = "other/f/../b" }
""", 'dependency', KnownDeps(links={'L': 'other/f', 'D': 'other/dir'},
                     paths=['Cargo.toml', 'L', 'D', 'other/f', 'other/dir/x', 'other/b/Cargo.toml',
                            'b/Cargo.toml'])),

    ("dependency source: a path through a link and .. that cargo reads at an untracked crate fires", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+b = { path = "D/../b" }
""", 'dependency', KnownDeps(links={'L': 'other/f', 'D': 'other/dir'},
                     paths=['Cargo.toml', 'L', 'D', 'other/f', 'other/dir/x', 'other/b/Cargo.toml',])),

    ("dependency source: a path through a link and .. in the tree both ways stays quiet", """\
diff --git a/Cargo.toml b/Cargo.toml
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -1,1 +1,2 @@
 [dependencies]
+b = { path = "D/../b" }
""", None, KnownDeps(links={'L': 'other/f', 'D': 'other/dir'},
                     paths=['Cargo.toml', 'L', 'D', 'other/f', 'other/dir/x', 'other/b/Cargo.toml',
                            'b/Cargo.toml'])),

    ("dependency source: a manifest that does not parse deleted fires", """\
diff --git a/Cargo.toml b/Cargo.toml
deleted file mode 100644
--- a/Cargo.toml
+++ /dev/null
@@ -1,3 +0,0 @@
-[patch.crates-io]
-foo = { git = "https://example.com/vetted",
-  rev = "abc }
""", 'dependency'),

    ("dependency source: a manifest renamed whole away with no base tree to read it from fires", """\
diff --git a/t/Cargo.toml b/t/Cargo.toml.tmpl
similarity index 100%
rename from t/Cargo.toml
rename to t/Cargo.toml.tmpl
""", 'dependency'),

    ("format-crate: a MAGIC constant change in a classified crate fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,2 @@
 //! magic   "CRKR0002"   (8 bytes)
-pub const MAGIC: [u8; 8] = *b"CRKR0002";
+pub const MAGIC: [u8; 8] = *b"CRKR0003";
""", 'format-crate'),

    ("format-crate: a layout doc-comment edit (a range) beside a code change fires, const untouched",
     """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,4 @@
 //! # The layout
-//! blocks 0..DIR_BLOCKS   the superblock and directory
+//! blocks 0..DIR_BLOCKS+1 the superblock and directory
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-fn directory_end() -> u64 { DIR_BLOCKS }
+fn directory_end() -> u64 { DIR_BLOCKS + 1 }
""", 'format-crate'),

    ("format-crate: the same layout comment edit with no code moved stays quiet (#2612's class)",
     """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,4 @@
 //! # The layout
-//! blocks 0..DIR_BLOCKS   the superblock and directory
+//! blocks 0..DIR_BLOCKS+1 the superblock and directory
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
 fn directory_end() -> u64 { DIR_BLOCKS }
""", None),

    ("format-crate: #1402's shape, a layout table row changed beside the code that reads it, fires", """\
diff --git a/crates/capability_manifest_note/src/lib.rs b/crates/capability_manifest_note/src/lib.rs
--- a/crates/capability_manifest_note/src/lib.rs
+++ b/crates/capability_manifest_note/src/lib.rs
@@ -1,3 +1,3 @@
 //! | version | field | meaning |
-//! | 4 | 1 | `arg` | 0 forbidden, 1 required, 2 words |
+//! | 4 | 1 | `arg` | 0 forbidden, 1 required; hears words: 2 read-only, 3 read-write |
-pub fn parse(arg: u8) -> bool { arg <= 2 }
+pub fn parse(arg: u8) -> bool { arg <= 3 }
""", 'format-crate'),

    ("format-crate: a doc-comment prose change in a classified crate stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,3 @@
-//! Completion needs the namespace.
+//! Completion needs the command namespace.
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
""", None),

    ("format-crate: an offset sentence in a doc comment beside a code change stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,4 @@
-/// A reading past the start saturates to zero, and
+/// A reading past the start saturates to an offset of zero, and
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-fn clamp(a: u64) -> u64 { a }
+fn clamp(a: u64) -> u64 { a.min(9) }
""", None),

    ("format-crate: nife#4344's shape, a doc line naming a register offset above a new method, stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,10 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
 pub const OFFSET_LEN: usize = 8;
+/// **The Base Address Register 0 (BAR0) offset of queue queue_id's role doorbell**, by
+/// the stride the device reports.
+#[must_use]
+pub fn doorbell(&self, queue_id: u16) -> usize {
+    self.stride * usize::from(queue_id)
+}
 fn clamp(a: u64) -> u64 { a }
""", None),

    ("format-crate: an edit to the field comment fires beside a documented new method", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,10 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// offset 8: length
+/// offset 8: length, offset 12: flags
 pub struct Header { len: u32, flags: u32 }
+/// The flags sit at offset 12.
+pub fn flags_at() -> usize { 12 }
""", 'format-crate'),

    ("format-crate: a numbered offset doc line above an added method alone stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
 pub struct Header { len: u32, flags: u32 }
+/// The flags sit at offset 12.
+pub fn flags_at() -> usize { 12 }
""", None),

    ("format-crate: a function's signature and doc reworded with the same offset stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,4 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// The offset 8 holds a length.
-pub fn len_at() -> usize { 8 }
+/// The offset 8 holds the length.
+pub fn len_at(x: u8) -> usize { 8 + x as usize }
""", None),

    ("format-crate: a layout table row above an added method still fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// | 0 | 8 | magic |
+/// | 8 | 4 | length |
+pub fn parse(b: &[u8]) -> u32 { 0 }
""", 'format-crate'),

    ("format-crate: a range above an added method stays quiet; the same line in a struct's doc fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,6 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// Reads bytes 8..12, the length.
+pub fn length(b: &[u8]) -> u32 { 0 }
+/// The length is bytes 8..12.
+pub struct Header { len: u32 }
""", 'format-crate'),

    ("format-crate: an offset line moved from a struct to a new method's doc pairs off and stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,4 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// The flags sit at offset 12.
 pub struct Header { len: u32, flags: u32 }
+/// The flags sit at offset 12.
+pub fn flags() -> u32 { 0 }
""", None),

    ("format-crate: an accessor whose doc and read both move from offset 8 to 12 fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,4 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// The length is at offset 8.
-pub fn len(&self) -> u32 { read(self.0, 8) }
+/// The length is at offset 12.
+pub fn len(&self) -> u32 { read(self.0, 12) }
""", 'format-crate'),

    ("format-crate: an offset line moved from a removed fn's doc to a struct stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,4 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// The flags sit at offset 12.
-pub fn flags() -> u32 { 0 }
+/// The flags sit at offset 12.
 pub struct Header { len: u32, flags: u32 }
""", None),

    ("format-crate: an inner block comment naming an offset above a new fn still fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,6 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/*!
+ * offset 8: length */
+fn a() -> u8 { 1 }
""", 'format-crate'),

    ("format-crate: a new doc block right after a removed doc line is still read as a fn's doc", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,4 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// A stale line.
+/// The offset 4 of the header.
+pub fn header() -> u8 { 4 }
""", None),

    ("format-crate: a new fn's doc does not take the partner of a struct doc moved below it", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// Reads the flags at offset 12.
+pub fn flags(h: &FileHeader) -> u32 { 0 }
-/// The flags sit at offset 12.
-pub struct Header { len: u32, flags: u32 }
+/// The flags sit at offset 12.
+pub struct FileHeader { len: u32, flags: u32 }
""", None),

    ("format-crate: a moved struct doc pairs with the struct doc removed, not a removed fn's", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,5 +1,3 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// Reads the flags at offset 12.
-pub fn flags(h: &Header) -> u32 { 0 }
-/// The flags sit at offset 12.
-pub struct Header { len: u32, flags: u32 }
+/// The flags sit at offset 12.
+pub struct FileHeader { len: u32, flags: u32 }
""", None),

    ("format-crate: an accessor's offset change fires though a struct doc takes up the old offset", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// The length is at offset 8.
-pub fn len(&self) -> u32 { read(self.0, 8) }
+/// The length is at offset 12.
+pub fn len(&self) -> u32 { read(self.0, 12) }
+/// The length is at offset 8.
+pub struct Header { len: u32 }
""", 'format-crate'),

    ("format-crate: a struct doc removed beside a fn doc moved in place still fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,5 +1,3 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// The flags sit at offset 12.
-pub struct Header { len: u32, flags: u32 }
-/// Reads the flags at offset 12.
-pub fn flags(h: &Header) -> u32 { 0 }
+/// Reads the flags at offset 12.
+pub fn flags(h: &FileHeader) -> u32 { 0 }
""", 'format-crate'),

    ("format-crate: a struct doc moved to a second file is not taken by a new fn's doc in a first", """\
diff --git a/crates/nifefs/src/a.rs b/crates/nifefs/src/a.rs
--- a/crates/nifefs/src/a.rs
+++ b/crates/nifefs/src/a.rs
@@ -1,1 +1,3 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// Reads the flags at offset 12.
+pub fn flags(h: &Header) -> u32 { 0 }
diff --git a/crates/nifefs/src/b.rs b/crates/nifefs/src/b.rs
--- a/crates/nifefs/src/b.rs
+++ b/crates/nifefs/src/b.rs
@@ -1,1 +1,3 @@
 pub const VERSION: u32 = 1;
+/// The flags sit at offset 12.
+pub struct Header { len: u32, flags: u32 }
diff --git a/crates/nifefs/src/c.rs b/crates/nifefs/src/c.rs
--- a/crates/nifefs/src/c.rs
+++ b/crates/nifefs/src/c.rs
@@ -1,3 +1,1 @@
 pub const VERSION: u32 = 1;
-/// The flags sit at offset 12.
-pub struct Header { len: u32, flags: u32 }
""", None),

    ("format-crate: an accessor's offset change fires though another file removes a struct doc of its new offset", """\
diff --git a/crates/nifefs/src/a.rs b/crates/nifefs/src/a.rs
--- a/crates/nifefs/src/a.rs
+++ b/crates/nifefs/src/a.rs
@@ -1,5 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// The flags sit at offset 12.
-pub struct Header { len: u32, flags: u32 }
+pub struct Header { len: u32 }
diff --git a/crates/nifefs/src/b.rs b/crates/nifefs/src/b.rs
--- a/crates/nifefs/src/b.rs
+++ b/crates/nifefs/src/b.rs
@@ -1,5 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// The length is at offset 8.
-pub fn len(&self) -> u32 { read(self.0, 8) }
+/// The length is at offset 12.
+pub fn len(&self) -> u32 { read(self.0, 12) }
""", 'format-crate'),

    ("format-crate: an accessor and a struct doc that swap their offsets fire", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,5 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// The length is at offset 8.
-pub fn len(&self) -> u32 { read(self.0, 8) }
-/// The flags sit at offset 12.
-pub struct Header { len: u32, flags: u32 }
+/// The length is at offset 12.
+pub fn len(&self) -> u32 { read(self.0, 12) }
+/// The flags sit at offset 8.
+pub struct Header { len: u32, flags: u32 }
""", 'format-crate'),

    ("format-crate: an accessor's offset change beside a struct doc of its new offset removed fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,5 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// The length is at offset 8.
-pub fn len(&self) -> u32 { read(self.0, 8) }
-/// The flags sit at offset 12.
-pub struct Header { len: u32, flags: u32 }
+/// The length is at offset 12.
+pub fn len(&self) -> u32 { read(self.0, 12) }
+pub struct Header { len: u32 }
""", 'format-crate'),

    ("format-crate: a struct doc in one file does not take another file's removed accessor doc before it changes", """\
diff --git a/crates/nifefs/src/a.rs b/crates/nifefs/src/a.rs
--- a/crates/nifefs/src/a.rs
+++ b/crates/nifefs/src/a.rs
@@ -1,5 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// The length is at offset 8.
+pub struct Header { len: u32 }
diff --git a/crates/nifefs/src/b.rs b/crates/nifefs/src/b.rs
--- a/crates/nifefs/src/b.rs
+++ b/crates/nifefs/src/b.rs
@@ -1,5 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// The length is at offset 8.
-pub fn len(&self) -> u32 { read(self.0, 8) }
+/// The length is at offset 12.
+pub fn len(&self) -> u32 { read(self.0, 12) }
""", 'format-crate'),

    ("format-crate: a struct doc moved into a fn doc whose number changed fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,5 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// The flags sit at offset 12.
-pub struct Header { len: u32, flags: u32 }
-/// The flags sit at offset 8.
-pub fn flags(h: &Header) -> u32 { 0 }
+/// The flags sit at offset 12.
+pub fn flags(h: &Header) -> u32 { 1 }
+pub struct Header { len: u32 }
""", 'format-crate'),

    ("format-crate: a multi-line cfg_attr between a new fn's doc and the fn stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,8 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// The flags sit at offset 12.
+#[cfg_attr(
+    feature = "std",
+    must_use = "the offset [of the flags]"
+)]
+pub fn flags_at() -> usize { 12 }
""", None),

    ("format-crate: the doc of a new `pub extern fn` with no ABI string stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,4 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// The flags sit at offset 12.
+pub unsafe extern fn flags_at() -> usize { 12 }
""", None),

    ("format-crate: the doc of a new `default fn` in an impl stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
 impl<T> Flags for T {
+    /// The flags sit at offset 12.
+    default fn flags_at(&self) -> usize { 12 }
 }
""", None),

    ("format-crate: a line added to a changed fn's doc above an unchanged doc line stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// The flags sit at offset 12.
 /// Returns the flags.
 #[inline]
-pub fn flags(&self) -> u32 { 0 }
+pub fn flags(&self) -> u32 { read(self.0, 12) }
""", None),

    ("format-crate: an offset line added above an unchanged fn still fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// The flags sit at offset 12.
 /// Returns the flags.
 pub fn flags(&self) -> u32 { read(self.0, 12) }
-fn clamp(a: u64) -> u64 { a }
+fn clamp(a: u64) -> u64 { a.min(9) }
""", 'format-crate'),

    ("format-crate: an offset line above a multi-line attribute on a struct still fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,7 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// The flags sit at offset 12.
+#[cfg_attr(
+    feature = "std",
+    derive(Debug)
+)]
+pub struct Header { len: u32, flags: u32 }
""", 'format-crate'),

    ("format-crate: a struct's offset line above an unchanged one-line attributed struct, then a new fn, still fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,8 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// The header: length at offset 0, flags at offset 12.
 #[repr(C)] pub struct Header { len: u32, flags: u32 }
+fn helper() {}
""", 'format-crate'),

    ("format-crate: an offset line above an attributed const on its attribute's line, then a new fn, still fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,8 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// Byte offsets of the header fields: offset 0, 4, 12.
+#[rustfmt::skip] pub const OFFSETS: [usize; 3] = [
+    0, 4, 12,
+];
+pub fn offsets() -> usize { 3 }
""", 'format-crate'),

    ("format-crate: an offset line above a struct on a multi-line attribute's closing line still fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,8 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// The flags sit at offset 16.
+#[cfg_attr(
+    feature = "std", derive(Debug)
+)] pub struct Header(u64);
+fn x() {}
""", 'format-crate'),

    ("format-crate: a fn on its attribute's line, `#[inline] pub fn`, keeps its doc quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,8 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// The flags sit at offset 12.
+#[inline] pub fn flags_at() -> usize { 12 }
""", None),

    ("format-crate: a raw string holding a bracket in a fn's attribute keeps its doc quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,8 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// Returns the flags at offset 12.
+#[doc = r#"a "quoted[" thing"#]
+pub fn flags() -> u32 { 0 }
""", None),

    ("format-crate: a string holding one bracket inside a multi-line cfg_attr keeps the fn's doc quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,8 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// The flags sit at offset 12.
+#[cfg_attr(
+    feature = "std",
+    must_use = "the flags ["
+)]
+pub fn flags_at() -> usize { 12 }
""", None),

    ("format-crate: an attribute misread as open past a struct does not carry its doc to a later fn", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,8 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// The header: flags at offset 12.
+#[doc = "see [the
+table"]
+pub struct Header { len: u32 }
+const X: &str = "
+]";
+pub fn helper() {}
""", 'format-crate'),

    ("format-crate: a line removed from a changed fn's doc above an unchanged doc line stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,5 +1,4 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// The flags sit at offset 12.
 /// Returns the flags.
-pub fn flags(&self) -> u32 { read(self.0, 12) }
+pub fn flags(&self) -> u32 { 0 }
""", None),

    ("format-crate: an accessor's offset moving above an unchanged doc line still fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,5 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// The length is at offset 8.
+/// The length is at offset 12.
 /// It is read little-endian.
-pub fn len(&self) -> u32 { read(self.0, 8) }
+pub fn len(&self) -> u32 { read(self.0, 12) }
""", 'format-crate'),

    ("format-crate: an offset line a blank line separates from a new fn still fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,8 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// The flags sit at offset 12.
+
+pub fn flags(&self) -> u32 { 1 }
""", 'format-crate'),

    ("format-crate: an offset line an unchanged blank line separates from a changed fn still fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,8 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// The flags sit at offset 12.
 
-pub fn flags(&self) -> u32 { 0 }
+pub fn flags(&self) -> u32 { 1 }
""", 'format-crate'),

    ("format-crate: an attribute misread as open stops at the next item, so a later fn's doc stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,8 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// Says hello.
+#[doc = "see [the
+table"]
+pub fn hello() {}
+/// The flags sit at offset 12.
+pub fn flags_at() -> usize { 12 }
""", None),

    ("format-crate: an attribute misread as open stops after its line limit, so a later fn's doc stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,8 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// Says hello.
+#[doc = "see [the
+table"]
+    0,
+    0,
+    0,
+    0,
+    0,
+    0,
+    0,
+    0,
+    0,
+    0,
+    0,
+    0,
+    0,
+    0,
+/// The flags sit at offset 12.
+pub fn flags_at() -> usize { 12 }
""", None),

    ("format-crate: a bracket in a comment after an attribute keeps the fn's doc quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,8 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// The flags sit at offset 12.
+#[inline] // see [1
+pub fn flags_at() -> usize { 12 }
""", None),

    ("format-crate: a constant value change beside a prose edit (a mixed hunk) fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,3 @@
-/// The offset of the page.
+/// The offset of the clock page.
-pub const VERSION: u32 = 1;
+pub const VERSION: u32 = 2;
""", 'format-crate'),

    ("format-crate: a struct field change beside a numbered offset comment fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,5 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// offset 8: length
+/// offset 8: length, offset 12: flags
-pub struct Header { len: u32 }
+pub struct Header { len: u32, flags: u32 }
""", 'format-crate'),

    ("format-crate: a diagram edited inside a comment stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,3 @@
-//!   chatty ──CALL──► SVC ◄──RECV_CAP── editor
+//!   chatty ──CALL──► SVC ◄──RECEIVE_CAP── editor
 /// the magic
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
""", None),

    ("format-crate: a code line changed in a classified crate fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,3 @@
 //! unchanged prose
-pub const VERSION: u32 = 1;
+pub const VERSION: u32 = 2;
""", 'format-crate'),

    ("format-crate: an ordinary crate with no VERSION/MAGIC/version-table stays quiet", """\
diff --git a/crates/glob/src/lib.rs b/crates/glob/src/lib.rs
--- a/crates/glob/src/lib.rs
+++ b/crates/glob/src/lib.rs
@@ -1,2 +1,2 @@
-//! matches a glob pattern
+//! matches a shell glob pattern
 pub fn matches(pattern: &str, name: &str) -> bool { true }
""", None),

    ("format-crate: classified by a doc version table, a code change in it fires", """\
diff --git a/crates/capability_manifest_note/src/lib.rs b/crates/capability_manifest_note/src/lib.rs
--- a/crates/capability_manifest_note/src/lib.rs
+++ b/crates/capability_manifest_note/src/lib.rs
@@ -1,3 +1,3 @@
 //! | version | field |
-//! | 1       | a     |
-pub fn parse() {}
+pub const MAGIC: u32 = 7;
""", 'format-crate'),

    ("format-crate: #1838's shape, a `//` line naming an offset beside a test assert, stays quiet",
     """\
diff --git a/crates/network_time_protocol/src/lib.rs b/crates/network_time_protocol/src/lib.rs
--- a/crates/network_time_protocol/src/lib.rs
+++ b/crates/network_time_protocol/src/lib.rs
@@ -1,9 +1,11 @@
 pub const VERSION: u8 = 4;
 #[cfg(test)]
 mod tests {
     #[test]
     fn the_pivot_holds() {
+        // 2^32 seconds less the 1900-to-1970 offset, plus the half-era the pivot grants, is
+        assert_eq!(super::pivot(), 1);
     }
 }
""", None),

    ("format-crate: a `///` layout line inside a test module stays quiet (#1569's shape)", """\
diff --git a/crates/package_archive/src/lib.rs b/crates/package_archive/src/lib.rs
--- a/crates/package_archive/src/lib.rs
+++ b/crates/package_archive/src/lib.rs
@@ -1,4 +1,5 @@
 pub const MAGIC: [u8; 8] = *b"NIFEPKG1";
 #[cfg(test)]
 mod tests {
+    /// a party writing this format from the crate docs lands on exactly these offsets.
 }
""", None),

    ("format-crate: a table row after a closed test module still fires", """\
diff --git a/crates/capability_manifest_note/src/lib.rs b/crates/capability_manifest_note/src/lib.rs
--- a/crates/capability_manifest_note/src/lib.rs
+++ b/crates/capability_manifest_note/src/lib.rs
@@ -1,8 +1,8 @@
 pub const VERSION: u32 = 1;
 #[cfg(test)]
 mod tests {
     #[test]
     fn f() { let s = "}"; }
 }
-/// | 53 | 3 | zero | |
+/// | 53 | 1 | `machine` | 0 or 1 |
-pub fn parse() {}
+pub fn parse() { machine() }
""", 'format-crate'),

    ("format-crate: a plain `//` line naming an offset in library code stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,2 +1,3 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+// the reader takes its offsets from the same header the builder wrote
 pub fn read() {}
""", None),

    ("format-crate: a doc layout line whose number moved with its constant fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,3 @@
-/// The name sits at offset 12.
+/// The name sits at offset 16.
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-const NAME_OFFSET: usize = 12;
+const NAME_OFFSET: usize = 16;
""", 'format-crate'),

    ("format-crate: an identifier renamed in a layout sentence stays quiet (#1255, #860)", """\
diff --git a/crates/clock_contract/src/lib.rs b/crates/clock_contract/src/lib.rs
--- a/crates/clock_contract/src/lib.rs
+++ b/crates/clock_contract/src/lib.rs
@@ -1,3 +1,3 @@
-/// Where the opcode sits: bits 63:56, the same position `filesystem_proto` uses.
+/// Where the opcode sits: bits 63:56, the same position `file_system_contract` uses.
 pub const VERSION: u32 = 1;
""", None),

    ("format-crate: a VERSION constant inside a test module still fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,4 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
 #[cfg(test)]
 mod tests {
+    pub const OLD_VERSION: u32 = 1;
 }
""", 'format-crate'),

    ("format-crate: #2315's shape, a constant renamed with its table row, stays quiet", """\
diff --git a/crates/capability_manifest_note/src/lib.rs b/crates/capability_manifest_note/src/lib.rs
--- a/crates/capability_manifest_note/src/lib.rs
+++ b/crates/capability_manifest_note/src/lib.rs
@@ -1,5 +1,5 @@
 pub const VERSION: u32 = 1;
-//! | 36 | 1 | option count | at most `MAX_DECLARED_SHORT_OPTIONS` (16) |
+//! | 36 | 1 | option count | at most `MAXIMUM_DECLARED_SHORT_OPTIONS` (16) |
-pub const MAX_DECLARED_SHORT_OPTIONS: usize = 16;
+pub const MAXIMUM_DECLARED_SHORT_OPTIONS: usize = 16;
-fn count_ok(n: usize) -> bool { n <= MAX_DECLARED_SHORT_OPTIONS }
+fn count_ok(n: usize) -> bool { n <= MAXIMUM_DECLARED_SHORT_OPTIONS }
""", None),

    ("format-crate: the same rename with the bound also moved fires", """\
diff --git a/crates/capability_manifest_note/src/lib.rs b/crates/capability_manifest_note/src/lib.rs
--- a/crates/capability_manifest_note/src/lib.rs
+++ b/crates/capability_manifest_note/src/lib.rs
@@ -1,5 +1,5 @@
 pub const VERSION: u32 = 1;
-//! | 36 | 1 | option count | at most `MAX_DECLARED_SHORT_OPTIONS` (16) |
+//! | 36 | 1 | option count | at most `MAXIMUM_DECLARED_SHORT_OPTIONS` (32) |
-pub const MAX_DECLARED_SHORT_OPTIONS: usize = 16;
+pub const MAXIMUM_DECLARED_SHORT_OPTIONS: usize = 32;
-fn count_ok(n: usize) -> bool { n <= MAX_DECLARED_SHORT_OPTIONS }
+fn count_ok(n: usize) -> bool { n <= MAXIMUM_DECLARED_SHORT_OPTIONS }
""", 'format-crate'),

    ("format-crate: #3094's shape, a register named VERSION renamed at the same value, stays quiet",
     """\
diff --git a/crates/designware_ethernet/src/registers.rs b/crates/designware_ethernet/src/registers.rs
--- a/crates/designware_ethernet/src/registers.rs
+++ b/crates/designware_ethernet/src/registers.rs
@@ -1,3 +1,3 @@
-pub const MAC_VERSION: u32 = 0x0110;
+pub const CORE_VERSION: u32 = 0x0110;
-fn read() -> u32 { reg(MAC_VERSION) }
+fn read() -> u32 { reg(CORE_VERSION) }
""", None),

    ("format-crate: #2736's shape, a magic moved to another crate unchanged, stays quiet", """\
diff --git a/crates/non_volatile_memory_express/src/lib.rs b/crates/non_volatile_memory_express/src/lib.rs
--- a/crates/non_volatile_memory_express/src/lib.rs
+++ b/crates/non_volatile_memory_express/src/lib.rs
@@ -1,3 +1,2 @@
 pub const VERSION: u32 = 1;
-pub(crate) const ESCAPE_MAGIC: u64 = 0xE5CA_9E00_4E56_4D45;
 pub use non_volatile_memory_express_contract::ESCAPE_MAGIC;
diff --git a/crates/non_volatile_memory_express_contract/src/lib.rs b/crates/non_volatile_memory_express_contract/src/lib.rs
--- /dev/null
+++ b/crates/non_volatile_memory_express_contract/src/lib.rs
@@ -0,0 +1,2 @@
+//! What the kernel and the driver agree on.
+pub const ESCAPE_MAGIC: u64 = 0xE5CA_9E00_4E56_4D45;
""", None),

    ("format-crate: the same move with the magic changed on the way fires", """\
diff --git a/crates/non_volatile_memory_express/src/lib.rs b/crates/non_volatile_memory_express/src/lib.rs
--- a/crates/non_volatile_memory_express/src/lib.rs
+++ b/crates/non_volatile_memory_express/src/lib.rs
@@ -1,3 +1,2 @@
 pub const VERSION: u32 = 1;
-pub(crate) const ESCAPE_MAGIC: u64 = 0xE5CA_9E00_4E56_4D45;
 pub use non_volatile_memory_express_contract::ESCAPE_MAGIC;
diff --git a/crates/non_volatile_memory_express_contract/src/lib.rs b/crates/non_volatile_memory_express_contract/src/lib.rs
--- /dev/null
+++ b/crates/non_volatile_memory_express_contract/src/lib.rs
@@ -0,0 +1,2 @@
+//! What the kernel and the driver agree on.
+pub const ESCAPE_MAGIC: u64 = 0xE5CA_9E00_4E56_4D46;
""", 'format-crate'),

    ("format-crate: #4296's shape, a crate returned whole with the constants its pin holds, stays quiet",
     RETURNED_CRATE.format(value=1, extra=''), None, None, PINNED_VERSION_ONE),

    ("format-crate: the same return with a changed VERSION value fires",
     RETURNED_CRATE.format(value=2, extra=''), 'format-crate', None, PINNED_VERSION_ONE),

    ("format-crate: the same return with VERSION renamed fires",
     RETURNED_CRATE.format(value=1, extra='').replace('pub const VERSION', 'pub const FORMAT_VERSION'),
     'format-crate', None, PINNED_VERSION_ONE),

    ("format-crate: the same return with a MAGIC the pin lacks fires",
     RETURNED_CRATE.format(value=1, extra='+pub const MAGIC: u64 = 7;\n'), 'format-crate', None,
     PINNED_VERSION_ONE),

    ("format-crate: the same return with a constant of the pin dropped fires",
     RETURNED_CRATE.format(value=1, extra=''), 'format-crate', None,
     lambda crate: [(_const_keys(['pub const VERSION: u32 = 1;', 'pub const MAGIC: u64 = 7;']),
                     collections.Counter())]),

    ("format-crate: the same return when the base pins no such crate fires",
     RETURNED_CRATE.format(value=1, extra=''), 'format-crate', None, lambda crate: None),

    ("format-crate: a returned crate's layout line the pin lacks fires even when its constants match",
     RETURNED_CRATE.format(value=1, extra='+//! | offset | 0 | 8 | size |\n'), 'format-crate', None,
     PINNED_VERSION_ONE),

    ("format-crate: a return that carries a second file with its own VERSION = 1 fires",
     RETURNED_CRATE.format(value=1, extra='') + """\
diff --git a/crates/ladder/src/second.rs b/crates/ladder/src/second.rs
new file mode 100644
--- /dev/null
+++ b/crates/ladder/src/second.rs
@@ -0,0 +1,1 @@
+pub const VERSION: u32 = 1;
""", 'format-crate', None, PINNED_VERSION_ONE),

    ("format-crate: a return whose layout line the pin holds stays quiet",
     RETURNED_CRATE.format(value=1, extra='+//! | offset | 0 | 8 | size |\n'), None, None,
     lambda crate: [(_const_keys(['pub const VERSION: u32 = 1;']),
                     _layout_signatures({'lines': [('+', '//! | offset | 0 | 8 | size |')]}))]),

    ("format-crate: a return that drops a layout line the pin holds fires",
     RETURNED_CRATE.format(value=1, extra='+//! | offset | 0 | 8 | size |\n'), 'format-crate', None,
     lambda crate: [(_const_keys(['pub const VERSION: u32 = 1;']),
                     _layout_signatures({'lines': [('+', '//! | offset | 0 | 8 | size |'),
                                                   ('+', '//! | offset | 8 | 4 | tag |')]}))]),

    ("format-crate: a return whose VERSION value wraps onto a second line fires",
     RETURNED_CRATE.format(value=1, extra='').replace('u32 = 1;', 'u32 =\n+    1;'), 'format-crate',
     None, PINNED_VERSION_ONE),

    ("format-crate: a return whose layout line the pin holds once, stated twice, fires",
     RETURNED_CRATE.format(value=1, extra='+//! | offset | 0 | 8 | size |\n+//! | offset | 0 | 8 | size |\n'),
     'format-crate', None,
     lambda crate: [(_const_keys(['pub const VERSION: u32 = 1;']),
                     _layout_signatures({'lines': [('+', '//! | offset | 0 | 8 | size |')]}))]),

    ("format-crate: a returned crate's struct doc fires when the pin states its offset only in a fn's doc",
     RETURNED_CRATE.format(value=1, extra='+/// The length is at offset 8.\n+pub struct Header(u32);\n'
                                          '+/// Reads the length at offset 8.\n'), 'format-crate', None,
     lambda crate: [(_const_keys(['pub const VERSION: u32 = 1;']),
                     _layout_signatures({'lines': [('+', '/// Reads the length at offset 8.')]}))]),

    ("format-crate: a returned crate whose fn doc and struct doc the pin both holds stays quiet",
     RETURNED_CRATE.format(value=1, extra='+/// The length is at offset 8.\n+pub struct Header(u32);\n'
                                          '+/// Reads the length at offset 8.\n'), None, None,
     lambda crate: [(_const_keys(['pub const VERSION: u32 = 1;']),
                     _layout_signatures({'lines': [('+', '/// Reads the length at offset 8.'),
                                                   ('+', '/// The length is at offset 8.')]}))]),

    ("format-crate: a returned crate's new fn doc repeating a statement the pin holds once fires",
     RETURNED_CRATE.format(value=1, extra='+/// The length is at offset 8.\n+pub struct Header(u32);\n'
                                          '+/// Reads the length at offset 8.\n'), 'format-crate', None,
     lambda crate: [(_const_keys(['pub const VERSION: u32 = 1;']),
                     _layout_signatures({'lines': [('+', '/// The length is at offset 8.')]}))]),

    ("format-crate: a crate the base already holds has no pin read (the diff is an edit), so it fires",
     RETURNED_CRATE.format(value=1, extra=''), 'format-crate', None, lambda crate: None),

    ("format-crate: #3425's shape, a new in-image page with a new magic, still fires", """\
diff --git a/crates/boot_ladder/src/kernel_half.rs b/crates/boot_ladder/src/kernel_half.rs
--- /dev/null
+++ b/crates/boot_ladder/src/kernel_half.rs
@@ -0,0 +1,2 @@
+//! The page the kernel writes for the user half of the boot self-test.
+pub const MAGIC: u64 = u64::from_le_bytes(*b"NIFESTK1");
""", 'format-crate'),

    ("format-crate: #3427's shape, a doc rename beside a newly documented field, still fires", """\
diff --git a/crates/driver_process_contract/src/non_volatile_memory_express.rs b/crates/driver_process_contract/src/non_volatile_memory_express.rs
--- a/crates/driver_process_contract/src/non_volatile_memory_express.rs
+++ b/crates/driver_process_contract/src/non_volatile_memory_express.rs
@@ -1,4 +1,5 @@
 pub const ESCAPE_MAGIC: u64 = 0xE5CA_9E00_4E56_4D45;
-/// outside 512..=4096 bytes. `lba_shift` is the format's
+/// outside 512..=4096 bytes. `logical_block_size_shift` is the format's
+/// Logical blocks per filesystem block, `1..=8`.
+pub const RETIRE: u64 = 7;
 pub fn handoff() {}
""", 'format-crate'),

    ("format-crate: #5234's shape, a wrapped `bits` statement put on one line stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,3 @@
 pub const MAGIC: u64 = 1;
-/// opcode in bits
-/// 63:56.
+/// opcode in bits 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
""", None),

    ("format-crate: the reverse, a `bits` statement wrapped over two lines stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,4 @@
 pub const MAGIC: u64 = 1;
-/// opcode in bits 63:56.
+/// opcode in bits
+/// 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
""", None),

    ("format-crate: a wrapped statement unwrapped with other numbers fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,3 @@
 pub const MAGIC: u64 = 1;
-/// opcode in bits
-/// 63:56.
+/// opcode in bits 55:48.
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("format-crate: a statement wrapped with other numbers fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,4 @@
 pub const MAGIC: u64 = 1;
-/// opcode in bits 63:56.
+/// opcode in bits
+/// 55:48.
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("format-crate: a further number on a wrapped line fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,3 @@
 pub const MAGIC: u64 = 1;
-/// A 4 byte word (opcode in bits
-/// 63:56)
+/// opcode in bits 63:56
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("format-crate: a wrapped statement excuses one added line, not a second statement", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,4 @@
 pub const MAGIC: u64 = 1;
-/// opcode in bits
-/// 63:56.
+/// opcode in bits 63:56.
+/// kind in bits 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("format-crate: an unchanged wrapped statement excuses no added line", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,5 +1,6 @@
 pub const MAGIC: u64 = 1;
 /// opcode in bits
 /// 63:56.
 pub struct A;
+/// The kind is in bits 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("format-crate: a wrapped statement removed from one file excuses no line added in another", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,2 @@
 pub const MAGIC: u64 = 1;
-/// opcode in bits
-/// 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
diff --git a/crates/nifefs/src/other.rs b/crates/nifefs/src/other.rs
--- a/crates/nifefs/src/other.rs
+++ b/crates/nifefs/src/other.rs
@@ -1,2 +1,3 @@
 pub const MAGIC: u64 = 1;
+/// opcode in bits 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("format-crate: a field that takes the bits a wrapped statement gave up fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,5 +1,6 @@
 pub const MAGIC: u64 = 1;
 /// opcode in bits
-/// 63:56.
+/// 55:48.
 pub struct A;
+/// kind in bits 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("format-crate: a field that gives up the bits a wrapped statement takes fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,6 +1,5 @@
 pub const MAGIC: u64 = 1;
 /// opcode in bits
-/// 55:48.
+/// 63:56.
 pub struct A;
-/// kind in bits 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("format-crate: a wrapped statement reworded on its first line excuses no other field", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,5 +1,6 @@
 pub const MAGIC: u64 = 1;
-/// opcode in bits
+/// the opcode in bits
 /// 63:56.
 pub struct A;
+/// kind in bits 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("format-crate: an unchanged wrapped statement beside #5234's shape stays quiet", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,7 +1,6 @@
 pub const MAGIC: u64 = 1;
 /// size in bits
 /// 31:24.
 pub struct A;
-/// opcode in bits
-/// 63:56.
+/// opcode in bits 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
""", None),

    ("format-crate: a wrapped statement in test code excuses nothing", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,7 +1,6 @@
 pub const MAGIC: u64 = 1;
 #[cfg(test)]
 mod tests {
-/// opcode in bits
-/// 63:56.
 }
+/// opcode in bits 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("format-crate: lines of two kinds of comment are not one statement", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,3 @@
 pub const MAGIC: u64 = 1;
-/// opcode in bits
-//! 63:56.
+/// opcode in bits 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("format-crate: a wrapped field that moves to another file fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,3 @@
 pub const MAGIC: u64 = 1;
-/// opcode in bits
-/// 63:56.
+/// kind in bits 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
diff --git a/crates/nifefs/src/other.rs b/crates/nifefs/src/other.rs
--- a/crates/nifefs/src/other.rs
+++ b/crates/nifefs/src/other.rs
@@ -1,2 +1,4 @@
 pub const MAGIC: u64 = 1;
+/// opcode in bits
+/// 55:48.
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("format-crate: a wrapped field that arrives from another file fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,3 +1,4 @@
 pub const MAGIC: u64 = 1;
-/// kind in bits 63:56.
+/// opcode in bits
+/// 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
diff --git a/crates/nifefs/src/other.rs b/crates/nifefs/src/other.rs
--- a/crates/nifefs/src/other.rs
+++ b/crates/nifefs/src/other.rs
@@ -1,4 +1,2 @@
 pub const MAGIC: u64 = 1;
-/// opcode in bits
-/// 55:48.
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("format-crate: one line that becomes two wrapped statements fires", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,7 @@
 pub const MAGIC: u64 = 1;
-/// size in bits 63:56.
+/// size in bits
+/// 55:48.
 pub struct Size;
+/// kind in bits
+/// 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("format-crate: two wrapped statements that become one line fire", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,7 +1,4 @@
 pub const MAGIC: u64 = 1;
-/// kind in bits
-/// 63:56.
+/// size in bits 63:56.
 pub struct Size;
-/// size in bits
-/// 55:48.
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("format-crate: a line with a bar is not read as half of a statement", """\
diff --git a/crates/nifefs/src/lib.rs b/crates/nifefs/src/lib.rs
--- a/crates/nifefs/src/lib.rs
+++ b/crates/nifefs/src/lib.rs
@@ -1,4 +1,3 @@
 pub const MAGIC: u64 = 1;
-/// flags | opcode in bits
-/// 63:56.
+/// opcode in bits 63:56.
-const X: u8 = 1;
+const X: u8 = 2;
""", 'format-crate'),

    ("spawnproto: #2792's shape, a value naming a constant the diff renames, stays quiet", """\
diff --git a/crates/grant_plan/src/lib.rs b/crates/grant_plan/src/lib.rs
--- a/crates/grant_plan/src/lib.rs
+++ b/crates/grant_plan/src/lib.rs
@@ -1,1 +1,1 @@
-pub const IMAGE_MAX_PAGES: u64 = 64;
+pub const IMAGE_MAXIMUM_PAGES: u64 = 64;
diff --git a/crates/grant_plan/src/spawn_protocol.rs b/crates/grant_plan/src/spawn_protocol.rs
--- a/crates/grant_plan/src/spawn_protocol.rs
+++ b/crates/grant_plan/src/spawn_protocol.rs
@@ -1,1 +1,1 @@
-pub const SHELL_BUDGET_PAGES: u64 = 128 + IMAGE_MAX_PAGES;
+pub const SHELL_BUDGET_PAGES: u64 = 128 + IMAGE_MAXIMUM_PAGES;
""", None),

    ("spawnproto: #2836's shape, a value that gains a term, fires", """\
diff --git a/crates/grant_plan/src/spawn_protocol.rs b/crates/grant_plan/src/spawn_protocol.rs
--- a/crates/grant_plan/src/spawn_protocol.rs
+++ b/crates/grant_plan/src/spawn_protocol.rs
@@ -1,1 +1,1 @@
-pub const SHELL_BUDGET_PAGES: u64 = 128 + IMAGE_MAXIMUM_PAGES;
+pub const SHELL_BUDGET_PAGES: u64 = 128 + IMAGE_MAXIMUM_PAGES + crate::JOB_POOL_PAGES;
""", 'spawnproto'),

    ("spawnproto: a value re-pointed to another existing constant fires (no declaration renamed)",
     """\
diff --git a/crates/grant_plan/src/spawn_protocol.rs b/crates/grant_plan/src/spawn_protocol.rs
--- a/crates/grant_plan/src/spawn_protocol.rs
+++ b/crates/grant_plan/src/spawn_protocol.rs
@@ -1,1 +1,1 @@
-pub const SHELL_BUDGET_PAGES: u64 = 128 + IMAGE_MAXIMUM_PAGES;
+pub const SHELL_BUDGET_PAGES: u64 = 128 + JOB_POOL_PAGES;
""", 'spawnproto'),

    ("system-call-error: #2779's shape, a function renamed around the same error, stays quiet", """\
diff --git a/kernel/src/sched.rs b/kernel/src/sched.rs
--- a/kernel/src/sched.rs
+++ b/kernel/src/sched.rs
@@ -1,1 +1,1 @@
-pub fn irq_route(intid: u32) -> Option<u64> { None }
+pub fn interrupt_route(intid: u32) -> Option<u64> { None }
diff --git a/kernel/src/system_call/object_methods.rs b/kernel/src/system_call/object_methods.rs
--- a/kernel/src/system_call/object_methods.rs
+++ b/kernel/src/system_call/object_methods.rs
@@ -1,3 +1,3 @@
 fn wait(intid: u32) -> Result<i64, Error> {
-    let ep = sched::irq_route(intid).ok_or(Error::WrongObject)?;
+    let ep = sched::interrupt_route(intid).ok_or(Error::WrongObject)?;
     Ok(0)
""", None),

    ("system-call-error: one error swapped for another fires (no declaration renamed)", """\
diff --git a/kernel/src/system_call/object_methods.rs b/kernel/src/system_call/object_methods.rs
--- a/kernel/src/system_call/object_methods.rs
+++ b/kernel/src/system_call/object_methods.rs
@@ -1,3 +1,3 @@
 fn wait(intid: u32) -> Result<i64, Error> {
-    let ep = sched::interrupt_route(intid).ok_or(Error::WrongObject)?;
+    let ep = sched::interrupt_route(intid).ok_or(Error::NotPermitted)?;
     Ok(0)
""", 'system-call-error'),

    ("spawnproto: a changed slot constant fires", """\
diff --git a/crates/grant_plan/src/spawn_protocol.rs b/crates/grant_plan/src/spawn_protocol.rs
--- a/crates/grant_plan/src/spawn_protocol.rs
+++ b/crates/grant_plan/src/spawn_protocol.rs
@@ -1,1 +1,1 @@
-pub const RUN_UNVOUCHED_SLOT: u64 = 22;
+pub const RUN_UNVOUCHED_SLOT: u64 = 23;
""", 'spawnproto'),

    ("spawnproto: prose-only doc change in the same file stays quiet", """\
diff --git a/crates/grant_plan/src/spawn_protocol.rs b/crates/grant_plan/src/spawn_protocol.rs
--- a/crates/grant_plan/src/spawn_protocol.rs
+++ b/crates/grant_plan/src/spawn_protocol.rs
@@ -1,1 +1,1 @@
-//! old description
+//! clearer description, no constant moved
""", None),

    ("spawnproto: a const change in a same-named file elsewhere still fires", """\
diff --git a/crates/other/src/spawn_protocol.rs b/crates/other/src/spawn_protocol.rs
--- a/crates/other/src/spawn_protocol.rs
+++ b/crates/other/src/spawn_protocol.rs
@@ -1,1 +1,1 @@
-pub const SLOT: u64 = 1;
+pub const SLOT: u64 = 2;
""", 'spawnproto'),

    ("decisions: any CLAUDE.md edit fires", """\
diff --git a/CLAUDE.md b/CLAUDE.md
--- a/CLAUDE.md
+++ b/CLAUDE.md
@@ -1,1 +1,1 @@
-old sentence
+new sentence
""", 'decisions'),

    ("decisions: any AGENTS.md edit fires", """\
diff --git a/AGENTS.md b/AGENTS.md
--- a/AGENTS.md
+++ b/AGENTS.md
@@ -1,1 +1,1 @@
-old sentence
+new sentence
""", 'decisions'),

    ("decisions: a deleted AGENTS.md fires", """\
diff --git a/AGENTS.md b/AGENTS.md
deleted file mode 100644
--- a/AGENTS.md
+++ /dev/null
@@ -1,1 +0,0 @@
-old sentence
""", 'decisions'),

    ("decisions: AGENTS.md renamed with no line changed fires", """\
diff --git a/AGENTS.md b/notes/agents.md
similarity index 100%
rename from AGENTS.md
rename to notes/agents.md
""", 'decisions'),

    ("decisions: a file renamed to AGENTS.md fires", """\
diff --git a/notes/agents.md b/AGENTS.md
similarity index 100%
rename from notes/agents.md
rename to AGENTS.md
""", 'decisions'),

    ("decisions: a mode change to AGENTS.md fires", """\
diff --git a/AGENTS.md b/AGENTS.md
old mode 100644
new mode 100755
""", 'decisions'),

    ("decisions: a file whose name holds AGENTS.md stays quiet", """\
diff --git a/notes/about-AGENTS.md b/notes/about-AGENTS.md
--- a/notes/about-AGENTS.md
+++ b/notes/about-AGENTS.md
@@ -1,1 +1,1 @@
-old sentence
+new sentence
""", None),

    ("decisions: a decision moved out of design/decisions/ fires", """\
diff --git a/design/decisions/0088-needs-architect-as-a-check.md b/notes/0088-needs-architect-as-a-check.md
similarity index 100%
rename from design/decisions/0088-needs-architect-as-a-check.md
rename to notes/0088-needs-architect-as-a-check.md
""", 'decisions'),

    ("decisions: a decision renamed inside design/decisions/ fires", """\
diff --git a/design/decisions/0088-needs-architect-as-a-check.md b/design/decisions/0089-a-renamed-decision.md
similarity index 100%
rename from design/decisions/0088-needs-architect-as-a-check.md
rename to design/decisions/0089-a-renamed-decision.md
""", 'decisions'),

    ("decisions: a file moved into design/decisions/ as a decision fires", """\
diff --git a/notes/draft.md b/design/decisions/0099-a-new-decision.md
similarity index 100%
rename from notes/draft.md
rename to design/decisions/0099-a-new-decision.md
""", 'decisions'),

    ("decisions: a non-decision moved out of design/ stays quiet", """\
diff --git a/design/naming.md b/notes/naming.md
similarity index 100%
rename from design/naming.md
rename to notes/naming.md
""", None),

    ("decisions: design/decisions/README.md moved out stays quiet", """\
diff --git a/design/decisions/README.md b/notes/README.md
similarity index 100%
rename from design/decisions/README.md
rename to notes/README.md
""", None),

    ("decisions: a decision copied out of design/decisions/ stays quiet", """\
diff --git a/design/decisions/0088-needs-architect-as-a-check.md b/notes/0088-needs-architect-as-a-check.md
similarity index 100%
copy from design/decisions/0088-needs-architect-as-a-check.md
copy to notes/0088-needs-architect-as-a-check.md
""", None),

    ("decisions: a substantive body edit to a decision file fires", """\
diff --git a/design/decisions/0088-needs-architect-as-a-check.md b/design/decisions/0088-needs-architect-as-a-check.md
--- a/design/decisions/0088-needs-architect-as-a-check.md
+++ b/design/decisions/0088-needs-architect-as-a-check.md
@@ -1,6 +1,6 @@
 ---
 status: DECIDED
 ---
-**What.** old text.
+**What.** new text, a different rule.
""", 'decisions'),

    ("decisions: a frontmatter-only status flip stays quiet", """\
diff --git a/design/decisions/0088-needs-architect-as-a-check.md b/design/decisions/0088-needs-architect-as-a-check.md
--- a/design/decisions/0088-needs-architect-as-a-check.md
+++ b/design/decisions/0088-needs-architect-as-a-check.md
@@ -1,4 +1,4 @@
 ---
-status: PROPOSED
+status: DECIDED
 ---
 **What.** unchanged text.
""", None),

    ("decisions: #1953's §147 edit, two link targets moved to a split note, stays quiet", """\
diff --git a/design/decisions/0147-a-timer-a-userspace-service-cannot-hold.md b/design/decisions/0147-a-timer-a-userspace-service-cannot-hold.md
--- a/design/decisions/0147-a-timer-a-userspace-service-cannot-hold.md
+++ b/design/decisions/0147-a-timer-a-userspace-service-cannot-hold.md
@@ -1,14 +1,15 @@
 ---
 status: AMENDED
 ---
 ## Why the premise failed
 
-The full working, with the specification citations, is `notes/timer-capability.md`, and the corrected
+The full working, with the specification citations, is
+[`notes/timer-capability/specifications.md`](../../notes/timer-capability/specifications.md), and the corrected
 per-architecture table is in `design/roadmap/0263-can-a-timer-be-a-capability.md`. The short form:
 
 which says *"There is no precedent
 in this tree for a per-thread system-register bit maintained across a context switch."* Milestones 229
 and 237 built one, so that sentence is stale inside its own decision. The correction is recorded in
-`notes/timer-capability.md` and in 263's block; amending a decision section is not a lane's to do.
+[`notes/timer-capability/specifications.md`](../../notes/timer-capability/specifications.md#aarch64-the-blocks-negative-is-refuted) and in 263's block; amending a decision section is not a lane's to do.
""", None),

    ("decisions: a reflowed paragraph with one link retargeted stays quiet", """\
diff --git a/design/decisions/0088-needs-architect-as-a-check.md b/design/decisions/0088-needs-architect-as-a-check.md
--- a/design/decisions/0088-needs-architect-as-a-check.md
+++ b/design/decisions/0088-needs-architect-as-a-check.md
@@ -1,8 +1,7 @@
 ---
 status: DECIDED
 ---
-The weakness is in [the merge queue's BUGS](../../notes/merge-queue.md#bugs), which
-has said so since the script was
-written, in the tree's own words.
+The weakness is in [the merge queue's BUGS](../../notes/merge-queue/bugs.md#the-label-is-by-hand),
+which has said so since the script was written, in the tree's own words.
 
 - A list item that did not move.
""", None),

    ("decisions: a retargeted link whose text also lost a word fires", """\
diff --git a/design/decisions/0088-needs-architect-as-a-check.md b/design/decisions/0088-needs-architect-as-a-check.md
--- a/design/decisions/0088-needs-architect-as-a-check.md
+++ b/design/decisions/0088-needs-architect-as-a-check.md
@@ -1,4 +1,4 @@
 ---
 status: DECIDED
 ---
-The weakness is in [the merge queue's BUGS](../../notes/merge-queue.md#bugs), as written.
+The weakness is in [the merge queue's](../../notes/merge-queue/bugs.md), as written.
""", 'decisions'),

    ("decisions: a retargeted link with one word of its sentence changed fires", """\
diff --git a/design/decisions/0088-needs-architect-as-a-check.md b/design/decisions/0088-needs-architect-as-a-check.md
--- a/design/decisions/0088-needs-architect-as-a-check.md
+++ b/design/decisions/0088-needs-architect-as-a-check.md
@@ -1,4 +1,4 @@
 ---
 status: DECIDED
 ---
-The weakness is in [the merge queue's BUGS](../../notes/merge-queue.md#bugs), as written.
+The weakness is in [the merge queue's BUGS](../../notes/merge-queue/bugs.md), as amended.
""", 'decisions'),

    ("decisions: a link added around words already there fires", """\
diff --git a/design/decisions/0088-needs-architect-as-a-check.md b/design/decisions/0088-needs-architect-as-a-check.md
--- a/design/decisions/0088-needs-architect-as-a-check.md
+++ b/design/decisions/0088-needs-architect-as-a-check.md
@@ -1,4 +1,4 @@
 ---
 status: DECIDED
 ---
-The weakness is in the merge queue's BUGS, as written.
+The weakness is in [the merge queue's BUGS](../../notes/merge-queue.md#bugs), as written.
""", 'decisions'),

    ("decisions: a link removed, its words kept, fires", """\
diff --git a/design/decisions/0088-needs-architect-as-a-check.md b/design/decisions/0088-needs-architect-as-a-check.md
--- a/design/decisions/0088-needs-architect-as-a-check.md
+++ b/design/decisions/0088-needs-architect-as-a-check.md
@@ -1,4 +1,4 @@
 ---
 status: DECIDED
 ---
-The weakness is in [the merge queue's BUGS](../../notes/merge-queue.md#bugs), as written.
+The weakness is in the merge queue's BUGS, as written.
""", 'decisions'),

    ("decisions: a changed number fires, even beside a retargeted path", """\
diff --git a/design/decisions/0088-needs-architect-as-a-check.md b/design/decisions/0088-needs-architect-as-a-check.md
--- a/design/decisions/0088-needs-architect-as-a-check.md
+++ b/design/decisions/0088-needs-architect-as-a-check.md
@@ -1,4 +1,4 @@
 ---
 status: DECIDED
 ---
-The hold expires after 30 minutes (`notes/merge-queue.md`).
+The hold expires after 60 minutes (`notes/merge-queue/bugs.md`).
""", 'decisions'),

    ("decisions: a backticked path outside the tree (`/dev/kmsg`) is substance and fires", """\
diff --git a/design/decisions/0088-needs-architect-as-a-check.md b/design/decisions/0088-needs-architect-as-a-check.md
--- a/design/decisions/0088-needs-architect-as-a-check.md
+++ b/design/decisions/0088-needs-architect-as-a-check.md
@@ -1,4 +1,4 @@
 ---
 status: DECIDED
 ---
-The log is read from `/dev/kmsg`.
+The log is read from `/dev/kmesg`.
""", 'decisions'),

    ("decisions: a link whose text is its path, made a qualified path, stays quiet (#4049)", """\
diff --git a/design/decisions/0021-terminal-in-userspace.md b/design/decisions/0021-terminal-in-userspace.md
--- a/design/decisions/0021-terminal-in-userspace.md
+++ b/design/decisions/0021-terminal-in-userspace.md
@@ -1,4 +1,4 @@
 ---
 status: DECIDED
 ---
-The full accounting is in [`notes/line-discipline.md`](../../notes/line-discipline.md#costs).
+The full accounting is in `nifeos/nife:notes/line-discipline.md`.
""", None),

    ("decisions: a link whose text is its stem, made a qualified path, stays quiet", """\
diff --git a/design/decisions/0021-terminal-in-userspace.md b/design/decisions/0021-terminal-in-userspace.md
--- a/design/decisions/0021-terminal-in-userspace.md
+++ b/design/decisions/0021-terminal-in-userspace.md
@@ -1,4 +1,4 @@
 ---
 status: DECIDED
 ---
-The full accounting is in [line-discipline](../../notes/line-discipline.md).
+The full accounting is in `nifeos/nife:notes/line-discipline.md`.
""", None),

    ("decisions: a link's words kept beside its qualified path, rewrapped, stays quiet (#4049)", """\
diff --git a/design/decisions/0021-terminal-in-userspace.md b/design/decisions/0021-terminal-in-userspace.md
--- a/design/decisions/0021-terminal-in-userspace.md
+++ b/design/decisions/0021-terminal-in-userspace.md
@@ -1,5 +1,5 @@
 ---
 status: DECIDED
 ---
-Every module name ships marked `Name: provisional`, as the [naming
-authority](../../notes/skills/naming-authority/SKILL.md) has a lane do.
+Every module name ships marked `Name: provisional`, as the naming
+authority (`nifeos/nife:notes/skills/naming-authority/SKILL.md`) has a lane do.
""", None),

    ("decisions: a qualified path that is not the link's resolved target fires", """\
diff --git a/design/decisions/0021-terminal-in-userspace.md b/design/decisions/0021-terminal-in-userspace.md
--- a/design/decisions/0021-terminal-in-userspace.md
+++ b/design/decisions/0021-terminal-in-userspace.md
@@ -1,4 +1,4 @@
 ---
 status: DECIDED
 ---
-The full accounting is in [`notes/line-discipline.md`](../../notes/line-discipline.md).
+The full accounting is in `nifeos/nife:design/notes/line-discipline.md`.
""", 'decisions'),

    ("decisions: a qualified path whose sentence also changed a word fires", """\
diff --git a/design/decisions/0021-terminal-in-userspace.md b/design/decisions/0021-terminal-in-userspace.md
--- a/design/decisions/0021-terminal-in-userspace.md
+++ b/design/decisions/0021-terminal-in-userspace.md
@@ -1,5 +1,5 @@
 ---
 status: DECIDED
 ---
-Every module name ships marked `Name: provisional`, as the [naming
-authority](../../notes/skills/naming-authority/SKILL.md) has a lane do.
+Every module name ships marked `Name: ratified`, as the naming
+authority (`nifeos/nife:notes/skills/naming-authority/SKILL.md`) has a lane do.
""", 'decisions'),

    ("decisions: link words dropped for a bare qualified path fire", """\
diff --git a/design/decisions/0021-terminal-in-userspace.md b/design/decisions/0021-terminal-in-userspace.md
--- a/design/decisions/0021-terminal-in-userspace.md
+++ b/design/decisions/0021-terminal-in-userspace.md
@@ -1,4 +1,4 @@
 ---
 status: DECIDED
 ---
-As the [naming authority](../../notes/skills/naming-authority/SKILL.md) has a lane do.
+As the `nifeos/nife:notes/skills/naming-authority/SKILL.md` has a lane do.
""", 'decisions'),

    ("decisions: a CLAUDE.md link retarget still fires (the ruling covered decisions only)", """\
diff --git a/CLAUDE.md b/CLAUDE.md
--- a/CLAUDE.md
+++ b/CLAUDE.md
@@ -1,1 +1,1 @@
-See [the note](notes/a.md).
+See [the note](notes/a/b.md).
""", 'decisions'),

    ("decisions: design/decisions/README.md is excluded even on a substantive edit", """\
diff --git a/design/decisions/README.md b/design/decisions/README.md
--- a/design/decisions/README.md
+++ b/design/decisions/README.md
@@ -1,1 +1,1 @@
-88. old title
+88. a completely different title
""", None),

    ("decisions: removing the retired index table from design/decisions/README.md stays quiet", """\
diff --git a/design/decisions/README.md b/design/decisions/README.md
--- a/design/decisions/README.md
+++ b/design/decisions/README.md
@@ -1,6 +1,1 @@
-## The decisions
-
-| # | Status | Decision |
-|---|---|---|
-| 1 | DECIDED | [Target architecture: aarch64](0001-target-architecture.md) |
 ## Reading
""", None),

    ("decisions: an unrelated design/ file stays quiet", """\
diff --git a/design/naming.md b/design/naming.md
--- a/design/naming.md
+++ b/design/naming.md
@@ -1,1 +1,1 @@
-old rule
+new rule
""", None),

    ("system-call-error: a method's new refusal fires (#1745's shape)", """\
diff --git a/kernel/src/system_call.rs b/kernel/src/system_call.rs
--- a/kernel/src/system_call.rs
+++ b/kernel/src/system_call.rs
@@ -1,3 +1,6 @@
 fn address_space_list(frame: &mut TrapFrame, name: u64, cursor: u64) -> Result<i64, Error> {
+    if cursor != 0 && !crate::revoke::cursor_is_ours(root, cursor) {
+        return Err(Error::BadPointer);
+    }
     Ok(0)
""", 'system-call-error'),

    ("system-call-error: an error a method stops returning fires too", """\
diff --git a/kernel/src/system_call.rs b/kernel/src/system_call.rs
--- a/kernel/src/system_call.rs
+++ b/kernel/src/system_call.rs
@@ -1,3 +1,2 @@
 fn f() -> Result<i64, Error> {
-    if x { return Err(Error::Busy); }
     Ok(0)
""", 'system-call-error'),

    ("system-call-error: a moved line, a comment, and a line with no error stay quiet", """\
diff --git a/kernel/src/system_call.rs b/kernel/src/system_call.rs
--- a/kernel/src/system_call.rs
+++ b/kernel/src/system_call.rs
@@ -1,5 +1,6 @@
-    let a = lookup(cap).ok_or(Error::InvalidCapability)?;
     let b = 2;
+    let a = lookup(cap).ok_or(Error::InvalidCapability)?;
+    // a forged cursor is refused with Error::BadPointer
+    let c = 3;
     Ok(0)
""", None),

    ("system-call-error: Error:: in a kernel file outside the dispatcher stays quiet", """\
diff --git a/kernel/src/revoke.rs b/kernel/src/revoke.rs
--- a/kernel/src/revoke.rs
+++ b/kernel/src/revoke.rs
@@ -1,1 +1,2 @@
 fn g() {}
+fn h() -> Result<(), Error> { Err(Error::Busy) }
""", None),
    ("dependency source: a first-party pin moving to its own registry release stays quiet, in every manifest that names it (nife#4947)", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-jh7110_pci_express = { git = "https://github.com/partsfoundry/jh7110_pci_express", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
+jh7110_pci_express = "0.1.0"
diff --git a/crates/machine_discovery/Cargo.toml b/crates/machine_discovery/Cargo.toml
--- a/crates/machine_discovery/Cargo.toml
+++ b/crates/machine_discovery/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-jh7110_pci_express = { git = "https://github.com/partsfoundry/jh7110_pci_express", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
+jh7110_pci_express = "0.1.0"
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,5 @@
 [[package]]
 name = "jh7110_pci_express"
 version = "0.1.0"
-source = "git+https://github.com/partsfoundry/jh7110_pci_express?rev=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "31b799be51d7ec657cb9de461ee1c9b291196af222848aa0cccdef03b7f521e1"
""", None, KnownDeps(locks=['[[package]]\nname = "jh7110_pci_express"\nversion = "0.1.0"\n'])),

    ("dependency source: a pin on the look-alike organization partsfoundry-fork is still third-party and fires (nife#4947)", """\
diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml
--- a/kernel/Cargo.toml
+++ b/kernel/Cargo.toml
@@ -1,2 +1,2 @@
 [dependencies]
-jh7110_watchdog = { git = "https://github.com/partsfoundry-fork/jh7110_watchdog", rev = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
+jh7110_watchdog = "0.1.0"
diff --git a/Cargo.lock b/Cargo.lock
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,5 @@
 [[package]]
 name = "jh7110_watchdog"
 version = "0.1.0"
-source = "git+https://github.com/partsfoundry-fork/jh7110_watchdog?rev=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "4dca777482a03121edf160b9a1dde52f1ff2fe48e6ad6b69b65f951f22645068"
""", 'dependency', KnownDeps(locks=['[[package]]\nname = "jh7110_watchdog"\nversion = "0.1.0"\n'])),
]


# (report line, a phrase its question must contain): one per rule, plus the unexamined case.
ASK_FIXTURES = [
    ("abi-surface: Cargo.lock: moho_abi aaaaaaaaaaaa -> bbbbbbbbbbbb: number SYSTEM_CALL_EXIT "
     "0 -> 9 (1 changed, 0 removed, 0 added)", "number, error, call or layout word"),
    ("dependency: fuzz/Cargo.toml: brand_new 1.0", "taking `brand_new 1.0` as a dependency"),
    ("format-crate: crates/network_time_protocol/src/lib.rs: // the offset",
     "the bytes of `network_time_protocol`'s format"),
    ("spawnproto: crates/grant_plan/src/spawn_protocol.rs: pub const SLOT: u64 = 2;", "spawn-protocol"),
    ("decisions: design/decisions/0088-needs-architect-as-a-check.md: **What.**",
     "this edit to §88 (needs architect as a check)"),
    ("decisions: AGENTS.md: (AGENTS.md changed)", "this edit to AGENTS.md"),
    ("decisions: CLAUDE.md: (CLAUDE.md changed)", "this edit to CLAUDE.md"),
    ("decisions: design/decisions/0088-needs-architect-as-a-check.md: (renamed to notes/a.md)",
     "this move of §88 (needs architect as a check) (renamed to notes/a.md)?"),
    ("system-call-error: kernel/src/system_call.rs: return Err(Error::BadPointer);", "which error"),
    ("unexamined: no base to diff against, so no rule read this pull request", "could not read"),
    ("dependency: kernel/Cargo.toml: bar no longer from " + OUR_PIN + ", " + REGISTRY_RELEASE_DOUBT,
     "move to that crate's own registry release"),
    ("dependency: kernel/Cargo.toml: bar from git \"https://example.com/bar\", " + MOVE_AWAY,
     "move away from our crate"),
]


def selftest():
    bad = []
    asked = {line.split(':')[0] for line, _w in ASK_FIXTURES}
    for rule in [r.__name__[len('rule_'):].replace('_', '-') for r in RULES] + [
            'dependency', 'format-crate']:
        if rule not in asked or rule not in QUESTIONS or rule not in WHY_ONE_WAY \
                or rule not in RELEASED_BY:
            bad.append(f"rule {rule} lacks a question, a why, a release, or an ask fixture")
    for line, want in ASK_FIXTURES:
        got = ask(line)
        ok = want in got
        print(f"  {'ok  ' if ok else 'FAIL'}  ask: {line.split(':')[0]} states its question")
        if not ok:
            bad.append(f"ask {line!r}: wanted {want!r} in {got!r}")
    # pinned_dependencies: a full-commit or release-tag first-party pin counts; a branch pin, a
    # non-release tag or a third party does not.
    got = pinned_dependencies([
        '[dependencies]\n'
        'a = { version = "0.1.0", git = "https://github.com/partsfoundry/a", rev = "' + 'a' * 40 + '" }\n'
        'b = { git = "https://github.com/partsfoundry/b", branch = "main" }\n'
        'c = { git = "https://github.com/other/c", rev = "' + 'c' * 40 + '" }\n'
        'd = { version = "0.2.0", git = "https://github.com/partsfoundry/d", tag = "v0.2.0" }\n'
        'e = { git = "https://github.com/partsfoundry/e", tag = "nightly" }\n'])
    ok = got == {'a': [('https://github.com/partsfoundry/a', 'a' * 40)],
                 'd': [('https://github.com/partsfoundry/d', 'v0.2.0')]}
    print(f"  {'ok  ' if ok else 'FAIL'}  pins: only a first-party git dependency at a full commit or release tag is read")
    if not ok:
        bad.append(f"pinned_dependencies: {got!r}")
    # pinned_dependencies reads a pin written as a table of its own, as cargo does.
    # KnownDeps holds the base's line reading too, so a line the head adds unchanged is known in
    # either form.
    known = KnownDeps(manifests=['[dependencies]\nx = { workspace = true }\n'])
    ok = {('x', '{ workspace = true }'), ('x', repr([('workspace', 'True')]))} <= known.pairs
    # parse_diff keeps an added line starting ++ and drops a CRLF line's carriage return.
    files = parse_diff('diff --git a/x b/x\r\n--- a/x\r\n+++ b/x\r\n@@ -1 +1,2 @@\r\n a\r\n+++ b\r\n')
    ok = ok and files[0]['lines'] == [(' ', 'a'), ('+', '++ b')]
    print(f"  {'ok  ' if ok else 'FAIL'}  readers: KnownDeps reads both ways, parse_diff reads lines as git writes them")
    if not ok:
        bad.append(f"readers: {known.pairs!r} {files!r}")
    # A crate moved from our pin to crates.io is asked once, in its manifest, not again in the lock.
    pin = 'git = "https://github.com/partsfoundry/bar", rev = "' + 'a' * 40 + '"'
    got = drop_lock_echoes(evaluate(
        'diff --git a/Cargo.toml b/Cargo.toml\n--- a/Cargo.toml\n+++ b/Cargo.toml\n'
        '@@ -1,2 +1,2 @@\n [dependencies]\n-bar = { version = "0.1", ' + pin + ' }\n'
        '+bar = "0.1"\n'
        'diff --git a/Cargo.lock b/Cargo.lock\n--- a/Cargo.lock\n+++ b/Cargo.lock\n'
        '@@ -1,4 +1,4 @@\n [[package]]\n name = "bar"\n version = "0.1.0"\n'
        '-source = "git+https://github.com/partsfoundry/bar?rev=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"\n+source = "registry+https://github.com/rust-lang/crates.io-index"\n',
        KnownDeps(locks=['[[package]]\nname = "bar"\nversion = "0.1.0"\n'])))
    # No checksum in the lock, so the rule cannot prove the release and asks, naming its doubt.
    ok = [(path, detail) for rule, path, detail in got if rule == 'dependency'] == [
        ('Cargo.toml', 'bar no longer from ' + OUR_PIN + ', ' + REGISTRY_RELEASE_DOUBT)]
    print(f"  {'ok  ' if ok else 'FAIL'}  sources: a crate leaving our pin for crates.io is asked once")
    if not ok:
        bad.append(f"one ask per move: {got!r}")
    # The same change in two manifests is one question, once per package (nife#4947).
    both = ('diff --git a/kernel/Cargo.toml b/kernel/Cargo.toml\n'
            '--- a/kernel/Cargo.toml\n+++ b/kernel/Cargo.toml\n@@ -1,1 +1,3 @@\n'
            ' [dependencies]\n+\n+brand_new = "1.0"\n'
            'diff --git a/crates/machine_discovery/Cargo.toml b/crates/machine_discovery/Cargo.toml\n'
            '--- a/crates/machine_discovery/Cargo.toml\n'
            '+++ b/crates/machine_discovery/Cargo.toml\n@@ -1,1 +1,3 @@\n'
            ' [dependencies]\n+\n+brand_new = "1.0"\n')
    got = drop_manifest_echoes(evaluate(both))
    ok = got == [('dependency', 'kernel/Cargo.toml', 'brand_new 1.0')]
    print(f"  {'ok  ' if ok else 'FAIL'}  sources: one package named in two manifests is asked once")
    if not ok:
        bad.append(f"one ask per package: {got!r}")
    # A pull request that already carries either label is answered: nothing is read (nife#4947).
    for label in ('architect-ruled', 'held-by-lane'):
        got = evaluate_against('no-such-main', 'no-such-head', labels=[label])
        ok = got == ([], [])
        print(f"  {'ok  ' if ok else 'FAIL'}  labels: {label} means the question is answered")
        if not ok:
            bad.append(f"label {label}: {got!r}")
    # A source finding stands beside a version finding on the same name, so the question names it.
    got = source_changes('[dependencies]\nx = { version = "2", git = "https://example.com/x" }\n',
                         '[dependencies]\nx = "1"\n', 'Cargo.toml')
    ok = got == ['x from git "https://example.com/x"']
    print(f"  {'ok  ' if ok else 'FAIL'}  sources: a git source is named beside a version change")
    if not ok:
        bad.append(f"source_changes: {got!r}")
    # One that does not parse adds nothing, so its pin fetches nothing and rule 3 fires.
    got = pinned_dependencies(['[dependencies.a]\ngit = "https://github.com/partsfoundry/a"\n'
                               'rev = "' + 'a' * 40 + '"\n',
                               'm = { a = 1,, }\n[dependencies.b]\ngit = "https://github.com/partsfoundry/b"\n'
                               'rev = "' + 'b' * 40 + '"\n'])
    ok = got == {'a': [('https://github.com/partsfoundry/a', 'a' * 40)]}
    print(f"  {'ok  ' if ok else 'FAIL'}  pins: a pin in a table of its own is read, one that does not parse is not")
    if not ok:
        bad.append(f"pinned_dependencies table: {got!r}")
    # _fetch_crate_constants over a real repository: the package found by name in a subdirectory,
    # a wrong name or a bad revision refused.
    import tempfile
    with tempfile.TemporaryDirectory() as tmp:
        def sh(*args):
            return subprocess.run(['git', '-C', tmp, '-c', 'user.name=t', '-c', 'user.email=t@t',
                                   *args], capture_output=True, text=True)
        sh('init', '-q')
        os.makedirs(f'{tmp}/ladder/src')
        open(f'{tmp}/ladder/Cargo.toml', 'w').write('[package]\nname = "ladder"\nauthors = ["a"]\n')
        open(f'{tmp}/ladder/src/lib.rs', 'w').write('pub const VERSION: u32 = 1;\n')
        os.makedirs(f'{tmp}/aaa/src')
        open(f'{tmp}/aaa/Cargo.toml', 'w').write('[package]\nname = "aaa"\n[lib]\nname = "ladder"\n')
        open(f'{tmp}/aaa/src/lib.rs', 'w').write('pub const VERSION: u32 = 9;\n')
        sh('add', '-A')
        sh('commit', '-q', '-m', 'x')
        rev = sh('rev-parse', 'HEAD').stdout.strip()
        got = _fetch_crate_constants(tmp, rev, 'ladder')
        ok = got is not None and got[0] == _const_keys(['pub const VERSION: u32 = 1;'], 'src/lib.rs')
        ok = ok and _fetch_crate_constants(tmp, rev, 'other') is None
        ok = ok and _fetch_crate_constants(tmp, '0' * 40, 'ladder') is None
        print(f"  {'ok  ' if ok else 'FAIL'}  pins: a pinned crate is read by package name, a bad pin is refused")
        if not ok:
            bad.append(f"_fetch_crate_constants: {got!r}")
        # BaseTree: every path listed, both manifests read once, and a second revision reads only
        # the blob it changed.
        open(f'{tmp}/aaa/Cargo.toml', 'a').write('[dependencies.brand_new]\nversion = "1.0"\n')
        sh('commit', '-q', '-am', 'y')
        rev2 = sh('rev-parse', 'HEAD').stdout.strip()
        cwd = os.getcwd()
        os.chdir(tmp)
        try:
            blobs = {}
            first = BaseTree(rev, blobs)
            read = len(blobs)
            second = BaseTree(rev2, blobs)
            known = known_deps_from_git(rev2, second)
        finally:
            os.chdir(cwd)
        ok = (sorted(first.names) == ['aaa/Cargo.toml', 'aaa/src/lib.rs', 'ladder/Cargo.toml',
                                      'ladder/src/lib.rs']
              and len(first.manifests) == 2 and read == 2 and len(blobs) == 3
              and known.has('brand_new', '1.0') and not known.has('brand_new', '2.0'))
        print(f"  {'ok  ' if ok else 'FAIL'}  base tree: read once, a dependency in a table of its own known")
        if not ok:
            bad.append(f"BaseTree: {first.names!r} {read} {len(blobs)}")
        # The checkout cannot hide a change from the diff: a `.gitattributes` the head adds marks
        # the manifest binary, and the local configuration drops prefixes and submodule commits.
        open(f'{tmp}/.gitattributes', 'w').write('Cargo.toml -diff\naaa/Cargo.toml -diff\n')
        open(f'{tmp}/aaa/Cargo.toml', 'a').write('[dependencies.evil]\ngit = "https://example.com/evil"\n')
        sh('add', '-A')
        sh('commit', '-q', '-m', 'z')
        sh('update-index', '--add', '--cacheinfo', f'160000,{rev},vendor/up')
        sh('commit', '-q', '-m', 'w')
        for key, value in (('diff.noprefix', 'true'), ('diff.ignoreSubmodules', 'all'),
                           ('diff.submodule', 'log'), ('diff.external', 'false'),
                           ('color.ui', 'always'), ('diff.srcPrefix', 'x/'),
                           ('diff.dstPrefix', 'y/'), ('diff.relative', 'true')):
            sh('config', key, value)
        rev3 = sh('rev-parse', 'HEAD').stdout.strip()
        os.chdir(tmp)
        try:
            result = evaluate_against(rev2, rev3)
        finally:
            os.chdir(cwd)
        paths = sorted({path for rule, path, _d in (result[0] if result else []) if rule == 'dependency'})
        ok = paths == ['aaa/Cargo.toml', 'vendor/up']
        print(f"  {'ok  ' if ok else 'FAIL'}  dependency source: the checkout's attributes and settings do not hide a change")
        if not ok:
            bad.append(f"evaluate_against under hostile settings: {result!r}")
        # The base's pins reach rule 1 from its manifests and its locks, by `--against` and by
        # `--base-rev`. A pin the base has reads no table, so this uses no network.
        os.makedirs(f'{tmp}/c_library')
        with open(f'{tmp}/c_library/Cargo.toml', 'w') as handle:
            handle.write(f'[dependencies]\n{_abi_line(ABI_OLD)}\n')
        with open(f'{tmp}/Cargo.lock', 'w') as handle:
            handle.write(_abi_package('', ABI_NEW, version='0.2.0'))
        sh('add', 'c_library/Cargo.toml', 'Cargo.lock')
        sh('commit', '-q', '-m', 'pins')
        pinned_base = sh('rev-parse', 'HEAD').stdout.strip()
        os.makedirs(f'{tmp}/crates/new')
        with open(f'{tmp}/crates/new/Cargo.toml', 'w') as handle:
            handle.write(f'[dependencies]\n{_abi_line(ABI_OLD)}\n')
        sh('add', 'crates/new/Cargo.toml')
        sh('commit', '-q', '-m', 'second crate')
        second_crate = sh('rev-parse', 'HEAD').stdout.strip()
        os.chdir(tmp)
        stdin, printed = sys.stdin, io.StringIO()
        try:
            sources = abi_pins_from_git(pinned_base).sources
            result = evaluate_against(pinned_base, second_crate)
            sys.stdin = io.StringIO(sh(*DIFF_COMMAND, pinned_base, second_crate).stdout)
            with contextlib.redirect_stdout(printed):
                code = main(['--base-rev', pinned_base])
        finally:
            sys.stdin = stdin
            os.chdir(cwd)
        for name, got, want in (
                ('abi: the base\'s pins are read from its manifests and locks',
                 sources, {ABI_OLD, ABI_NEW}),
                ('abi: --against gives the rule the base\'s pins', result, ([], [])),
                ('abi: --base-rev gives the rule the base\'s pins',
                 (code, printed.getvalue()), (1, ''))):
            ok = got == want
            print(f"  {'ok  ' if ok else 'FAIL'}  {name}")
            if not ok:
                bad.append(f"{name}: wanted {want!r}, got {got!r}")
    # The cited line: a file fires on its earliest unpaired line, and a new statement is cited in
    # its own file, not a moved one another file took the partner of.
    cited = [(path, detail) for _r, path, detail in evaluate('''\
diff --git a/crates/nifefs/src/a.rs b/crates/nifefs/src/a.rs
--- a/crates/nifefs/src/a.rs
+++ b/crates/nifefs/src/a.rs
@@ -1,1 +1,4 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
+/// The crc sits at offset 12.
+pub struct Trailer { crc: u32 }
+pub const VERSION: u32 = 2;
diff --git a/crates/nifefs/src/b.rs b/crates/nifefs/src/b.rs
--- a/crates/nifefs/src/b.rs
+++ b/crates/nifefs/src/b.rs
@@ -1,3 +1,3 @@
 pub const MAGIC: [u8; 8] = *b"CRKR0002";
-/// The flags sit at offset 12.
-pub struct Header { flags: u32 }
+/// The flags sit at offset 12.
+pub struct FileHeader { flags: u32 }
''')]
    ok = cited == [('crates/nifefs/src/a.rs', '/// The crc sits at offset 12.')]
    print(f"  {'ok  ' if ok else 'FAIL'}  format-crate: a file cites its earliest unpaired line, in its own file")
    if not ok:
        bad.append(f"format-crate cited line: {cited!r}")
    # _fetch_crate_constants against GitHub, the network stubbed: a private repository answers only
    # a fetch that carries gh's credentials, as GitHub answers an unauthenticated one with 401. The
    # stub serves the fetch from a local repository and passes every other git call through.
    with tempfile.TemporaryDirectory() as tmp:
        def sh(*args):
            return subprocess.run(['git', '-C', tmp, '-c', 'user.name=t', '-c', 'user.email=t@t',
                                   *args], capture_output=True, text=True)
        sh('init', '-q')
        os.makedirs(f'{tmp}/src')
        open(f'{tmp}/Cargo.toml', 'w').write('[package]\nname = "private_ladder"\n')
        open(f'{tmp}/src/lib.rs', 'w').write('pub const VERSION: u32 = 3;\n')
        sh('add', '-A')
        sh('commit', '-q', '-m', 'x')
        rev = sh('rev-parse', 'HEAD').stdout.strip()
        private = 'https://github.com/partsfoundry/private_ladder'
        fetches = []   # for each fetch: (its URL is the private one, it carries gh's credentials)

        real_run = subprocess.run

        def carries(argv, flags):
            return any(tuple(argv[i:i + len(flags)]) == flags for i in range(len(argv)))

        def github(argv, **kwargs):
            if 'fetch' in argv:
                authenticated = carries(argv, GITHUB_CREDENTIALS)
                fetches.append((private in argv, authenticated or 'credential.helper=' in argv))
                if private in argv and not authenticated:
                    return subprocess.CompletedProcess(argv, 128, '', 'fatal: Authentication failed')
                argv = [tmp if a == private else a for a in argv]
            return real_run(argv, **kwargs)
        subprocess.run = github
        try:
            got = _fetch_crate_constants(private, rev, 'private_ladder')
            local = _fetch_crate_constants(tmp, rev, 'private_ladder')
        finally:
            subprocess.run = real_run
        ok = (got is not None and local is not None and fetches == [(True, True), (False, False)]
              and got[0] == _const_keys(['pub const VERSION: u32 = 3;'], 'src/lib.rs'))
        # And git, given those flags, asks gh alone: a stub gh first on PATH answers, and a helper
        # the machine's own configuration names is never asked.
        os.makedirs(f'{tmp}/bin')
        open(f'{tmp}/bin/gh', 'w').write('#!/bin/sh\ncat >/dev/null\n'
                                         '[ "$*" = "auth git-credential get" ] || exit 0\n'
                                         'printf "username=x-access-token\\npassword=from-gh\\n"\n')
        os.chmod(f'{tmp}/bin/gh', 0o755)
        open(f'{tmp}/global', 'w').write('[credential]\n\thelper = "!f() { echo username=decoy; echo password=decoy; }; f"\n')
        env = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}
        env.update(PATH=f'{tmp}/bin:' + env.get('PATH', ''), GIT_CONFIG_GLOBAL=f'{tmp}/global',
                   GIT_CONFIG_NOSYSTEM='1', GIT_TERMINAL_PROMPT='0')
        fill = real_run(['git', *GITHUB_CREDENTIALS, 'credential', 'fill'], capture_output=True,
                        text=True, env=env,
                        input='protocol=https\nhost=github.com\npath=partsfoundry/private_ladder\n\n')
        ok = ok and 'password=from-gh' in fill.stdout.splitlines()
        print(f"  {'ok  ' if ok else 'FAIL'}  pins: a private crate on GitHub is fetched with gh's credentials")
        if not ok:
            bad.append(f"_fetch_crate_constants private: {got!r}, fetches {fetches!r}, fill {fill.stdout!r}")
    # keep_common: #3416's criss-cross, a decision file only main changed shows from one base only.
    runs = [[('decisions', 'design/decisions/0004-kernel-shape.md', 'x'),
             ('format-crate', 'crates/a/src/lib.rs', 'y')],
            [('format-crate', 'crates/a/src/lib.rs', 'y')]]
    got = keep_common(runs)
    ok = got == [('format-crate', 'crates/a/src/lib.rs', 'y')]
    print(f"  {'ok  ' if ok else 'FAIL'}  against: a finding one merge base lacks is main's, not the PR's")
    if not ok:
        bad.append(f"keep_common: {got!r}")
    # drop_ruled: #3450 carries #3434's ruled §130 edit byte for byte, and an edit of its own to another decision.
    blobs = {('H', 'd/130.md'): 'new130', ('R', 'd/130.md'): 'new130', ('B', 'd/130.md'): 'old130',
             ('RB', 'd/130.md'): 'old130', ('H', 'd/4.md'): 'new4', ('R', 'd/4.md'): 'old4',
             ('B', 'd/4.md'): 'old4', ('RB', 'd/4.md'): 'old4',
             ('H2', 'd/130.md'): 'newer130', ('H3', 'd/4.md'): 'old4'}
    blob = lambda rev, path: blobs.get((rev, path))
    found = [('decisions', 'd/130.md', 'a'), ('decisions', 'd/4.md', 'b')]
    kept, covered = drop_ruled(found, 'H', 'B', [('3434', 'R', ['RB'])], blob)
    ok = kept == [('decisions', 'd/4.md', 'b')] and covered == [('decisions', 'd/130.md', '3434')]
    print(f"  {'ok  ' if ok else 'FAIL'}  ruled: #3450's carried §130 edit is covered by #3434's ruling")
    if not ok:
        bad.append(f"drop_ruled #3450: {kept!r} {covered!r}")
    kept, _c = drop_ruled(found[:1], 'H2', 'B', [('3434', 'R', ['RB'])], blob)
    ok = kept == found[:1]
    print(f"  {'ok  ' if ok else 'FAIL'}  ruled: the ruled file changed any further still fires")
    if not ok:
        bad.append(f"drop_ruled changed further: {kept!r}")
    kept, covered = drop_ruled(found[1:], 'R', 'B', [('3434', 'H3', ['RB'])], blob)
    ok = kept == found[1:] and not covered
    print(f"  {'ok  ' if ok else 'FAIL'}  ruled: a file whose contents this diff leaves alone is not covered")
    if not ok:
        bad.append(f"ruled: a file whose contents this diff leaves alone is not covered: {kept!r} {covered!r}")
    # One finding per instructions file or rename, whatever shape git gives the change.
    for name, diff_text, want in (
            ('decisions: AGENTS.md renamed away is asked about by its own name',
             'diff --git a/AGENTS.md b/notes/agents.md\nsimilarity index 100%\n'
             'rename from AGENTS.md\nrename to notes/agents.md\n',
             [('decisions', 'AGENTS.md', '(AGENTS.md changed)')]),
            ('decisions: CLAUDE.md turned from a link into a file is asked about once',
             'diff --git a/CLAUDE.md b/CLAUDE.md\ndeleted file mode 120000\n'
             '--- a/CLAUDE.md\n+++ /dev/null\n@@ -1 +0,0 @@\n-AGENTS.md\n'
             '\\ No newline at end of file\n'
             'diff --git a/CLAUDE.md b/CLAUDE.md\nnew file mode 100644\n'
             '--- /dev/null\n+++ b/CLAUDE.md\n@@ -0,0 +1 @@\n+new sentence\n',
             [('decisions', 'CLAUDE.md', '(CLAUDE.md changed)')]),
            ('decisions: a decision moved out is named with its new path',
             'diff --git a/design/decisions/0088-needs-architect-as-a-check.md '
             'b/notes/0088-needs-architect-as-a-check.md\nsimilarity index 100%\n'
             'rename from design/decisions/0088-needs-architect-as-a-check.md\n'
             'rename to notes/0088-needs-architect-as-a-check.md\n',
             [('decisions', 'design/decisions/0088-needs-architect-as-a-check.md',
               '(renamed to notes/0088-needs-architect-as-a-check.md)')]),
            ('decisions: a decision renamed inside design/decisions/ is named at its head path',
             'diff --git a/design/decisions/0088-needs-architect-as-a-check.md '
             'b/design/decisions/0089-a-renamed-decision.md\nsimilarity index 100%\n'
             'rename from design/decisions/0088-needs-architect-as-a-check.md\n'
             'rename to design/decisions/0089-a-renamed-decision.md\n',
             [('decisions', 'design/decisions/0089-a-renamed-decision.md',
               '(renamed from design/decisions/0088-needs-architect-as-a-check.md)')]),
            ('decisions: a decision renamed with its text changed says so',
             'diff --git a/design/decisions/0088-needs-architect-as-a-check.md '
             'b/design/decisions/0089-a-renamed-decision.md\nsimilarity index 90%\n'
             'rename from design/decisions/0088-needs-architect-as-a-check.md\n'
             'rename to design/decisions/0089-a-renamed-decision.md\n'
             '--- a/design/decisions/0088-needs-architect-as-a-check.md\n'
             '+++ b/design/decisions/0089-a-renamed-decision.md\n@@ -1,3 +1,3 @@\n'
             ' # Title\n \n-The limit is 4 pages.\n+The limit is 400 pages.\n',
             [('decisions', 'design/decisions/0089-a-renamed-decision.md',
               '(renamed from design/decisions/0088-needs-architect-as-a-check.md, '
               'and its text changed)')])):
        got = evaluate(diff_text)
        ok = got == want
        print(f"  {'ok  ' if ok else 'FAIL'}  {name}")
        if not ok:
            bad.append(f"{name}: wanted {want!r}, got {got!r}")
    # One move of the pin over three manifests and a lock is one question.
    bump = ''.join(_abi_manifest(_abi_line(ABI_NEW), _abi_line(ABI_OLD), path)
                   for path in ('a/Cargo.toml', 'b/Cargo.toml', 'c/Cargo.toml'))
    bump += _abi_lock(_abi_package('-', ABI_OLD) + _abi_package('+', ABI_NEW))
    got = drop_manifest_echoes(evaluate(
        bump, abi=_stub_abi(ABI_TABLE_TEXT.replace('EXIT = 0', 'EXIT = 9'))))
    ok = got == [('abi-surface', 'a/Cargo.toml',
                  'moho_abi aaaaaaaaaaaa -> bbbbbbbbbbbb: number SYSTEM_CALL_EXIT 0 -> 9 '
                  '(1 changed, 0 removed, 0 added)')]
    print(f"  {'ok  ' if ok else 'FAIL'}  abi: one move over three manifests and a lock is asked once")
    if not ok:
        bad.append(f"abi: one ask per move: {got!r}")
    # AbiTables over a real repository: only a commit on main's first-parent line is read.
    with tempfile.TemporaryDirectory() as tmp:
        def sh(*args):
            return subprocess.run(['git', '-C', tmp, '-c', 'user.name=t', '-c', 'user.email=t@t',
                                   *args], capture_output=True, text=True)

        def commit(table, name):
            with open(f'{tmp}/{ABI_TABLE}', 'w') as handle:
                handle.write(table)
            open(f'{tmp}/{name}', 'w').close()
            sh('add', '-A')
            sh('commit', '-q', '-m', name)
            return sh('rev-parse', 'HEAD').stdout.strip()
        sh('init', '-q', '-b', 'main')
        on_main = commit(ABI_TABLE_TEXT, 'first')
        sh('checkout', '-q', '-b', 'other')
        elsewhere = commit(ABI_TABLE_TEXT, 'elsewhere')
        sh('checkout', '-q', '-b', 'side', 'main')
        merged = commit(ABI_TABLE_TEXT, 'merged')
        sh('checkout', '-q', 'main')
        sh('merge', '-q', '--no-ff', '-m', 'merge', 'side')
        nonsense = commit('nonsense\n', 'last')
        tables = AbiTables(tmp)
        got = [tables(r) for r in (on_main, elsewhere, merged, '0' * 40, nonsense)]
        ok = got == [(parse_abi_table(ABI_TABLE_TEXT), None), (None, ABI_NOT_ON_MAIN),
                     (None, ABI_NOT_ON_MAIN), (None, ABI_NOT_ON_MAIN), (None, ABI_NO_TABLE)]
        print(f"  {'ok  ' if ok else 'FAIL'}  abi tables: a table is read from main's first-parent line alone")
        if not ok:
            bad.append(f"AbiTables: {got!r}")
        real_run = subprocess.run
        fetches, slow = [], []   # each fetch run; the git command that is to time out

        def counted(argv, **kwargs):
            if 'fetch' in argv:
                fetches.append(argv)
            if slow and slow[0] in argv:
                raise subprocess.TimeoutExpired(argv, kwargs.get('timeout'))
            return real_run(argv, **kwargs)
        subprocess.run = counted
        try:
            nowhere = AbiTables(f'{tmp}/nowhere')
            got = [nowhere(on_main), nowhere(on_main)]
            once = len(fetches)
            slow[:] = ['fetch']
            got.append(AbiTables(tmp)(on_main))
            slow[:] = ['show']
            got.append(AbiTables(tmp)(on_main))
        finally:
            subprocess.run = real_run
        ok = got == [(None, ABI_NOT_FETCHED)] * 3 + [(None, ABI_NO_TABLE)] and once == 1
        print(f"  {'ok  ' if ok else 'FAIL'}  abi tables: a failed or slow fetch and a slow read give their reasons")
        if not ok:
            bad.append(f"AbiTables failures: {got!r}, {once} fetches")
    # parse_abi_table refuses a table it cannot trust, and drops a free-text reason.
    got = [parse_abi_table(ABI_TABLE_TEXT + 'number SYSTEM_CALL_EXIT = 0\n'),
           parse_abi_table(ABI_TABLE_TEXT.replace('version: 2.0\n', '')),
           parse_abi_table(ABI_TABLE_TEXT.replace('SYSTEM_CALL_', 'OTHER_'))]
    reasoned = parse_abi_table(ABI_TABLE_TEXT.replace('as recorded', 'a = b'))
    ok = got == [None] * 3 and reasoned == parse_abi_table(ABI_TABLE_TEXT) is not None
    print(f"  {'ok  ' if ok else 'FAIL'}  abi tables: a table this rule cannot trust is refused")
    if not ok:
        bad.append(f"parse_abi_table: {got!r} {reasoned!r}")
    # The head's text for a source is not repeated in the finding.
    got = [f'{rule}: {path}: {detail}' for rule, path, detail in evaluate(
        _abi_manifest('moho_abi = { git = "https://example.com/x\\nunexamined: y" }'),
        abi=_stub_abi()) if rule == 'abi-surface']
    ok = len(got) == 1 and not any(s in got[0] for s in ('\n', 'example.com', 'unexamined:'))
    print(f"  {'ok  ' if ok else 'FAIL'}  abi: the head's text for a source is not repeated")
    if not ok:
        bad.append(f"abi head text: {got!r}")
    # stale_rule_paths, on a small tree of its own and then on this one.
    with tempfile.TemporaryDirectory() as tmp:
        for directory in ('kept', 'empty'):
            os.mkdir(os.path.join(tmp, directory))
        for file in ('AGENTS.md', 'kept/file'):
            with open(os.path.join(tmp, file), 'w') as handle:
                handle.write('text\n')
        os.symlink('AGENTS.md', os.path.join(tmp, 'CLAUDE.md'))
        absent = ' is not in the tree; point the rule at where it went'
        for name, paths, departed, want in (
                ('paths: a link that leads to another named path passes',
                 ('AGENTS.md', 'CLAUDE.md', 'kept/'), {}, []),
                ('paths: a link that leads to a path no rule names fails',
                 ('CLAUDE.md',), {}, ['CLAUDE.md is a link to AGENTS.md, which no rule names']),
                ('paths: an absent path, an empty directory and a directory for a file fail',
                 ('gone.md', 'gone/', 'empty/', 'kept'), {},
                 [p + absent for p in ('gone.md', 'gone/', 'empty/', 'kept')]),
                ('paths: a departed path that is in the tree fails',
                 (), {'kept/': 'elsewhere', 'gone/': 'elsewhere'},
                 ['kept/ is in the tree, and DEPARTED_PATHS says it left for elsewhere'])):
            got = stale_rule_paths(tmp, paths, departed)
            ok = got == want
            print(f"  {'ok  ' if ok else 'FAIL'}  {name}")
            if not ok:
                bad.append(f"{name}: wanted {want!r}, got {got!r}")
    got = stale_rule_paths(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    print(f"  {'ok  ' if not got else 'FAIL'}  paths: every path the rules name is in this tree")
    bad.extend(got)
    for name, diff_text, want_rule, *rest in FIXTURES:
        got = evaluate(diff_text, *rest)
        got_rules = {r for r, _p, _d in got}
        ok = (want_rule in got_rules) if want_rule else (not got_rules)
        print(f"  {'ok  ' if ok else 'FAIL'}  {name}")
        if not ok:
            bad.append(f"{name}: wanted {want_rule!r}, got {sorted(got_rules)!r}")
    print(f"  {'ok  ' if not ABI_UNCALLED else 'FAIL'}  abi: a pin the base has reads no table")
    if ABI_UNCALLED:
        bad.append(f"abi: tables were read for a pin the base has: {ABI_UNCALLED!r}")
    print()
    if bad:
        for b in bad:
            print(f"architect-label-rules: selftest: {b}", file=sys.stderr)
        return 1
    print(f"architect-label-rules: {len(FIXTURES)} fixtures, every rule fires and every "
          f"near-miss stays quiet; {len(ASK_FIXTURES)} findings each state their question")
    return 0


USAGE = (
    "usage: python3 helpers/architect-label-rules.py [--selftest]\n"
    "  --selftest   run the fixtures above; no stdin, no network\n"
    "  --base-rev REV   with a diff on stdin: rule 2 skips a dependency REV already has\n"
    "  --against MAIN HEAD [--ruled N:REV]... [--label NAME]...\n"
    "               diff HEAD from every merge base with MAIN itself (no stdin), print what every\n"
    "               base yields less what the ruled pull request N at REV already carries; a PR\n"
    "               whose --label is architect-ruled or held-by-lane yields nothing; exits 4 when\n"
    "               MAIN and HEAD share no merge base\n"
    "  --ask        read this tool's own report on stdin, print each finding's question for an architect\n"
    "  --diff-command   print the git diff command whose output the rules read (add BASE HEAD)\n"
    "  (no args)    read a unified diff on stdin, print each rule that fired, "
    "exit 0 if any did"
)


def main(argv):
    if argv and argv[0] == '--selftest':
        return selftest()
    if argv == ['--ask']:
        print(ask(sys.stdin.read()))
        return 0
    if argv == ['--diff-command']:
        print(shlex.join(['git', *DIFF_COMMAND]))
        return 0
    if len(argv) >= 3 and argv[0] == '--against':
        ruled, labels, rest = [], [], argv[3:]
        while rest:
            if rest[:1] == ['--ruled'] and len(rest) >= 2 and ':' in rest[1]:
                number, _, rev = rest[1].partition(':')
                ruled.append((number, rev))
            elif rest[:1] == ['--label'] and len(rest) >= 2:
                labels.append(rest[1])
            else:
                break
            rest = rest[2:]
        if rest:
            print(USAGE, file=sys.stderr)
            return 2
        result = evaluate_against(argv[1], argv[2], ruled, labels)
        if result is None:
            print(f"architect-label-rules: {argv[1]} and {argv[2]} share no merge base",
                  file=sys.stderr)
            return 4
        matches, covered = result
        for rule, path, by in covered:
            print(f"architect-label-rules: {rule} on {path} is covered by #{by}'s ruling",
                  file=sys.stderr)
        for rule, path, detail in matches:
            print(f"{rule}: {path}: {detail}")
        return 0 if matches else 1
    known = abi = None
    if len(argv) == 2 and argv[0] == '--base-rev':
        tree = BaseTree(argv[1])
        known = known_deps_from_git(argv[1], tree)
        abi = abi_pins_from_git(argv[1], tree)
    elif argv:
        print(USAGE, file=sys.stderr)
        return 2
    diff_text = sys.stdin.read()
    matches = drop_manifest_echoes(drop_lock_echoes(evaluate(diff_text, known, abi=abi)))
    for rule, path, detail in matches:
        print(f"{rule}: {path}: {detail}")
    return 0 if matches else 1


if __name__ == '__main__':
    try:
        sys.exit(main(sys.argv[1:]))
    except Exception:
        import traceback
        traceback.print_exc()
        sys.exit(3)
