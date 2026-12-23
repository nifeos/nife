# Vendored upstream code

Engines we pin by carrying the source in-tree, per milestone 32's vendored-engine discipline:
pin a version, carry patches, record divergence. Vendoring (rather than a registry or git
dependency) is what lets the pin carry a patch and keeps the build hermetic.

One directory here is not a pin: `relibc/`, a seed nife owns and does not track (below). It lives
here because it is somebody else's code in shape, and every gate already treats `vendor/` that way.

## redoxfs, at upstream commit db847d87c680

The on-disk engine for milestone 32's FS server (design/roadmap/0032-redoxfs-fs-server.md; the audit that chose
and priced it is notes/redoxfs-audit.md).

- **Source:** gitlab's archive of upstream commit `db847d87c68052618d1427537c7277293a626a18` (master,
  2026-10-29), which no release carries: the manifest says 0.9.1, the newest published version, and
  the pin's `source = git` says this is a commit rather than a package. The pin's sha256 is of the
  archive's uncompressed tar stream, `89a904ebc1b917643458295b202146fd543d3e254223b5be494ba73092f1bbf5`.
  The tree is that archive's files, so it has no `Cargo.toml.orig` or `.cargo_vcs_info.json`, which
  only a published package carries.
- **Divergence from upstream, exhaustively:**
  1. `src/filesystem.rs`, `src/record.rs`: the two `use alloc::vec::Vec` imports that fix the
     bit-rotted no_std build (three E0425 sites). The same fix as
     `patches/redoxfs-no-std-vec-import.patch` (written against upstream master); each site is
     marked with a `cricker-os pin divergence` comment. Drops when upstream ships it.
  2. `Cargo.toml`: an empty `[workspace]` table at the top, marking this crate as its OWN workspace
     root (also commented as a pin divergence in the file). This is what keeps it out of the
     cricker-os workspace, so our `-D warnings` clippy gate and `cargo fmt` never touch upstream
     code we do not own, and its default features (which pull `fuser`, a macFUSE build on macOS)
     never ride into our builds. `tools/redoxfs_host` is a separate own-workspace crate for the
     same reason; a cricker-os *member* cannot depend on an in-tree crate that another workspace
     owns without a "multiple workspace roots" error, so both live outside.
  3. `src/header.rs`: `Header::update_hash` made `pub`. **This is the first divergence that changes
     what upstream OFFERS rather than fixing a build, and the distinction is worth keeping**, because
     the two age differently: 1 and 2 drop when upstream fixes them, while this one must be
     re-applied forever and can conflict if upstream changes the method.

     Why it was taken: `Header::new` is `#[cfg(feature = "std")]` purely because it calls
     `uuid::Uuid::new_v4()`, so a `no_std` caller cannot use it. Every `Header` field is already
     `pub`, so we can BUILD one and source the uuid from our own entropy service; what we could not
     do is finish it, because an unhashed header is an invalid filesystem. So this exposes an
     existing method rather than adding an API.

     Chosen over adding a `new_with_uuid` constructor deliberately (calef, 2026-08-03: the minimum
     viable divergence). A visibility change on an existing method is the smallest thing that
     unblocks `mkfs` on the target, and far less likely to conflict on a pin bump than a new
     constructor whose name and signature upstream might choose differently.

     **It is not sufficient, and nothing outside this directory calls it today** (milestone 57's
     write half, 2026-08-03). The premise above is that a `no_std` caller can build a header and
     therefore make a filesystem, and the second half does not follow. Making a filesystem is
     `FileSystem::create_reserved`, which lays down the tree list, the allocation list and the root
     node through `Transaction::write_block` and `FileSystem::reset_allocator`; **both are private,
     `Transaction::new` is `pub(crate)`, `sync_block`'s `AllocCtx` parameter names a trait the crate
     does not export, and three of `FileSystem`'s fields are `pub(crate)` so the struct cannot even
     be built from outside.** A caller holding a finished `Header` has nowhere to put it. That is
     what divergence 4 is for. This one is kept rather than reverted because it was a deliberate
     call and reverting one is calef's to make; it is a one-line drop whenever he wants it.
  4. `src/header.rs`, `src/filesystem.rs`: **the uuid becomes an argument, and the creation path
     builds for `no_std`.** `Header::new_with_uuid(size, uuid)` and
     `FileSystem::create_reserved_with_uuid(.., uuid)` hold what used to be `Header::new`'s and
     `create_reserved`'s bodies; the `std` entry points keep their signatures and pass
     `Uuid::new_v4()`, so no upstream caller changes. The encryption branch stays behind `std`
     (`Salt::new` and `Key::new` are `getrandom` too) and a `no_std` create with a password returns
     `ENOSYS` rather than quietly making an unencrypted filesystem.

     This is the same shape upstream already uses one line away: `create` takes `ctime` as a
     parameter because a `no_std` engine has no clock, and now takes the disk id as one because it
     has no randomness. The caller that supplies it is `mkfs`, which holds an entropy endpoint;
     **no randomness enters vendored code.**

     Ages like divergence 3 (re-applied forever, can conflict on a pin bump), and is the one most
     worth upstreaming: `patches/redoxfs-no-std-create-uuid.patch` is the submission, and it applies
     to upstream 0.9.1 with zero fuzz. Approved by calef 2026-08-03.
  5. `src/lib.rs`, `src/record.rs`, `src/htree.rs`, `src/node.rs`: **the record level is lowered to
     1, and the constant is split in two.** Milestone 138 step 1, 2026-08-18. `RECORD_LEVEL` (the
     level a new file is *created* at) goes from 5 to 1, so a record is 8 KiB rather than 128 KiB;
     a new `RECORD_LEVEL_MAX`, still 5, is what the two `BlockTrait::empty` guards compare against
     and what sizes `RECORD_SIZE` and the lz4 scratch buffer. `node.rs` gains a comment only.

     **Why the value.** Every file request in this system carries at most one 4 KiB page, so a
     128 KiB record fetched 32 blocks to serve one and rewrote all 32 to change one. Measured on
     milestone 38's harness, six interleaved rounds on a quiet machine: a 4 KiB read goes from
     1,458 us to 284 us (**5.1x**) and a 4 KiB write from 2,400 to 797 us (**3.0x**). Level 1
     rather than 0 because RedoxFS compresses a record only when it is larger than one block:
     level 0 gives up lz4 for 8.7% more read speed and roughly double the space overhead
     (+38% against +19% on text). notes/benchmarks.md has the sweep and the two-term model.

     **Why the split, which is the part that is not about speed.** `record_level` is a per-node
     field in the on-disk format, so the level an image was written at is a property of that image
     and not of the code reading it. Upstream needed one constant only because the created level
     and the largest readable level were the same number by construction; lowering the first
     without separating the second would make every record stored above it answer `ENOENT` on an
     image that was perfectly good. The split costs one constant and makes the change reversible:
     nothing at any level from 0 to 5 becomes unreadable, and the next change of `RECORD_LEVEL`
     cannot orphan what this one wrote. It is also half of what a genuine per-file level needs,
     since the guards already compare against a maximum.

     **Ages like divergences 3 and 4** (re-applied forever, can conflict on a pin bump). The value
     is ours and upstream has no reason to want it. **The split alone plausibly is upstreamable**
     and there is no `patches/` entry for it yet: that directory is for patches written to be
     submitted, and nobody has written this one or opened the merge request. Recorded here rather
     than left implied, because a divergence with an upstreaming story and no submission is a thing
     a reader should be told about rather than discover.
  6. `src/node.rs`: **the level-4 record count is 8 * 256^4, not 12 * 256^4.** 2026-10-04, calef's
     ruling ("Can we patch our redox?"). `NodeLevel::new` bounds its last level at `12 * NUM^4`
     records, but `NodeLevelData::level4` holds eight pointers, so a write or truncate past about
     4.03 PiB (128 KiB records; 8 * 256^4 records at any record size) indexed `level4[8]` and
     panicked with `index out of bounds: the len is 8 but the index is 8`. With 8, those offsets
     return `None`, which `transaction.rs` already turns into `ERANGE`. The 4 PiB figure on the
     `level4` field's doc comment already says eight. Found by the `redoxfs_server` fuzz target (PR #1597).
     Checked against upstream HEAD `b87b0976ee12` (2026-10-04): the constant is still 12 there.
     Test: `node::node_level_ends_where_level4_ends`, which fails on the unpatched constant.
     **Falsification: attested 2026-10-04, not replayable by `script/falsifications`.** That script
     replays records only for workspace packages and skips `vendor/`; `vendor/redoxfs`,
     `redoxfs_server` and `tools/redoxfs_host` are each their own workspace, so no package that
     can reach `NodeLevel` is in its scope, and a patch file under `vendor/` would also fail
     `script/vendor-verify`. Replay by hand: set `L4` back to `12 * NUM * NUM * NUM * NUM` and run
     `cargo test --manifest-path vendor/redoxfs/Cargo.toml --lib --no-default-features --features
     std node_level`; it fails on `NodeLevel::new(end).is_none()`.

     **Not sent upstream, and the reason is policy rather than doubt about the fix.** Redox's
     CONTRIBUTING.md refuses LLM-generated contributions, and this change was written by an agent,
     so we carry it. `redoxfs_server`'s `MAX_FILE_END` cap answers `EFBIG` well before this
     engine's `ERANGE` can be reached, so the patch is defence in depth for the service and the
     real fix for any other caller of the engine.

     **At the next bump:** read `NodeLevel::new` first. If upstream changed the constant to 8 (or
     restructured the function), drop this divergence and its test with it; otherwise re-apply the
     one-line change and keep the test. Ages like divergences 3 to 5 if upstream never fixes it.
  7. `src/transaction.rs`: `err` is renamed `_err` in the lz4 decompression failure path, so the
     build without the `log` feature has no unused-variable warning. Drops the day upstream writes
     it that way.
  8. `src/disk/mod.rs`: `use alloc::boxed::Box;`, because `impl Disk for Box<dyn Disk>` names `Box`
     and the `no_std` build has no `Box` in scope (E0425 on every bare target). Drops when upstream
     imports it.
  9. `Cargo.toml`, `Cargo.lock`: the two git dependencies under `cfg(target_os = "redox")`
     (`redox-rings` and `redox-buffer-pool`, both on gitlab.redox-os.org) are removed, and the
     lockfile is the one cargo writes without them. Cargo resolves every target's dependencies into
     a lockfile, so a git source in this manifest would put a non-nifeos git dependency into every
     workspace that builds the engine, which `deny.toml` refuses (DECISIONS §305) and which would
     make those builds need the network. Only `src/disk/ring.rs` and the Redox scheme use them, and
     those compile only for `target_os = "redox"`, which nife does not build. If a Redox target is
     ever built, this divergence is where to look first. It is the one place the vendored lockfile
     is not upstream's.
  10. `fuzz/`: upstream's cargo-fuzz crate is deleted (four files). It is a separate workspace that
     needs the `fuse` feature and a fuzzing toolchain, nothing here builds or runs it (our fuzz
     target is `fuzz/` at the repository root), and `helpers/packages.py` requires every crate in
     the tree to belong to a package. The patch deletes it with `+++ /dev/null` headers, which is
     why `script/vendor-verify` applies patches with `-E`.

- Everything else is byte-identical to the pinned archive, including files we do not use
  (`Makefile`, `test.sh`, upstream CI configs) and, outside divergence 9,
  `Cargo.lock`.
- **Proved rather than asserted, since 2026-07-30:** `script/vendor-verify` fetches the pinned
  archive, checks its sha256 against `redoxfs.pin`, applies `redoxfs.divergence.patch`, and requires
  the result to be byte-for-byte the tracked contents of this directory. The two items above **are**
  that patch. After a deliberate change, regenerate with `script/vendor-verify --write-patch` and
  extend the list here; anything else is drift.
- **A correction, because the first run of that check found one.** This file used to carry a third
  divergence: "`Cargo.lock` present and committed. The published library package ships without one."
  That was wrong twice over. The published package *does* ship a lockfile, and ours was not
  upstream's: deleting it and letting cargo regenerate re-resolved 25 dependencies to whatever was
  current that day (`syn` split across 2.x and 3.x, `jiff` 0.2.31 to 0.2.35, `proc-macro-error2`
  gone). Nobody had touched the filesystem code, but nobody could have proved that either, which is
  the whole problem. Upstream's lockfile is restored, `--no-default-features --locked` builds green
  on both bare targets against it, and the claim is now checkable.
- **License:** upstream's own `LICENSE` (MIT), unchanged. The cricker-os dual-license terms do
  not apply inside this directory.
- **Feature use here:** the kernel-facing consumer (phase 2's FS server) builds it
  `--no-default-features` (pure no_std core); `tools/redoxfs_host` builds it with `std` only,
  deliberately not `fuse`, so host mkfs/inspection needs no macFUSE. The FS server still only ever
  opens an existing image (roadmap §32, port plan item 4); since divergence 4 the *creation* path
  builds for `no_std` as well, and `mkfs` is the one program that uses it. What stays std-gated
  is the randomness: `FileSystem::create`, `create_reserved`, `Header::new` and the encryption
  branch, all because they invent a value rather than take one.
- **Kept honest by:** `cargo xtask test` runs the host round-trip test (`cargo test --manifest-path
  tools/redoxfs_host/Cargo.toml`) and builds the no_std core for both bare-metal targets
  (`cargo build --manifest-path vendor/redoxfs/Cargo.toml --no-default-features --target ...`), so
  the pin cannot bit-rot silently. `script/lint` and `script/fmt` gate the host tool by the same
  `--manifest-path`, since it is outside the main workspace their `--workspace`/`--all` sweeps see.
  `script/vendor-verify` asks the different question those cannot: not "does it still build" but
  "is this tree what we say it is".

## crate-workflows, at upstream commit 03b3b711061e

The naming gates every repository shares, from `partsfoundry/crate-workflows`, the template that crate
and package repositories call. A gate that is not specific to nife lives once, there; nife carries
a pinned copy so it runs the same words as the crates do, and the two cannot drift.

- **Source:** GitHub's archive of upstream commit `03b3b711061e056b0798135bdff0356ecb751d4c` (main). The
  pin's sha256 is of the archive's uncompressed tar stream,
  `726374c93a31761ede301bea01b08b7368db7e415e495c602ae8c745c75ef567`.
- **What is vendored:** only the pin's `include` list: `helpers/naming_words.toml` (the words),
  `helpers/rust_names.py` (the Rust lexer), the checks `helpers/spelled_out.py`,
  `helpers/unit_symbols.py`, `helpers/british_spelling.py`, `helpers/service_model.py`,
  `helpers/contract_names.py` and `helpers/question_shape.py`; the report-only crate gates
  `helpers/register_names.py`, `helpers/abbreviations.py`, `helpers/prose_acronyms.py`,
  `helpers/readme_acronyms.py`, `helpers/inflated_wording.py` and `helpers/readme_sections.py`,
  with the files they read (`helpers/prose_text.py`, `helpers/readme_documents.py`, the word lists
  `helpers/english_words.txt` and `helpers/technical_words.txt` with `helpers/english_words.LICENSE`,
  `helpers/prose_acronyms.toml` and `helpers/inflated_wording.toml`); the cargo-deny loop over every committed lockfile,
  `helpers/deny-each-lockfile.sh`; the job budget check `helpers/job_budget.py` and the file-length check
  `helpers/file_length.py` (which imports `helpers/exemptions_file.py`), with the files nife passes them; the CI helpers `helpers/scope-merge-base.sh`, `helpers/scope-merge-base-selftest.sh`,
  `helpers/empty-diff-check.sh` and `helpers/empty-diff-selftest.sh`; the passive-voice counter `helpers/passive_voice.py`; the prose and spelling checks `helpers/prose_caps.py`, `helpers/typos_gate.sh`, `helpers/typos_counts.py` and `helpers/imperial_units.py`; the comment and function checks `helpers/comment_blocks.py`, `helpers/in_body_comments.py` and `helpers/function_length.py`; the opt-in ratchet `helpers/ratchet.py`, which holds `lint/ratchet.tsv`; the module-wide dead-code check `helpers/dead_code_suppression.py` and the shell signal-trap check `helpers/signal_traps.py`, with the files nife passes them; the triage-ledger survivor model `helpers/mutation_ledger.py`, with the settings file `notes/project-metrics/mutation-ledger.toml` nife passes it; the clippy shim for `--cfg kani` (`helpers/kani-lint-shim/kani.rs` and
  `kani_attributes.rs`); the loom runner `helpers/loom-check.sh`; the lane owner hooks `scaffold/.githooks/lane-owner`, `scaffold/.githooks/pre-commit` and `scaffold/.githooks/pre-merge-commit`, with `helpers/lane-owner-selftest.sh`; the generic CI engines `helpers/apt-install.sh`, `helpers/rustup-retry.sh`, `helpers/open-kvm.sh`, `helpers/memory-bounded-runner.sh`, `helpers/memory_fence.py`, `helpers/end-descendants.sh`, `helpers/under-each-sh.sh`, `helpers/patch-section-check.sh`, `helpers/base_token_head_check.py`, `helpers/workflow_parses.py`, `helpers/workflow_checkout_retry.py`, `helpers/issue_forms.py` and `helpers/clippy_record.py`, with their selftests, for which nife keeps a thin wrapper where a caller's path or root is nife's; the standalone crate checks `helpers/standalone.py`, which `helpers/crate_release.py` calls for the file, license, notice, manifest and vocabulary rules and which imports `name_block` from the `vendor/crate-workflows-names` pin; the shrinking-baseline layout `helpers/baseline_layout.py`, which nife's module-block and naming-rule ratchets import; the observed-failing workflow record check `helpers/observed_failing.py`, which nife's wrapper calls with nife's cutoff and record note; the public-text reproducer check `helpers/replay-line-check.sh` with its selftest, which nife's wrapper calls with the seed prefix `NIFE_`; the counted-claim marker parser `helpers/counted_claims.py`, which `script/lint` and `script/metrics` import; the standard-library-only import check `helpers/stdlib_imports.py`, which nife's wrapper calls with its own directories; the merge-group cache scope check `helpers/cache_save_scope.py`, the package-list reader `helpers/apt-packages.sh` and the process bound `helpers/qemu-bounded.sh` with `helpers/live-process.sh`, each with its selftest; the per-file coverage floor `helpers/coverage-floor.sh` with its selftest, which `script/coverage` calls with nife's skips and summary; the workspace-boundary fmt engine `helpers/fmt.sh` with its selftest, which `script/fmt` calls with one exclusion; the six workflows `job_budget.py`'s selftest reads from its own tree; and the two licences. `script/vendor-verify` fails a file under `vendor/crate-workflows/` that the
  list does not name, as it fails any unrecorded edit. No registry carries the template, so the pin
  says `registry = none` and `script/vendor-watch` reports its commits as the releases.
- **Divergence from upstream, exhaustively:** none. The patch is empty. A change to a word or a
  check goes to `partsfoundry/crate-workflows` as its own pull request, and the pin moves to the merged
  commit (never to a branch).
- **The report-only crate gates** run over every crate under `crates/` in `script/lint`, through
  `helpers/template_report_gates.py`. A finding that exists never fails; a count over
  `helpers/template_report_baseline.txt` for a crate and gate does, and `--bank` lowers the baseline
  and never raises it.
- **The standalone crate checks:** `helpers/crate_release.py` imports `vendor/crate-workflows/helpers/standalone.py` for the file, license, notice, manifest and vocabulary checks, and keeps its own manifest extras, the milestone proof table, the publish allowlist and the `Cargo.lock` stage. The engine's `Name:` block reader comes from `vendor/crate-workflows-names`, the second pin of the same repository, so this pin does not carry a copy.
- **The baseline layout:** `helpers/module_block_ratchet.py` and `helpers/name_checks.py` import `vendor/crate-workflows/helpers/baseline_layout.py` for the row layout their baselines hold, and `script/lint` runs its selftest from the pin. The baselines and their rows stay in nife.
- **The observed-failing record check:** `helpers/observed_failing.py` is a thin wrapper that calls the pinned engine with nife's cutoff commit and date and the note its failure names. The workflows and their `Observed failing:` records stay in nife.
- **The public-text reproducer check:** `helpers/replay-line-check.sh` is a thin wrapper that calls the pinned engine with the seed prefix `NIFE_`; `script/lint` and `.github/workflows/pr-text-replay-check.yml` call the wrapper, and the selftest names that prefix too. The text it reads and the forms it refuses stay nife's.
- **The counted-claim parser:** `script/lint` and `script/metrics` add `vendor/crate-workflows/helpers` to `sys.path` and import `counted_claims`. The markers, their names, the derivations and the charts stay in nife.
- **The import check:** `helpers/stdlib_imports.py` is a thin wrapper that calls the pinned engine with nife's scanned directories (`helpers`, `script`, `.githooks` and both pins' helpers) and the directories an import may resolve in. The rule and its exempt directories stay nife's.
- **The falsification engine:** `helpers/falsify.py` is a thin wrapper around the pinned `vendor/crate-workflows/helpers/falsify.py`; it adds the paths `script/falsifications --engine-claims <manifest>` names to the engine's claimed-patch set for that package, so the engine's unclaimed-patch check agrees with nife's kernel `#[test_case]`, host `#[test]` and swish-check records, and every other engine check and replay is unchanged. `script/lint`, `script/falsifications`, `verify.yml` and `falsifications.yml` call the wrapper.
- **The coverage floor:** `script/coverage` generates the lcov from nife's own selection and calls the pinned `helpers/coverage-floor.sh` with `--skip-build-scripts`, `--skip-missing-files`, the host-excluded prefixes and the stick_maker prefixes, and `--summary target/llvm-cov/floor.txt`, which `script/metrics` reads. The selection, the derivations and the floor itself stay nife's; `script/lint` runs the pinned selftest.
- **The fmt engine:** `script/fmt` calls the pinned `helpers/fmt.sh`, which derives every workspace boundary in the tree (the root manifest and every tracked `Cargo.toml` declaring `[workspace]`), skips `vendor/`, and takes one `--exclude` for `c_library/`, which is rustfmt's `skip_children` over nife's own files because `cargo fmt` would follow its `#[path]` module into the vendored relibc. The engine is told about a boundary, never about a crate; `script/lint` runs the pinned selftest.
- **The cache scope check:** `script/lint` calls `vendor/crate-workflows/helpers/cache_save_scope.py` with `--root . --warmer main-caches`; the warmer's job and steps stay in nife's `ci.yml`.
- **The package list and the process bound:** `helpers/apt-packages.sh` and `helpers/qemu-bounded.sh` are thin wrappers, and `script/lint` runs the pinned `apt-packages-selftest.sh`, `live-process-selftest.sh` and `qemu-bounded-selftest.sh`; the package file and the emulator the bound starts stay nife's. `helpers/live-process.sh` is a wrapper over the pinned copy for the selftests that source it.
- **The lockfile engine:** `script/supply-chain` calls `vendor/crate-workflows/helpers/deny-each-lockfile.sh`
  with nife's config, skip and allowed checks, and `vendor-verify` stays in nife because it is what
  proves this copy.
- **The CI helpers:** `ci.yml`, `verify.yml`, `codeql.yml` and `empty-diff.yml`, `helpers/harness_change.py` and `script/lint` call
  the first four of them (the merge base a scope check diffs against, the empty-diff check and their selftests), and
  `helpers/prose_ratchet.py` imports the counter.
- **The proof helpers:** script/lint builds its harness-clippy shim from vendor/crate-workflows/helpers/kani-lint-shim/, and script/interleaving-check runs vendor/crate-workflows/helpers/loom-check.sh once per crate. The crate list and the heavy-job slot stay in nife.
- **The lane owner hooks:** `.githooks/lane-owner`, `.githooks/pre-commit` and `.githooks/pre-merge-commit` are relative symlinks to `vendor/crate-workflows/scaffold/.githooks/`, and `script/lint` runs `vendor/crate-workflows/helpers/lane-owner-selftest.sh` against `.githooks/`. nife keeps no copy of its own, so the hook a commit runs is the pinned template's file; a fix goes to `partsfoundry/crate-workflows` and the pin moves to it. The hook refuses a commit, merge commit or push in a worktree whose lane's open pull request names another owner than the worktree's `lane.owner` (nifeos/agent_workflow#22).
- **The survivor model:** `helpers/mutation_ledger.py` holds the triage ledger's rules (the inflow check, the diff gate, the census check). nife keeps its data (`notes/project-metrics/mutation-triage.csv` and its files), both mutation workflows, `script/mutation`, and the check that a `gap` row's home exists in the design record (`helpers/mutation_survivor_rows.py`); the workflows, `script/lint` and the helpers call the module with `--settings notes/project-metrics/mutation-ledger.toml`.
- **What nife adds beside it** (`helpers/vendored_name_gates.py`), because the template has no
  counterpart: the ceilings and the net-growth half of the `cap` and unit ratchets, the tables of
  names a rule does not reach (`CAP_KEPT`, `CAP_KEPT_NAMES`, `UNIT_KEPT`,
  `UNIT_KEPT_SHAPES`, `UNIT_STD`), the units the unit ratchet counts so far, and the check that `design/naming.md` and the word list agree.
  `helpers/name_checks.py` keeps its baseline, `KEPT` and `RULED`, takes the words from the list, and
  runs the template's service-model and question-shape checks on the names it surveys. The wrapper
  also holds the program and crate names that keep a spelling on purpose (`PROGRAM_KEPT`,
  `PROTOCOL_KEPT`) and the files the prose check skips, and runs the template's service-model and
  contract-name checks over this tree's names for `script/lint`. The name-level British check stays
  in `helpers/name_checks.py` (`typos` en-us over en), because it catches names the template's word
  list does not (`unrecognised`, `pluralises`) and `helpers/house_style.py` holds it for prose.
- **Taking a bump:** raise `url`, `sha256` and `vcs` to the new commit (and `include`, when nife runs a new file), copy the `include` files from
  its archive, and run `script/vendor-verify` and `script/lint`. A new word in the list can fail
  names nife has; the fix is a rename or a `KEPT` entry beside the wrapper, never an edit here.

## relibc, seeded at 893a3b9133ac (not a pin)

The C library's relibc half, for milestone 835 (a C library, stage 1: files, clock and memory) and
§265 (a C library started from relibc, whose Rust platform layer holds the capabilities). The crate
that compiles it, and nife's own half (the platform layer, `malloc`, the start of a C program), is
[`c_library/`](../c_library/README.md).

- **Source:** `gitlab.redox-os.org/redox-os/relibc` at commit
  `893a3b9133ac2fb3089f71b02d5b61d145d97968` (2026-10-07), MIT (`relibc/LICENSE`, "Copyright (c)
  2018 Redox OS"), seeded 2026-10-10 (UTC). Every seeded file's first line says so.
- **Not a pin, deliberately.** notes/c-library.md measured it: Redox does not accept
  LLM-generated contributions, so a nife platform layer can never go upstream, and tracking
  upstream would mean rebasing a private fork whose divergence outgrows what it patches. So there
  is no `.pin`, `script/vendor-verify` and `script/vendor-watch` do not cover it, and an upstream
  fix is ported by hand from reading, with a commit naming the upstream one. A bug nife finds in
  relibc's generic code goes back as a bug report.
- **What was taken:** relibc's root modules (`c_str`, `io`, `sync`, `fs`, `error`, `out` and the
  rest), its `Pal` and `PalSignal` traits, its types, and the header modules a stage-1 program
  reaches: `assert`, `ctype`, `dirent`, `errno`, `fcntl`, `float`, `getopt`, `inttypes`, `langinfo`,
  `limits`, `locale`, `malloc`, `math`, `signal`, `stdio`, `stdlib`, `string`, `strings`,
  `sys_mman`, `sys_stat`, `sys_time`, `sys_types`, `sys_uio`, `sys_utsname`, `sys_wait`, `time`,
  `unistd`, `utime`, `wchar`, `wctype`, and the `bits_*` type modules. Its static headers
  (`include/`) and its one C file (`c/stdlib.c`). Stage 2 (milestone 836 (a C library, stage 2:
  threads)) added, at the same commit on 2026-10-12 (UTC): all of `pthread`, the rest of `sync`
  (`barrier`, `cond`, `rwlock`, `semaphore`, `waitval`), `sched`, `semaphore`, `setjmp` with
  musl's assembly for the three architectures, `poll`, `sys_socket`, `netinet_in`, `arpa_inet`,
  `sys_un`, the `PalSocket` trait, and the static `setjmp.h` and `sys/poll.h`. For fio (milestone
  833 (the same storage benchmark on nife and Linux)), at the same commit on 2026-10-12 (UTC):
  `libgen`, `sys_ipc` and `netinet_tcp` whole; `sys_resource` without its limits; the constants
  and types of `dlfcn`, `sys_syslog`, `netdb` and `sys_shm`, whose functions nife wrote (they
  refuse, each saying how); and the static `syslog.h`.
- **What was left behind:** `redox-rt`, `platform/redox`, `platform/linux`, `ld_so` (the dynamic
  linker and TLS), `start.rs` and `crt0`, dlmalloc, relibc's own `pthread` module (its `clone` and
  thread control block; nife's is `c_library/src/pthread.rs`), epoll, sockets beyond `socketpair`
  and `netdb` (stage 3, milestone 837), `spawn` (milestone 838), terminals, `crypt`, `regex`, and
  every header module above not listed. The thirty-odd crates relibc depends on are gone too except
  `libm`; c_library/README.md says what replaced each.
- **How it diverges:** every edit says `nife:` where it is, with its reason. The kinds: relibc's
  Linux `cfg` arms are extended to `target_os = "nife"` (nife takes Linux's generic C ABI values),
  except for error numbers, which are FreeBSD's: `header/errno` has its own nife arm (`nife.rs`,
  FreeBSD's names, numbers and messages under FreeBSD's notice) and keeps relibc's table for its
  other targets;
  `#[thread_local]` statics become `std`'s `thread_local!` (stage 1 made them single cells; nife's
  thread pointer names `std`'s block, which an ELF thread-local would misread); `setjmp` saves no
  float registers (a soft-float process has none); `poll` and `FIONBIO` call the platform layer;
  the `syscall()` function and the Linux signal trampoline are not built (no syscalls, §31 rule 1);
  functions that need what stage 1 lacks were removed (pseudo-terminals, `crypt`, `alarm`, timers); `select` and
  `pselect` are written on the platform layer's `poll` rather than epoll; relibc's misspelled
  `POSIX_MADV_WONTNEED` is `POSIX_MADV_DONTNEED`; time zones are UTC
  on `jiff`'s civil arithmetic; `printf` reads a `double` vararg as the soft-float ABI passes it;
  `scanf` is rewritten over a one-character lookahead, from ISO C, and reads a stream without
  seeking; and
  `getopt_long_only`, which relibc lacks, was added.
- **The headers** in `relibc/include/` are generated from the modules by cbindgen 0.29.0, as relibc
  generates them, and committed. `helpers/c-library-headers.sh` regenerates them; no build runs it.
- **Gates: a dated exception (2026-10-10, UTC).** Like everything under `vendor/`, the seed is
  outside `script/lint`'s unsafe census, its `unsafe fn` contract check, its citation and
  house-style checks and `cargo fmt`, and about 580 of its `unsafe fn`s carry no `# Safety`
  section. That is a hole, not a design: calef ruled on #1896 (2026-10-10) that the seed comes under
  the unsafe census and the contract check, in milestone 868 (relibc's seed comes under the unsafe
  gates). This entry is removed when it lands. The code that is nife's, `c_library/`, is under
  every gate now.
- **`stdint.h`** is OpenBSD's `sys/sys/stdint.h` (revision 1.11, `openbsd/src` commit
  `bf198cc6eba0`, ISC, its notice kept in the file), not the header relibc ships, which is GCC's
  under the GPL with the runtime library exception. OpenBSD takes each type and machine-dependent
  limit from its `<machine/_types.h>`; nife has no such header, so the adapted file names clang's
  predefined macros there, and says so where it does. Its types and limits match the replaced
  header's on all three targets. The exceptions are `WCHAR_MIN`, `WINT_MIN` and `SIG_ATOMIC_MIN`,
  which named macros only GCC predefines and so failed to compile under clang; the file now
  derives them, and `fixtures/c/c_library_contract.c` checks the derivations as it compiles
  (`WCHAR_MIN` and `WINT_MIN` against their types, `SIG_ATOMIC_MIN` against `SIG_ATOMIC_MAX`).
  BUGS: relibc declares `sig_atomic_t` as `long` (`header/signal/cbindgen.toml`), but
  `SIG_ATOMIC_MIN` and `SIG_ATOMIC_MAX` follow clang's 32-bit `sig_atomic_t`, as the replaced
  header's did, so the limits describe a narrower type than the one declared.
- **`math.h`** is relibc's own Rust `math` module over the `libm` crate (calef, #1896). relibc
  offers it behind its opt-in `math_libm` feature; its default build compiles openlibm instead
  (`USE_RUST_LIBM` empty in its Makefile), which was not seeded.

## DejaVu Sans Mono 2.37 (fonts, not a pin)

The four faces `crates/glyph_atlas` is drawn from (milestone 142, §104, §166): `dejavu/` holds
`DejaVuSansMono.ttf`, `-Bold`, `-Oblique` and `-BoldOblique` byte for byte as DejaVu 2.37 ships
them, with the release's `LICENSE`. They are inputs to a build-time tool, not code:
`tools/glyph_atlas_generator` rasterises them into the coverage tables under
`crates/glyph_atlas/coverage/`, and its test fails if those tables are not exactly what it makes
from these files. The tables are what ships, so this entry is what puts a third party's work in
the shipped image on the record; `script/supply-chain` reads the cargo graph and cannot see it.

- **License:** Bitstream Vera's (the outlines), Arev's (glyphs Tavmjong Bah added), and the public
  domain (DejaVu's own changes). Permissive, with one condition a reader should know: a modified
  font may not keep the "Bitstream" or "Vera" names. The tables are a rendering, not a font, and
  carry neither name.
- **sha256**, the version string `Version 2.37` in each `name` table:

  | file | sha256 |
  |---|---|
  | `DejaVuSansMono.ttf` | `b4a6c3e4faab8773f4ff761d56451646409f29abedd68f05d38c2df667d3c582` |
  | `DejaVuSansMono-Bold.ttf` | `bce60f1b4421acd9ea51ba6623d7024ecbe6817a953e3654df62a5e6bdf8f769` |
  | `DejaVuSansMono-Oblique.ttf` | `742097840c541870e8d6dc5c9b37bb1ceeea6c0dedd1d475faf903ef9df734b0` |
  | `DejaVuSansMono-BoldOblique.ttf` | `91713a71d550bba22c2a6b2bb2a9ad8f9a159e12e4e9f0a5b2677998ba21213e` |

- **Divergence:** none. To change the font, replace the files, run the generator, and commit the
  tables with the reason.

### BUGS

- **Nothing checks these files against upstream's release.** They were copied from a distribution
  that bundles DejaVu 2.37, not from the `dejavu-fonts-ttf-2.37` archive, and
  `script/vendor-verify` speaks crates.io tarballs only. The hashes above are what was committed,
  not what upstream published. A font is data, so the worst case is a wrong picture that the
  generator's own gate would still call consistent.
- **Nothing checks the sha256 table above against the files either.** `script/vendor-verify` reads
  `vendor/*.pin` only, and the generator reads the fonts by path. A replaced font with regenerated
  tables passes every gate and leaves this table stale; only review of the diff sees it.
- **The fonts carry glyphs the atlas never draws** (3,377 in the regular face against the
  table's 96). They are kept whole rather than subset, because a subset is a modified font with its
  own provenance question, and 1.2 MB of input is cheaper than that.

## Bumping a pin

**Nothing here bumps itself, and that is deliberate.** A newer version is not automatically a better
one, and each pin above was taken on purpose. What the tree does do, since milestone 203, is refuse
to let a gap go unnoticed: `script/vendor-watch` asks crates.io and upstream git what has landed
since, the monthly `vendor watch` workflow runs it, and `upstream-status.md` in this directory is
the answer. `script/vendor-verify` is the complement and answers a different question: not "has
upstream moved" but "is this tree what we say it is".

When the watch says upstream has moved and somebody decides to follow it, this is the job. **None of
it is mechanical**, which is why nothing automates past the first step:

1. Raise `version`, `url` and `sha256` in the pin. (`script/vendor-watch --write` does this much
   for a published release, and stops there.) A pin with `source = git` names a commit instead:
   put the full sha in `vcs` and in the archive `url`, and hash the archive's uncompressed tar.
2. Re-apply the divergences. RedoxFS's numbers 1, 2, 6, 7 and 8 above drop the day upstream ships them; 3, 4, 5 and 9 are
   re-applied forever and are where the work is.
3. Regenerate the patch: `script/vendor-verify --write-patch`.
4. Extend this file's divergence list, which claims to be exhaustive and has been wrong once.
5. Run `script/test` and milestone 37's crash injector. **The store's safety claim is the thing a
   bump risks**, so a green build is not the bar.
6. For RedoxFS, make the `ignore` list in `.github/dependabot.yml` match the new manifest's direct
   dependencies, since it exists only to keep Dependabot from rewriting this vendored manifest.

## Taking a held bump

A dependency of a vendored package can be ahead of the range the package asks for. We adopt the
vendored upstream as it stands and take the upgrade when upstream makes it; we do not rewrite its
manifest to move its dependencies for it (architect ruling, 2026-10-31 UTC, on #2958). Dependabot
follows a path dependency into the vendored `Cargo.toml` and edits it, which `script/vendor-verify`
fails by construction, so the bump is held with an `ignore` in `.github/dependabot.yml` (EXCEPTION
(§81)). No pin carries a `held_dependency` today.

`script/vendor-watch` reports the day a hold can lift: its status file says **Held dependency:
lifts** when a published release newer than the pin asks for a range that allows the held version,
and the run exits 1 (behind). Then:

1. Take the release as in "Bumping a pin": raise `version`, `url` and `sha256` in the pin and the
   `vcs` sha, and re-vendor the package.
2. Re-apply `vendor/<name>.divergence.patch`, or drop it if the release carries the fix, and
   regenerate it with `script/vendor-verify --write-patch`.
3. Remove the dependency's entries from `ignore` in `.github/dependabot.yml` and the pin's
   `held_dependency` line.
4. Take the bumped dependency in each lockfile that holds it, then run `script/test` and
   `script/supply-chain`.

### BUGS

- **A bump is allowed to fail, and that is a result rather than a defect.** Divergences 3, 4 and 5
  can stop applying outright if upstream restructures what they touch. The honest outcome then is a
  decision rather than a fix: take the new version and rewrite the divergences, stay put and record
  why, or fork permanently and stop pretending the pin tracks upstream. Which of the three is right
  is calef's call, not a lane's, so a lane that meets this writes it up and stops.
- **Should RedoxFS become its own repository? Not yet** (calef asked 2026-10-04 UTC; the
  maintainer's answer). Ten divergences, about 300 changed lines, fixes that land atomically with
  their callers and one CI is cheaper than a second repo. Revisit at about ten divergences, at a
  pin bump that conflicts badly, or when another project wants the fork; because upstream refuses
  LLM-generated contributions, the divergences are likely to grow rather than drop.
- **The watch reports; it cannot decide.** A prompt nobody acts on is the same silence with more
  steps, and nothing in this tree measures whether anyone acted.
- **`script/vendor-watch` speaks GitLab and nothing else.** RedoxFS is the only vendored engine, so
  a second forge gets support the day a second pin needs one. An unrecognised `vcs_url` says so and
  exits rather than guessing.
- **The git half compares against a branch head, which moves.** So "37 commits behind" is a fact
  about the day it was generated, and `upstream-status.md` carries no date by design (a timestamp
  would make every monthly run a diff, and therefore a pull request). Read it as "as of the last
  time this file changed".
