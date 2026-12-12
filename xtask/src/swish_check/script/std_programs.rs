//! **`std` programs at the prompt** (milestones 205 and 595, and milestone 121's `rg`
//! walk): `std_echo`, `std_grep` and unmodified `ripgrep`, each granted only what a word on
//! the line names.
//!
//! Cut from the table in `script.rs` verbatim by milestone 900 (the swish-check script
//! splits by topic before it crosses the ceiling).
//!
//! Name: provisional (milestone 900's lane, 2026-10-15 UTC).

use super::*;

/// **What the boot with 1 GiB of memory types** (the image-bound ruling of 2026-12-09 UTC): an
/// image above the 4 MiB the spawn contract published, run from the prompt. The image as wide as
/// the shell's window has a boot of its own, [`SWISH_CHECK_WINDOW_IMAGE_BOOT`].
/// `crate::disk::INSTALLED_STD_ECHO_HUGE` is `std_echo` padded to 1,536 pages, so the shell staged
/// it through its window across four 2 MiB page-table spans and the progenitor viewed and hashed
/// every page. Every other boot runs with 256 MiB; this one has more because the ruling sets the
/// shell's budget to half the memory free at boot, and a test that runs near that budget would
/// say more about the memory than about the bound.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane/spawn-image-ceiling.
pub(in crate::swish_check) const SWISH_CHECK_LARGE_IMAGE_BOOT: &[Line] = &[line(
    1,
    "installed/std-echo-huge big",
    &["words [\"installed/std-echo-huge\", \"big\"]"],
)];

/// **What the `--window-image` boot types**, also with 1 GiB: an image as wide as the shell's
/// window, which is also the progenitor's build ceiling (the growth-margin ruling of 2026-12-12
/// UTC, provisional). Staging it maps the whole window, whose mapping records the progenitor's root
/// pays for out of the growth margin it kept, and the progenitor views and copies every page, which
/// its own region's log pays for. Either too small refuses the line and it prints a refusal instead
/// of the words. Its own boot, because it runs for minutes under emulation.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub(in crate::swish_check) const SWISH_CHECK_WINDOW_IMAGE_BOOT: &[Line] = &[line(
    1,
    "installed/std-echo-window full",
    &["words [\"installed/std-echo-window\", \"full\"]"],
)];

/// The `std`-program rows of [`SWISH_CHECK_SCRIPT`], in table order.
pub(super) const LINES: &[Line] = &[
    // **An installed `std` program run by path hears its words** (milestone 205 (how a foreign
    // program is told what to do)). `std_echo`'s note declares `ProgramArgumentDeclaration::Words` in the `std`
    // runtime, so the shell sent the line as its argv, the progenitor sized a `std` region from the
    // argv bit and built the `std` layout for an image, and `std::env::args_os()` read the page.
    // Unvouched, so its grants are §219's two pages at the `std` slots, and the preview says so.
    line(
        0,
        "caps installed/std-echo one",
        &[
            "cap 5  frame     clock",
            "cap 7  frame     config",
            "cap 8  frame     args",
            "its manifest note asks for: output bytes, its words, the clock, the configuration page",
        ],
    ),
    line(
        1,
        "installed/std-echo one 'two words'",
        &["words [\"installed/std-echo\", \"one\", \"two words\"]"],
    ),
    // **An image the size of `rg` runs from the prompt** (milestone 595 (the shell runs a `std`
    // program)). `crate::disk::INSTALLED_STD_ECHO_LARGE` is `std_echo` padded to 768 pages, twelve
    // times the cap this path had, so the shell staged it across two 2 MiB page-table spans, and
    // the progenitor hashed all of it and laid its segments, once, in the region the shell held.
    line(
        1,
        "installed/std-echo-large big",
        &["words [\"installed/std-echo-large\", \"big\"]"],
    ),
    // **The caller pays, and a child larger than it paid for is refused** (the image-bound ruling
    // of 2026-12-09 UTC). `crate::disk::INSTALLED_STD_ECHO_WIDE` asks 32 MiB more `.bss` than its
    // file holds, and the shell holds a region sized from the file, so the progenitor runs out of
    // that region zeroing it, says so, and gives the region back. No job ran.
    line(
        0,
        "installed/std-echo-wide x",
        &["could not spawn (the region this shell held for it is too small)"],
    ),
    // **A foreign program's words designate what it may read, and nothing else** (milestone 205's
    // designation half, §170 (how a foreign program is told what to do) clauses 2 to 5). In a
    // directory of its own, `std_grep` (unvouched, so read-only) is granted `docs` because a word
    // named it, and finds the needle there. With no word naming anything it is granted nothing
    // (calef's N1 ruling, 2026-09-27T06:27Z), and its search of `.` fails loudly. Run by absolute
    // path, because the shell stands in `hay`; `/` is this shell's own root.
    line(0, "mkdir hay", &[]),
    line(0, "cd hay", &[]),
    line(0, "mkdir docs", &[]),
    line(0, "cd docs", &[]),
    line(0, "echo find the needle here > n.txt", &[]),
    line(0, "cd ..", &[]),
    line(
        0,
        "caps /installed/std-grep needle docs",
        &["cap 4  endpoint  dir", "docs", "read-only"],
    ),
    line(
        1,
        "/installed/std-grep needle docs",
        &["docs/n.txt:find the needle here"],
    ),
    line(
        1,
        "/installed/std-grep needle",
        &["std_grep: .: no directory was granted to search"],
    ),
    // **A word naming a file past two words' sixteen bytes** (milestone 946 (a granted file name
    // can be longer than sixteen bytes)). The name rides the grant's set, on a page, so the program
    // is granted that one file and reads it.
    line(
        0,
        "echo the needle in a long name > the-quarterly-report.txt",
        &[],
    ),
    line(
        1,
        "/installed/std-grep needle the-quarterly-report.txt",
        &["the-quarterly-report.txt:the needle in a long name"],
    ),
    // **Unmodified `ripgrep` searches what its words name** (milestone 595 (the shell runs a `std`
    // program), fatal risk 1): crates.io's `rg` 14.1.1 as basalt packaged it, unvouched, carrying
    // only the `cargo xtask foreign-note` note. `docs` is granted read-only because a word named
    // it. `../hay/secret.txt` holds the needle, but its first component is not an entry here, so
    // nothing is granted and the caretaker refuses the `..` by name (in the parallel walker's words
    // under milestone 812 (`std::thread::spawn` runs real threads in one address space)). With no
    // word, the PAL refuses the working directory (`sys/paths/nife.rs`) and `rg` guesses "did your
    // CWD get deleted?". Typed only after `cargo xtask basalt-fetch`, as in CI.
    line(0, "echo the needle outside the grant > secret.txt", &[]),
    line(
        0,
        "caps /installed/rg needle docs",
        &[
            "cap 4  endpoint  dir",
            "(only docs in it, named on the line)",
            "...read-only",
            "provenance: unvouched",
        ],
    ),
    line(
        1,
        "/installed/rg needle docs ../hay/secret.txt",
        &[
            "docs/n.txt:find the needle here",
            "rg: ../hay/secret.txt: ", // then walkdir's "IO error for operation on", one core only
            "`..` would leave the granted directory, which no capability designates",
        ],
    ),
    line(
        1,
        "/installed/rg needle",
        &["rg: failed to get current working directory: operation not supported on this platform"],
    ),
    line(0, "cd /", &[]),
];
