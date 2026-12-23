# Security policy

nife is a capability microkernel built as a demonstrator. That is DECISIONS §14 (the project's
direction): a small machine-checked core that confines unverified workloads. Nobody runs it in
production, including us. It boots under QEMU, under HVF on an Apple Silicon laptop, and on real
silicon: a StarFive VisionFive 2 has been running it since 2026-08-14. [notes/visionfive2.md](https://github.com/nifeos/record/blob/main/notes/visionfive2.md)
carries every bench boot, including the ones that failed and why.

That shapes what a security report means here. A bug that lets a confined process escape is
interesting because escaping is the exact thing the project claims cannot happen. A bug that says
"this OS is not ready to face the internet" is not a report; it is the premise.

The response you get is a real person reading your report between other things, not a triage queue.
And one thing about how this code got written is worth knowing before you read it: most of it was
written by AI agents working in parallel lanes, with one human reviewing architecture and outcomes
rather than every line. That is the project's second claim and it is stated here rather than only
in AGENTS.md, because it is a fact about the code you are auditing. What stands between that method
and a pile of plausible-looking kernel is the machine-checked proofs, the gates, and the audits at
the end of this file. So the most valuable report you can send is one that finds a place where those
did not hold.

## Reporting

Use GitHub's private vulnerability reporting: the [Security
tab](https://github.com/nifeos/nife/security) of this repository, "Report a vulnerability".
That opens a private advisory only you and the maintainer can see, with a place to attach a fix.

If that is unavailable, email chris@crickertech.com with `nife security` in the subject.
There is no PGP key; if you need one before you will send details, say so in a first message and we
will sort out a channel.

Please do not open a public issue for something you believe is exploitable. Everything else
belongs in a public issue, and most things are everything else.

### What makes a report actionable

See [the reporting guide](SECURITY/reporting.md).

## In scope

The claim this project makes is confinement: a workload it did not write, running unverified, cannot
reach past the boundaries the kernel enforces. Anything that breaks one of these is in scope.

- Capability forgery or widening. Minting a capability that was never granted, widening rights
  across `derive`, `Send`, or delegation. Naming another process's CapabilityTable or endpoints, or reusing a
  generational name after revocation (DECISIONS §10 (the process model), §13 (capability revocation
  and untyped reclamation), §16 (object revocation); `partsfoundry/capability_table`).
- MMU escape. EL0 reading, writing, or executing kernel memory or another address space;
  breaking W^X; a stale TLB entry exposing a dead owner's data. Anything reachable from userspace
  that maps physical memory outside the process's own untyped budget (`page_tables`,
  [notes/mmu.md](https://github.com/nifeos/record/blob/main/notes/mmu.md)).
- DMA escape. A device programmed by a userspace driver to read or write memory outside the
  grant it was given, through the software descriptor validator or past the IOMMU domain. DECISIONS
  §20 (IOMMU-backed DMA isolation), §23 (multi-queue DMA confinement), §30 (the DMA boundary is
  proved for descriptors); `crates/direct_memory_access_validator`, [notes/iommu.md](https://github.com/nifeos/record/blob/main/notes/iommu.md).

  On the VisionFive 2 there is no IOMMU at all, so on that board the confinement for virtio is
  the software validator and nothing else. That is a property of the silicon rather than a defect,
  and it is recorded in [notes/dma.md](https://github.com/nifeos/record/blob/main/notes/dma.md) and [notes/framebuffer-contract.md](https://github.com/nifeos/record/blob/main/notes/framebuffer-contract.md). That makes the validator
  the single point of failure there rather than the first of two. A validator bypass is the
  highest-value finding in this file. The board's own SD/MMC and Ethernet servers are outside the
  validator: each holds a register page that names DMA addresses, so each is confined by its own
  code ([notes/designware-mobile-storage.md](https://github.com/nifeos/record/blob/main/notes/designware-mobile-storage.md), [notes/designware-ethernet.md](https://github.com/nifeos/record/blob/main/notes/designware-ethernet.md)). The booted system
  starts neither: the Ethernet processes wait for a bench boot to prove them, and the SD/MMC server,
  which a bench boot has proved, has no caller there.

  The PCI Express root ports are outside the validator too. The kernel brings up only the ports the
  board's device tree enables, and opens each to all of memory, so a device behind one reaches all
  of memory. The booted system admits no NVMe or xHCI driver there, but that refusal does not yet
  stop the device.

  Two processes the booted system does start on that board hold authority over the whole machine,
  and each is confined by its own code alone. The clock and reset server holds the one page of
  each of three clock and reset domains, which also holds the CPU cores' resets, the DRAM
  controller's, the watchdog's, the real-time clock's and the power management unit's. The kernel
  is its only client ([notes/jh7110-clock-and-reset.md](https://github.com/nifeos/record/blob/main/notes/jh7110-clock-and-reset.md)). The PMIC route holds the I2C controller
  of the bus the board's power controller sits on, so it could write any register of any chip on
  that bus. The program that declares `reboot` can ask it for one thing, the reset
  ([notes/board-reboot.md](https://github.com/nifeos/record/blob/main/notes/board-reboot.md)).
- IPC. Anything that lets a message reach an endpoint the sender cannot name, a reply
  capability be used twice or by the wrong thread, or a server be confused about which client it is
  answering. DECISIONS §12 (Call/Reply IPC), §26 (the fault endpoint);
  `inter_process_communication`.
- The system call surface. Any `svc`/`ecall` argument, from EL0, that panics the kernel, corrupts
  kernel state, leaks kernel memory, or costs unbounded kernel time. The surface is deliberately
  narrow and every method is meant to validate its own inputs (DECISIONS §4 (kernel shape) rule 3,
  §16 (object revocation)).
- Time-of-check to time-of-use on shared pages. Every service contract moves bulk data through a
  page shared with the client, so a value validated by one party and then re-read by another is a
  live double-fetch. [notes/shared-page-audit.md](https://github.com/nifeos/record/blob/main/notes/shared-page-audit.md) is the sweep for this and says what it found, what
  it cleared, and what it deliberately did not look at. Two things it left open are the best places
  to start: the FS service memoises one frame for every client a boot wires (so the property
  keeping them apart is who happens to be blocked, not a mapping). And no test in this tree can make
  a virtio device misbehave, so the direction the IOMMU exists for has no negative control.
- The foreign-language and vendored seams. The C component holds no capabilities and makes no
  system calls; the vendored RedoxFS engine runs as a confined EL0 server. A way for either to reach
  authority it was not given is exactly the claim under test (DECISIONS §27 (the filesystem
  service), §31 (the foreign-language seam); [notes/c-seam.md](https://github.com/nifeos/record/blob/main/notes/c-seam.md),
  [notes/redoxfs-audit.md](https://github.com/nifeos/record/blob/main/notes/redoxfs-audit.md)).
- The boot trust root. Anything that lets an unmeasured or altered progenitor run as though it were
  measured (`measured_boot`, [notes/trusted-init.md](https://github.com/nifeos/record/blob/main/notes/trusted-init.md)). This one has been exercised on real
  hardware in the failing direction, which is the useful direction: the kernel refused bench boot 12
  at the trust boundary because the image on the card vouched for the previous archive. The kernel
  halted rather than hand it to the progenitor. A way to get past that refusal is a report.
- The supply chain of this repository. A dependency or vendored tree that is not what the
  manifest says it is. `script/supply-chain` is supposed to make that checkable; a way around it is
  a finding.
- The install path. A package becomes authority on the target only when the image's catalog or
  the index copy `jig update` writes vouches for its digest, and it is then endowed with what its
  note asks ([notes/packages.md](https://github.com/nifeos/record/blob/main/notes/packages.md), [notes/packages/jig.md](https://github.com/nifeos/record/blob/main/notes/packages/jig.md)). A way to get bytes
  installed as vouched, or endowed past that, is a finding. Until the index is signed, `jig` is
  inside the trusted base for installs, which its `BUGS` says.

## Not in scope

See [what stays out of scope](SECURITY/not-in-scope.md).

## What to expect

See [what to expect](SECURITY/what-to-expect.md).

## Supported versions

`main`, and only `main`. There are no releases and no version branches, so there is nothing to
backport to. If a fix matters to you, it is a commit on `main`.

## What has already been looked at

Audits here are routine rather than occasional, and the index is
[design/audit-reports/README.md](https://github.com/nifeos/record/blob/main/design/audit-reports/README.md): every audit's date, the lens it
took, its findings by disposition, and a link to the report. The record's `script/audits` says when the next one
is due, from the triggers [`design/decisions/0074-audit-cadence.md`](https://github.com/nifeos/record/blob/main/design/decisions/0074-audit-cadence.md) decided, and a weekly workflow asks
the same question so that auditing does not depend on anyone remembering to.

At most seventeen <!--count-at-most:security-audits--> security audits are on the record, and reading them first will
save you time. Each took a lens the previous one did not, deliberately, because the value of an audit
is the lens the last one lacked. (Documentation audits are in the same index and are not listed here;
they read the tree for claims that had gone false, which is worth knowing if you find prose and code
disagreeing.)

- [notes/security.md](https://github.com/nifeos/record/blob/main/notes/security.md): a four-part review after milestone 11 (untyped memory), with the threat
  model, what held
  up, and four real bugs. A crafted ELF that could panic the kernel, a spawn flood that could, a
  wasted-budget path, and documentation describing defenses that had been deleted.
- [notes/arch-audit.md](https://github.com/nifeos/record/blob/main/notes/arch-audit.md): a pass over the assembly and architecture layer that found three:
  an `eret`/`sret` privilege-escalation staging race, a stale `tp` corrupting cross-hart per-CPU
  data on RISC-V, and a lock-free read-modify-write in the PLIC driver.
- [notes/shared-page-audit.md](https://github.com/nifeos/record/blob/main/notes/shared-page-audit.md): every page shared between two address spaces, asked whether a
  value checked by one party is re-read by another. Seven findings, five fixed. It also records the
  reason there were not more, which is a real property of the design rather than luck: no contract
  in this tree carries a length in the shared page. So the classic form of the bug is absent by
  construction. Its scope note says what it did not read, and that list is where an outside reviewer
  has the most room.
- [notes/untrusted-input-audit.md](https://github.com/nifeos/record/blob/main/notes/untrusted-input-audit.md): the parsers and drivers that read bytes a hostile counterparty
  supplies in a single message or completion, which is the surface that arrived with `crates/non_volatile_memory_express`
  and `crates/multicast_dns_protocol` after the pass above was written. The second was retired on
  2026-09-15 (milestone 298 (retire the multicast DNS responder), [notes/mdns.md](https://github.com/nifeos/record/blob/main/notes/mdns.md)), so that audit's
  DNS clearance describes nothing on
  `main` today; its NVMe finding still stands. One finding, recorded and accepted: the
  NVMe driver panics on two completion fields the device writes. The rule it hands forward is
  that an IOMMU confines placement, not values, so a confined device's accounting is as
  untrusted as its reach.
- [design/audit-reports/2026-08-17-newly-minted-authority.md](https://github.com/nifeos/record/blob/main/design/audit-reports/2026-08-17-newly-minted-authority.md): the seven ABI constants and the one
  new right that landed in a single night, read adversarially. The reasoning: a right can be
  correct in isolation and wrong in combination with what was already there. Nothing exploitable;
  the finding to carry off is a counting channel, where a viewer holding the narrowest capability
  this system can express learns how many threads exist outside its own domain, though it can never
  name one.
- [design/audit-reports/2026-09-17-userspace-confinement.md](https://github.com/nifeos/record/blob/main/design/audit-reports/2026-09-17-userspace-confinement.md): the device and port authority minted
  since the previous audit, the confinement claims a sweep had marked unreachable, and the two boards
  that booted real silicon, read for claims that are true only by accident. One was false as
  stated and is fixed: on `x86_64` a thread that deleted its own port capability kept the ports,
  because the grant is enforced by a cached field the context switch installs rather than by the
  capability table. Also: ring 0 could execute a user page on `x86_64` until `CR4.SMEP` was set.
  And two existing port tests could not go red for the defects they exist to catch, because a
  wrongly permitted `out` hung the run instead of failing it.
- [design/audit-reports/2026-09-24-new-trust-boundaries.md](https://github.com/nifeos/record/blob/main/design/audit-reports/2026-09-24-new-trust-boundaries.md): what the tree began trusting in one
  week, read where the change concentrated: the automation that merges, the bytes a file supplies,
  and the state a core carries for a thread. The finding to carry off is not in the kernel: the
  merge drain armed auto-merge on any green pull request from anyone, and the ruleset requires no
  review. A merge-group build also runs a pull request's workflow edits with the repository's
  secrets. Closed in the script; the ruleset is a proposal. In the kernel, a port take-back on
  `x86_64` reset the invoker's own bitmap (fails closed, fixed), the SVE/SME and V enables are now
  closed beside the FP one, and a device tree's `totalsize` is bounded before it becomes a slice.
- [design/audit-reports/2026-09-29-system-call-surface-whole.md](https://github.com/nifeos/record/blob/main/design/audit-reports/2026-09-29-system-call-surface-whole.md): the `invoke` surface entire, read
  from inside a confined process: the two object types, the rendezvous method and the wake tag the
  window added, beside the older seams. Nothing lets a confined process take authority it was not
  granted; three recorded risks confirmed where they are stated.
- [design/audit-reports/2026-10-03-eight-constants-and-thirteen-components.md](https://github.com/nifeos/record/blob/main/design/audit-reports/2026-10-03-eight-constants-and-thirteen-components.md): the window's
  eight new ABI constants (`MemoryRegion::USAGE` and its seven selectors), the one that changed
  (the capability table grew to 32) and the thirteen components, each read for what it holds
  against what it uses. The finding to carry off is a grant, not a kernel defect: a graphical
  terminal session on the no-keyboard arm holds the boot line discipline's whole endpoint. The
  discipline does not ask who is holding it, so a compromised session can queue the boot shell's
  next command line. Also: the plain-`SEND` badge is on the wire but not in §230 (badged endpoint
  capabilities), and a `RECEIVE_CAPABILITY`
  entry in `crates/moho_abi` still said a fixed escape was open. Its follow-up added two more worth
  knowing: the boot shell keeps the seven display capabilities with `GRANT` for its whole life.
  A real capability delegated to a `CALL` server passes the `NO_CAPABILITY` guard, so any client can
  park `net_stack` or the compositor in `SEND` forever (recorded and proposed; an architect's
  call).
- [design/audit-reports/2026-10-19-supply-chain-read-from-the-package-inward.md](https://github.com/nifeos/record/blob/main/design/audit-reports/2026-10-19-supply-chain-read-from-the-package-inward.md): the nine
  external packages the window added, the gate that should see every graph they enter, and the path
  by which bytes this tree did not build become authority on the target. The finding to carry off
  is a gate that read a typed list: cargo-deny never ran over `jig`, the package manager, or
  `c_library`, which failed it. Fixed by discovering every lockfile. Also: on `main` a vouch still
  endows a native package with the network its note asks for, and the index copy is a vouch, so the
  index's host decides. Milestone 892 (a std program at the prompt holds the network and a name resolver) refuses it.
- [design/audit-reports/2026-10-20-the-window-the-supply-chain-audit-left-unread.md](https://github.com/nifeos/record/blob/main/design/audit-reports/2026-10-20-the-window-the-supply-chain-audit-left-unread.md): the device
  servers and ABI names since 2026-10-03. `Virtio::READ_REGISTER` read any physical address; fixed.
  Two capability-table races are proposed.
- [design/audit-reports/2026-10-26-the-compiler.md](https://github.com/nifeos/record/blob/main/design/audit-reports/2026-10-26-the-compiler.md): the nightly pin, its bump workflow and the
  std overlay. The bump builds a new nightly where the App's write token is readable; proposed. A
  long path overran the page `std::fs` shares; fixed.
- [design/audit-reports/2026-11-03-from-the-package-to-the-grant.md](https://github.com/nifeos/record/blob/main/design/audit-reports/2026-11-03-from-the-package-to-the-grant.md): the path from a package's
  bytes to a program's grants (the approval file, a program's asks, the `INTERFACES` note, the
  system manifest, the base digest page) and the runtime crates split out beside it. No input
  reaches a grant wider than the owner approved. A delegated install writes the package's bytes
  before the approval check refuses it; proposed.
- [design/audit-reports/2026-11-17-the-verifier.md](https://github.com/nifeos/record/blob/main/design/audit-reports/2026-11-17-the-verifier.md): the stock Kani pin, the bundle `cargo kani
  setup` fetches behind it, the bump job and the patched riscv64 Kani. The prover's bytes run with
  no digest check, from a mutable release; proposed. Five architecture-specific falsification
  records carry no patch, so nothing replays them; proposed.
- [design/audit-reports/2026-11-17-radon-device-authority.md](https://github.com/nifeos/record/blob/main/design/audit-reports/2026-11-17-radon-device-authority.md): the clock and reset server, the
  GMAC's control process and the PMIC route on radon, read as hostile holders. The server's page
  holds every clock and reset of three domains, CPU cores and DRAM included; accepted, with its
  only client the kernel. The narrowing is checked for bring up alone; proposed.
- [design/audit-reports/2026-11-24-the-graphical-drivers-parsers.md](https://github.com/nifeos/record/blob/main/design/audit-reports/2026-11-24-the-graphical-drivers-parsers.md): the parsers milestone 600
  (the graphical terminal stack is built in userspace) moved out of the kernel (the terminal engine,
  `display_terminal`, the compositor, `gpu_driver` and both keyboard drivers), each read as the
  party on the other side turned hostile. The terminal took a window's stride off the compositor's
  control page unchecked, so a hostile compositor could send its writes past its surface; fixed.
  Three sites hold a Rust reference over memory a peer can write; proposed.
- [design/audit-reports/2026-12-23-radons-pcie-root-port.md](https://github.com/nifeos/record/blob/main/design/audit-reports/2026-12-23-radons-pcie-root-port.md): radon's PCI
  Express root port. With no IOMMU, a device whose driver the
  kernel refuses keeps bus mastering; proposed.

The machine-checked half is `script/verify` (Kani harnesses over the capability model, IPC, the MMU
invariants, the DMA validator). [notes/verification.md](https://github.com/nifeos/record/blob/main/notes/verification.md) states what each proof covers and, more
usefully here, what it does not: a proof holds inside chosen bounds, and DECISIONS §35 spells out
one gap the tools cannot close.
