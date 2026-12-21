# What makes a report actionable

- The commit sha you were looking at. `main` moves.
- Which architecture (aarch64 or riscv64) and how you ran it (`script/test`, `script/console`,
  `--hvf`, or on a board). Several boundaries differ between the two ISAs, and one working and the
  other not is itself a finding (DECISIONS §19 (architectural parity is a tenet)). Say if you were
  on hardware, because the boundaries are not the same there: see [the scope note](../SECURITY.md#in-scope).
- Which boundary you believe a report crosses, in [the terms of In scope](../SECURITY.md#in-scope). "A process read another process's
  memory" is a different claim from "a process panicked the kernel", and both are welcome.
- A reproduction, ideally as a test in the existing harness (a `#[test_case]` under
  `kernel/src/`, or a host-crate test). A failing test is the most useful thing you can send, and it
  is how a fix gets proven rather than asserted.
