use moho_abi::file_system::directory;
use pipeline_service::{answer, counts};

use super::*;

/// The last line `components/src/swish.rs`'s redirection role prints. Must match `REDIRECT_DONE`.
const DONE: &[u8] = b"== redirections done\n";

/// The script's transcript, run **once** and shared by every assertion below, for
/// [`pipeline_tests`]'s reason: the assertions are about one run of one script, and re-running
/// it per test would be the same measurement four times rather than four measurements.
///
/// [`transcript`] fills the bytes in place, because a local of this size in its frame would sit on
/// the boot stack under everything it calls. In a filtered run that includes the one-time wiring of
/// the FS service, and the two together pass the limit in `kernel::stack::report_high_water`.
static TRANSCRIPT: test_and_set_lock::SpinLock<([u8; TRANSCRIPT_MAXIMUM], Option<usize>)> =
    test_and_set_lock::SpinLock::new(([0u8; TRANSCRIPT_MAXIMUM], None));

/// How much of the script's transcript the assertions read. Level with
/// `pipeline_service::TRANSCRIPT`, because a smaller number here would truncate the answers that
/// come **last**, silently, and the last answers are milestone 67's (see [`language_tests`]).
pub(super) const TRANSCRIPT_MAXIMUM: usize = 8192;

/// Run the script if nothing has yet, and hand back everything the shell printed. `None` when
/// this boot has no RedoxFS disk attached, which is the same skip every FS test takes.
/// Shared with [`language_tests`], which asserts about the tail of this same script: **one shell
/// runs it, once**, and a second module wiring its own would be a second live process for no new
/// coverage.
pub(super) fn transcript(out: &mut [u8; TRANSCRIPT_MAXIMUM]) -> Option<usize> {
    let mut cache = TRANSCRIPT.lock();
    if cache.1.is_none() {
        let dir = fs_service::narrow_dir(
            dir_capability_tests::blk_server_image(),
            crate::user::fs_service::fs_server_image()?,
            program("fs_subtree_caretaker")
                .expect("no fs_subtree_caretaker program in the initial ramdisk"),
            file_system_fixture::tree::REDIRECTION,
            directory::rights::ALL,
        )?;
        let Some(w) = pipeline_service::start_redirecting(dir, directory::rights::ALL) else {
            panic!("no swish program in the initial ramdisk, or no memory to wire one");
        };
        let n = pipeline_service::transcript(&w, DONE, &mut cache.0);
        cache.1 = Some(n);
    }
    let n = cache.1.expect("just filled");
    out.copy_from_slice(&cache.0);
    Some(n)
}

/// What `wc` should report for a listing the shell **printed**, which is the same listing it
/// **wrote** with two bytes of indent removed from each line.
///
/// The prompt renders an entry as `"  name\n"` and a producer feeding a byte stream renders it
/// as `"name\n"`, because the indent is the terminal's manners and not part of the listing. So
/// the expected counts are derived here rather than hardcoded, and the derivation is the whole
/// assertion: a file that does not match this is a file with different bytes in it.
fn listing_counts(printed: &[u8]) -> (u64, u64, u64) {
    let mut lines = 0u64;
    let mut words = 0u64;
    let mut bytes = 0u64;
    for line in printed.split(|&b| b == b'\n') {
        if line.is_empty() {
            continue;
        }
        let name = line.strip_prefix(b"  ").unwrap_or(line);
        lines += 1;
        words += core::str::from_utf8(name)
            .expect("a listed name is not UTF-8")
            .split_ascii_whitespace()
            .count() as u64;
        bytes += name.len() as u64 + 1; // the newline the producer writes
    }
    (lines, words, bytes)
}

/// One builtin, two destinations, the same bytes.
///
/// `ls > out.txt` writes a listing into a file and prints nothing. The `ls` after it prints that
/// same listing (`>` created `out.txt` before the first listing was read, so both see it).
/// `wc < out.txt` then has to agree with what was printed, byte for byte, once the prompt's
/// two-space indent is taken off. The line spawns no process: the shell is both the producer and
/// the file end. See nifeos/record:notes/pipes/the-file-end.md.
#[test_case]
fn one_builtin_two_destinations_and_the_same_bytes() {
    let mut buf = [0u8; TRANSCRIPT_MAXIMUM];
    let Some(n) = transcript(&mut buf) else {
        crate::testing::skip!("no RedoxFS disk attached");
    };
    let t = &buf[..n];

    // `>` prints nothing. A redirection that quietly also printed would mean the bytes went two
    // places, and the whole claim is that they went to exactly one.
    let redirected = answer(t, b"ls > out.txt");
    assert!(
        redirected.iter().all(|b| b.is_ascii_whitespace()),
        "`ls > out.txt` printed {:?} instead of writing it to the file",
        core::str::from_utf8(redirected).unwrap_or("<not utf-8>"),
    );

    let printed = answer(t, b"ls");
    assert!(
        printed.windows(6).any(|w| w == b"alpha\n"),
        "the listing does not hold the fixture's own files, so it proves nothing: {:?}",
        core::str::from_utf8(printed).unwrap_or("<not utf-8>"),
    );
    assert!(
        printed.windows(8).any(|w| w == b"out.txt\n"),
        "`>` did not create the file it redirects into: {:?}",
        core::str::from_utf8(printed).unwrap_or("<not utf-8>"),
    );

    assert_eq!(
        counts(&answer(t, b"wc < out.txt")[2..]),
        listing_counts(printed),
        "the listing that went into the file is not the listing that went to the terminal",
    );
}

/// **Naming the file is the operator, unwritten** (milestone 31's input operand).
///
/// `wc out.txt` and `wc < out.txt` are the same designation said two ways, so the only assertion
/// worth making is that they answer the same thing: a pair that agrees cannot both have opened the
/// wrong file, and a constant would not have caught either of them opening it.
///
/// **What the child holds is a stream, not a file capability**, and that is deliberate rather than a
/// shortfall. The shell resolves the name and streams the bytes, so `wc` gets an endpoint it cannot
/// seek, re-read or point at a second name, which is narrower than the per-file capability
/// `fs_file_caretaker` serves. See nifeos/record:notes/grant-expression.md.
#[test_case]
fn naming_a_file_to_a_reader_is_the_operator_left_out() {
    let mut buf = [0u8; TRANSCRIPT_MAXIMUM];
    let Some(n) = transcript(&mut buf) else {
        crate::testing::skip!("no RedoxFS disk attached");
    };
    let t = &buf[..n];
    let operand = counts(&answer(t, b"wc out.txt")[2..]);
    assert_eq!(
        operand,
        counts(&answer(t, b"wc < out.txt")[2..]),
        "the same file, named two ways, came out as two different files",
    );
    // And it is a real count rather than two matching refusals, which the equality alone would
    // have been satisfied by.
    assert_eq!(operand, listing_counts(answer(t, b"ls")));
}

/// A named file reaches the head stage of a pipeline.
///
/// `wc out.txt | wc` puts the operand on the head of a pipeline; the planner resolves it, since
/// deciding that a trailing positional is a stream needs the manifest. An empty input slot does
/// not hang: `receive` answers `NoSuchSlot`, which is refused with a
/// `moho_abi::byte_sink::DecodeError` and reads as end of document, so a head fed nothing reports `0 0 0`. The assertion is derived
/// from the line above rather than a constant: the second `wc`'s byte total is the length of the
/// first one's answer, less the prompt's two-space indent. See notes/pipes.md, EXAMPLES.
#[test_case]
fn a_named_file_reaches_the_head_of_a_pipeline() {
    let mut buf = [0u8; TRANSCRIPT_MAXIMUM];
    let Some(n) = transcript(&mut buf) else {
        crate::testing::skip!("no RedoxFS disk attached");
    };
    let t = &buf[..n];
    let printed = &answer(t, b"wc out.txt")[2..];
    let piped = counts(&answer(t, b"wc out.txt | wc")[2..]);
    assert_eq!(
        piped,
        (1, 3, printed.len() as u64),
        "the head stage counted {:?} rather than {:?}",
        piped,
        core::str::from_utf8(printed).unwrap_or("<not utf-8>"),
    );
}

/// **And the same claim for a program's output**, which is the half `>` shares with `|`.
///
/// `date` is spawned twice from the same ELF. The first time the shell prints what arrives on
/// its result endpoint; the second time it writes it into a file. `date` is not told, and the
/// byte count `wc` reports for the file has to be the length of what was printed.
#[test_case]
fn one_program_two_destinations_and_the_same_bytes() {
    let mut buf = [0u8; TRANSCRIPT_MAXIMUM];
    let Some(n) = transcript(&mut buf) else {
        crate::testing::skip!("no RedoxFS disk attached");
    };
    let t = &buf[..n];

    let direct = answer(t, b"date");
    assert!(
        direct.starts_with(b"  ") && direct.ends_with(b"\n"),
        "date printed {:?}, which is not one line through the shell",
        core::str::from_utf8(direct).unwrap_or("<not utf-8>"),
    );
    let printed = &direct[2..];

    let (lines, words, bytes) = counts(&answer(t, b"wc < date.txt")[2..]);
    assert_eq!(
        bytes as usize,
        printed.len(),
        "the same date wrote {} bytes to the terminal and {bytes} into a file: {:?}",
        printed.len(),
        core::str::from_utf8(printed).unwrap_or("<not utf-8>"),
    );
    assert_eq!(lines, 1, "date prints one line either way");
    assert_eq!(
        words as usize,
        core::str::from_utf8(printed)
            .expect("date printed non-UTF-8")
            .split_ascii_whitespace()
            .count(),
        "the words differ between the two destinations",
    );
}

/// `>>` is `>` with the emptying left out; the script runs two commands twice, one character apart:
/// ```text
/// echo one > trunc.txt        echo one > app.txt
/// echo two > trunc.txt        echo two >> app.txt
/// ```
///
/// so the append file must hold exactly twice what the truncate file holds, in all three counts.
/// Doubling, not `(2, 2, 8)`, is a claim about the operator whatever `echo` prints; the truncate
/// arm is what says `>` still empties the file.
#[test_case]
fn append_keeps_what_truncate_throws_away() {
    let mut buf = [0u8; TRANSCRIPT_MAXIMUM];
    let Some(n) = transcript(&mut buf) else {
        crate::testing::skip!("no RedoxFS disk attached");
    };
    let t = &buf[..n];

    let (tl, tw, truncate_bytes) = counts(&answer(t, b"wc < trunc.txt")[2..]);
    assert!(
        truncate_bytes > 0,
        "the truncate arm wrote nothing, so the comparison below proves nothing",
    );
    assert_eq!(
        counts(&answer(t, b"wc < app.txt")[2..]),
        (tl * 2, tw * 2, truncate_bytes * 2),
        "`>>` did not keep the first line: `>` wrote ({tl}, {tw}, {truncate_bytes}) for the same two \
         commands, so append must be exactly twice that",
    );

    // **`>>` creates a name that is not there**, so it is not "open, then seek to the end":
    // there is nothing to open. On a fresh fixture that file holds exactly one copy of what
    // `echo one` writes; the assertion is stated as a whole number of copies because
    // `NIFE_KEEP_FILE_DISK=1` deliberately re-runs the suite against the image the last boot
    // left behind, and this line would then append to its own leftovers. Order-independent
    // either way, and it still fails on a `>>` that wrote a partial or a doubled line.
    assert_eq!(
        (tl, tw),
        (1, 1),
        "the truncate arm should be one line of one word; the check below assumes it",
    );
    let (fl, fw, fb) = counts(&answer(t, b"wc < fresh.txt")[2..]);
    assert!(
        fb >= truncate_bytes && fb % truncate_bytes == 0 && fl == fb / truncate_bytes && fw == fl,
        "`>> a-name-that-is-not-there` should have created it and written one line into it, \
         and reported some whole number of those lines; got ({fl}, {fw}, {fb}) against a \
         single line of ({tl}, {tw}, {truncate_bytes})",
    );
}

/// **A redirection that cannot be opened refuses the line rather than running it.**
///
/// `<` does not create, so `wc < nosuch.txt` is the filesystem's own sentence and nothing is
/// spawned. The alternative, an empty stream, would have `wc` truthfully report zero for a file
/// that does not exist, which is a number a person would believe.
///
/// And the manifest still wins over the capability: `least_authority_demo 9 > out.txt` is refused for having
/// no byte stream even in a shell that could open the file, because what a `>` needs is a
/// program with bytes and not a shell with a directory.
#[test_case]
fn a_redirection_that_cannot_be_backed_is_still_refused() {
    let mut buf = [0u8; TRANSCRIPT_MAXIMUM];
    let Some(n) = transcript(&mut buf) else {
        crate::testing::skip!("no RedoxFS disk attached");
    };
    let t = &buf[..n];

    let said = answer(t, b"wc < nosuch.txt");
    assert!(
        core::str::from_utf8(said)
            .unwrap_or("")
            .contains("no such name"),
        "`wc < nosuch.txt` must be the filesystem's refusal, not an empty stream: {:?}",
        core::str::from_utf8(said).unwrap_or("<not utf-8>"),
    );

    let said = answer(t, b"least_authority_demo 9 > out.txt");
    assert!(
        core::str::from_utf8(said)
            .unwrap_or("")
            .contains("byte stream"),
        "`least_authority_demo 9 > out.txt` should be refused for having no bytes: {:?}",
        core::str::from_utf8(said).unwrap_or("<not utf-8>"),
    );

    // **`2>` at a program that declares no second stream** (DECISIONS §67). The same shape as the
    // two above and the same reason: the manifest decides, at the prompt, with nothing spawned and
    // no file created. `wc` writes one stream and its diagnostics ride it, so there is nothing for
    // the operator to bind to, and saying so is not a permission being refused.
    let said = answer(t, b"wc out.txt 2> err.txt");
    assert!(
        core::str::from_utf8(said)
            .unwrap_or("")
            .contains("declares no second output"),
        "`wc ... 2> err.txt` should be refused for having no second stream: {:?}",
        core::str::from_utf8(said).unwrap_or("<not utf-8>"),
    );
}
