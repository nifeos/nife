---
name: qemu-hygiene
description: >-
  QEMU hygiene in nife. Load before running QEMU by hand (a demo, a boot, an interactive run) and
  after any session that ran it: bound every run with helpers/qemu-bounded.sh, and find a leaked
  QEMU without killing another lane's gate.
---

# Never leave QEMU running

Moved whole from `AGENTS.md` on 2026-10-06 (UTC) by lane/agents-md-skills, wording unchanged apart
from heading levels and link paths, so where it says "this file" it means `AGENTS.md`. Its name was
ratified by calef on 2026-10-06 (UTC); notes/skills/README.md records it.

## Never leave QEMU running

A nife kernel that has finished its work calls `arch::halt()`, which is `loop { wfi }`. It never
exits, so QEMU never exits either unless something kills it or the kernel asks the host to terminate
via semihosting (which only the test build does). Two consequences:

1. Every interactive or demo QEMU run must be bounded, with `helpers/qemu-bounded.sh <seconds>
   <cmd...>`. `timeout(1)` does not exist on macOS, and `perl -e 'alarm N; exec @ARGV'` does not
   work on QEMU: QEMU installs its own `SIGALRM` handler and swallows the alarm, so the process runs
   forever.
2. `halt()` must use `wfi`, not `wfe`. QEMU implements `wfi` as a real vCPU halt and the host thread
   sleeps; it merely spins on `wfe`, burning 99.7% of a host core. With `wfi` it is 0.0%.

After any session that ran QEMU, check `pgrep -l qemu` (`-l` rather than `-x qemu-system-aarch64`,
because it matches every architecture's binary). That check only reports. Three rules for the
cleanup after it, and [`notes/qemu.md`](https://github.com/nifeos/record/blob/main/notes/qemu.md)
has the four attempts it took to learn them:

- **Stop only what you started, and stop it from the record its start wrote.** Give every bounded
  run a record with `helpers/qemu-bounded.sh --pidfile <scratch>/qemu.pids <seconds> <cmd...>`,
  which names each pid the run starts and the time it started, and stop it with
  `helpers/qemu-bounded.sh --stop <scratch>/qemu.pids`, which signals exactly those pids and
  nothing else. A QEMU started by hand writes QEMU's own `-pidfile <scratch>/qemu.pid`, and
  `kill "$(cat <scratch>/qemu.pid)"` stops it. Never `pkill`, `killall` or `kill` a process named
  by a pattern or found in the process table: that is how one lane's cleanup kills another lane's
  gate, and the rule hook refuses it.
- Killing a harness does not kill its children, so the record must hold the whole tree. A
  `pgrep` that reports nothing can still be followed by a QEMU holding `target/nifefs.img`.
  `qemu-bounded.sh` records each descendant before it signals anything, which is the one moment
  the tree can still be walked.
- Ask who holds the file, not whether a process matches a name: `lsof target/nifefs.img` names
  the holder even when your pattern does not. A QEMU with no record of its start, or one whose
  parent chain ends in a live harness, belongs to another lane or to a person: report it with
  that `lsof` line and its parent chain, and leave it running.
