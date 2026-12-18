# The installed-programs table, line by line

`crates/installed_programs` holds what is installed, as a table that is never edited, only
succeeded (§208 (installing a package is granting it, and the installed programs are versioned)).
[packages.md](https://github.com/nifeos/record/blob/main/notes/packages.md) has where it sits in install, remove and rollback. This page is the
format the crate reads and writes.

## A generation

A generation is a text file that is never rewritten. Install and remove write the next generation,
and a one-line `current` names the live one, so a rollback rewrites one line, as a Nix profile
does. A generation holds three kinds of line:

```text
<digest> <program> <version> <package> <manager>   a row: what is installed, and who installed it
default <program> <digest>                         the pointer: what the bare word runs
answered console                                   how the answer was given
```

Any malformed line makes the whole table unreadable. A half-parsed table would vouch for whatever
survived.

## Rows key on the digest

A `<digest>` is `sha256:<64 hex>`, as `measured_boot::digest_text` writes it. Rows key on the
digest, which is the packager's attestation; `program`, `version` and `package` are labels. A
rebuild claiming a live version is a second, visible row, and two versions coexist.

There is no architecture column, because the digest is of target-specific bytes. There is no clock
either; the generation index orders.

The default pointer lives in the generation file, so a rollback restores it too, and every install
moves it. An owner's vouch has version `-` (`NO_VERSION`), claims no name (§229 (how a bare name at
the prompt reaches an installed program)) and never writes a pointer.

## Grant lines

A generation holds no `grant` line. Installing or vouching grants the program's whole manifest
(decision 339, F1 A of 2026-12-13), so the table records rows and the `answered` line and nothing
about what a program may hold. An older generation did record the owner's grants; the reader
accepts any line that begins `grant ` and skips it without checking it, so a rollback across the
change reads such a generation clean.

A program's asks are its `MANIFEST` note's network, service and zones, and the owner-granted fields
its `OWNER_GRANTS` note names: `reboot`, `sync`, `installer`, `catalog`, `index_store`,
`activation_directory` and `console_input`. `jig install` and `vouch` list them before the yes,
the owner-granted fields and the root zone in capitals (decision 339, F2 A and F3 A).

A delegated rollback (`jig rollback --within <approval>`) reads each restored row's asks from the
program's stored bytes, `packages/<package>/<version>/<program>`, with `program_asks`, and refuses
any ask the approval does not allow. A stored file that will not open or read, or whose note is
unreadable, refuses the rollback.

## The answered line

An `answered` line says how the owner gave the generation's answer, one line after the rows
and pointers (milestone 911 (scripted installs grant only what the owner's approval file allows)). It says `answered console` when the owner's console answered, or
`answered approval <name> sha256:<64 hex>` when the answer came from an approval file: the
console's own `--approved <file>`, a delegated holder's request, or basalt's composition against
the image's file. The name and digest are the approval's as the store binds it. The line answers the audit
question "who allowed this?". An interactive yes and a scripted install for the same asks write the
same rows, and the `answered` line is what differs. A table written before the line answers
nothing; two
`answered` lines, or one this reader does not know, make the table unreadable.

## Approvals

An approval is the owner's standing decision about one machine's packages: a file the owner writes
once, which `jig approve` compiles into a document stored at `activation/approvals/<name>`, beside
the generations and never as rows in them. The document's header binds it to the file's digest, and
a rollback rewrites only `current`, so it changes no approval. A delegated installer endpoint's
badge carries the approval's id, and the progenitor checks its every request against the stored
records (DECISIONS §270 (a package manager holds an installer endpoint, not the spawn
endpoint)'s amendment). `crates/installed_programs`'s `approval` module is the document's
grammar; `crates/approval_file` is the owner's TOML file's, and the subset test its check calls is
`installed_programs::extras`. The owner-granted asks have their own keys (`reboot`, `sync`,
`catalog`, `index_store`, `activation_directory`, `console_input`), and `jig approve` compiles
them to the `allow` lines in the same sorted order.
