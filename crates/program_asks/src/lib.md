**`program_asks`**: what a packaged program's notes ask the owner for, as the grant record's
vocabulary ([`installed_programs::Granted`]): the manifest note's network, then the service ask of
note version 3, then each resolver zone, then the owner-granted fields of an `OWNER_GRANTS` note
(decision 339): reboot, sync, the installer, the catalog, the index store, the activation
directory and console input. Two readers check these asks against one approval file, so the
reading is a crate and not a copy (AGENTS.md rule 7): the progenitor's install
(`system_initializer`) and `cargo xtask base-image`'s composition (milestone 909 (basalt
composes the bootable image from its packages) item 3) both call this one.

[`asked_grants_of`] yields nothing for a program whose bytes or note cannot be read, which runs
with none of them either: the same rule `endowed_image` applies at spawn. The image composer
must not take that for "asks for nothing", so it calls [`checked_asked_grants_of`], which
refuses an unreadable note and reads the note of a program built for any machine. The asks are exactly what `jig install` lists
at its confirmation, and a grant record never holds less.

# EXAMPLES

```
use program_asks::asked_grants_of;

// A program whose bytes carry no readable manifest note asks for nothing, which is the rule
// the spawn path applies to the same bytes.
let program = package_archive::Program {
    name: "noteless",
    bytes: b"not an elf",
    digest: [0u8; 32],
    member: 0,
};
assert_eq!(asked_grants_of(&program).count(), 0);
```

The asking side of the same function, a note that asks for the network and one zone, is the
tests' first case; its bytes are an ELF with one `PT_NOTE`, which is too many bytes to type
into a comment.

# BUGS

- `jig` still spells the asks it lists at the confirmation from its own read of the note, into
  its own struct, because its list carries each program's name beside the asks and its words
  are the confirmation's. A third reader of the note is one already; lifting `jig`'s onto this
  one is follow-on work, not assumed here.
