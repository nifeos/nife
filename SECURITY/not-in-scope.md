# Not in scope

None of these are dismissals of the underlying concern. They are things already known and written
down, which makes them roadmap items rather than reports.

- "It is not production-ready." Correct. There is no user authentication, no ASLR, no secure
  boot chain to firmware, no network security beyond a TLS client that trusts one pinned root
  ([notes/packages/over-the-internet.md](https://github.com/nifeos/record/blob/main/notes/packages/over-the-internet.md)), and the shell is a demo. See
  [notes/why-not-general-purpose.md](https://github.com/nifeos/record/blob/main/notes/why-not-general-purpose.md).
- A hardening feature that is on the roadmap. [design/roadmap/](https://github.com/nifeos/record/tree/main/design/roadmap) is what is missing and in what
  order, one file per milestone in nifeos/record (that repository's `script/roadmap` reads it). A missing feature that has a block
  there is a roadmap item; a defense that the project claims exists and that does not work is a
  vulnerability, and that distinction is the whole test.
- Anything that requires already being the progenitor. The progenitor holds privilege and nothing verifies it, and DECISIONS
  §14 (the project's direction) says so in the thesis itself. The kernel confines it, and a compromised progenitor cannot break the
  kernel or escape confinement, but the progenitor's authority over the processes it builds is by design.
- QEMU or HVF escapes. Report those to QEMU or to Apple. A guest breaking out of the emulator is
  not this kernel's boundary.
- Board bring-up that has not happened yet. The VisionFive 2 boots and runs the tour; its
  storage and network drivers exist and the booted system does not start them yet
  ([design/roadmap/0053-board-peripherals.md](https://github.com/nifeos/record/blob/main/design/roadmap/0053-board-peripherals.md)). The UART
  interrupt number is wrong for that board and known, and the ratified-spec IOMMU has no silicon to
  run on. Missing hardware support is a roadmap item. A *driver that is present and confines
  nothing* is a report, and the distinction is the same one the line above draws.
- Denial of service by a process against itself, or a process exhausting its own untyped budget.
  That budget is the mechanism, not a bug. A process exhausting a *kernel* resource, or another
  process's, is in scope.
- Findings in upstream code we vendor, unless our configuration is what makes them exploitable.
  Send those upstream too; we carry redoxfs at a pinned version ([vendor/README.md](../vendor/README.md)) and would rather
  the fix land where everyone gets it. Tell us as well, so the pin can move.
- Reports produced by a scanner with no analysis attached. DECISIONS §35 (what a scanner is for
  here) is the standing policy:
  every finding gets a disposition and a dismissal is a written argument. That cuts both ways, and a
  list of tool output with no reasoning is not something either of us can disposition.
