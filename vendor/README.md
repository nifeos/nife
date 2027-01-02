# Vendored upstream code

Code we pin by carrying the source in-tree, per milestone 32's vendored-engine discipline:
pin a version, carry patches, record divergence. Vendoring (rather than a registry or git
dependency) is what lets the pin carry a patch and keeps the build hermetic.

One directory here is not a pin: `relibc/`, a seed nife owns and does not track (below). It lives
here because it is somebody else's code in shape, and every gate already treats `vendor/` that way.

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
  CI's `lint` job runs it and fails on any difference under `vendor/relibc/include/`.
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

The image ships coverage tables rendered from DejaVu Sans Mono 2.37, under the license in the
`THIRD-PARTY-NOTICES.md` of
[partsfoundry/glyph_atlas](https://github.com/partsfoundry/glyph_atlas). That repository holds the
fonts and the tool that renders them. `script/supply-chain` reads the cargo graph and cannot see a
font, so this entry is what puts the work on the record.

## Bumping a pin

**Nothing here bumps itself, and that is deliberate.** A newer version is not automatically a better
one, and each pin above was taken on purpose. What the tree does do, since milestone 203, is refuse
to let a gap go unnoticed: `script/vendor-watch` asks crates.io and upstream git what has landed
since, the weekly `vendor watch` workflow runs it, and `upstream-status.md` in this directory is
the answer. `script/vendor-verify` is the complement and answers a different question: not "has
upstream moved" but "is this tree what we say it is".

When the watch says upstream has moved and somebody decides to follow it, this is the job. **None of
it is mechanical**, which is why nothing automates past the first step:

1. Raise `version`, `url` and `sha256` in the pin. (`script/vendor-watch --write` does this much
   for a published release, and stops there.) A pin with `source = git` names a commit instead:
   put the full sha in `vcs` and in the archive `url`, and hash the archive's uncompressed tar.
2. Re-apply the divergences in the pin's `divergence` patch.
3. Regenerate the patch: `script/vendor-verify --write-patch`.
4. Extend this file's divergence list, which claims to be exhaustive and has been wrong once.
5. Run `script/vendor-verify`, `script/lint` and `script/test`.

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

- **A bump is allowed to fail, and that is a result rather than a defect.** A divergence can stop
  applying outright if upstream restructures what it touches. The honest outcome then is a
  decision rather than a fix: take the new version and rewrite the divergences, stay put and record
  why, or fork permanently and stop pretending the pin tracks upstream. Which of the three is right
  is calef's call, not a lane's, so a lane that meets this writes it up and stops.
- **The watch reports; it cannot decide.** A prompt nobody acts on is the same silence with more
  steps, and nothing in this tree measures whether anyone acted.
- **`script/vendor-watch` speaks GitLab and GitHub.** The pins today are on GitHub; a pin on another forge says so and exits rather than guessing.
- **The git half compares against a branch head, which moves.** So "37 commits behind" is a fact
  about the day it was generated, and `upstream-status.md` carries no date by design (a timestamp
  would make every weekly run a diff, and therefore a pull request). Read it as "as of the last
  time this file changed".
