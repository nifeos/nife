//! Tests of the background speech filter and of the scripts it lets type on.

use super::*;
use crate::swish_check::script::{
    BLOCK_DRIVER_RESTART_SCRIPT, FAULT_RELAY_SCRIPT, FILE_SERVICE_RESTART_SCRIPT,
    SWISH_CHECK_AFTER_REBOOT, SWISH_CHECK_KEYBOARD_BOOT, SWISH_CHECK_SCRIPT,
};

/// The transcript of an x86_64 run of 2026-12-03 (UTC) that failed with "the prompt never came back
/// to take `kill -9 %1`", from the line that started the speaker to the end, byte for byte.
// `concat!` because the spell checker reads the cut word as a misspelling.
const RECORDED: &str = concat!(
    "$ job_sleeper 2500 --mem 4 &\n",
    "  [2] job_sleeper running in the background\n",
    "$ jobs\n",
    "  [1] job_sleeper running\n",
    "  [2] job_sleeper running\n",
    "$ kill %1\n",
    "the s",
    "lee  kill: that job has no cooperative stop; kill -9 %N tears it down\n",
    "per woke$ \n",
);

/// [`RECORDED`] as the terminal's lines would read with no job speaking over them.
const WITHOUT_THE_JOB: &str = "\
$ job_sleeper 2500 --mem 4 &
  [2] job_sleeper running in the background
$ jobs
  [1] job_sleeper running
  [2] job_sleeper running
$ kill %1
  kill: that job has no cooperative stop; kill -9 %N tears it down
$ ";

/// What the checks read of `chunks`, with `expected` speakers.
fn read(expected: usize, chunks: &[&str]) -> String {
    let mut filter = BackgroundSpeechFilter::default();
    for _ in 0..expected {
        filter.expect_one();
    }
    let mut out = String::new();
    for chunk in chunks {
        filter.feed(chunk, &mut out);
    }
    out
}

/// **The recorded failure shows its prompt**, wherever the console's reads cut it.
#[test]
fn the_recorded_transcript_shows_its_prompt() {
    for at in 0..=RECORDED.len() {
        let (a, b) = RECORDED.split_at(at);
        let out = read(1, &[a, b]);
        assert_eq!(out, WITHOUT_THE_JOB, "cut at {at}");
        assert!(ends_at_a_prompt(&out));
    }
}

/// **A prompt that never returns stays missing**: the same speech with the prompt withheld, and
/// with the shell's answer withheld too, leaves nothing for the wait to match.
#[test]
fn a_prompt_that_never_came_back_is_still_missing() {
    let lost = RECORDED.replace("per woke$ \n", "per woke\n");
    assert!(!ends_at_a_prompt(&read(1, &[&lost])));
    assert!(!ends_at_a_prompt(&read(
        1,
        &["$ kill %1\nthe sleeper woke\n"]
    )));
}

/// The job's newline, in each place it can be told from the shell's own.
#[test]
fn the_sentence_comes_out_at_a_prompt_and_around_one() {
    for text in [
        "$ the sleeper woke\n",
        "the sleeper woke\n$ ",
        concat!("the s", "lee$ per woke\n"),
        "the sleeper woke$ \n",
    ] {
        assert_eq!(read(1, &[text]), "$ ", "{text:?}");
    }
    assert_eq!(read(1, &["$ wathe sleeper woke\nit %1\n"]), "$ wait %1\n");
}

/// A sentence nobody expects stays, and so does the second of one expected: a foreground job's is
/// its answer.
#[test]
fn only_an_expected_sentence_comes_out() {
    let spoken = "$ job_sleeper 40 --mem 4\nthe sleeper woke\n$ ";
    assert_eq!(read(0, &[spoken]), spoken);
    assert_eq!(read(1, &["the sleeper woke\n", spoken]), spoken);
    // Not the sentence at all: a held tail is given back.
    assert_eq!(read(1, &["the s", "hell\n$ "]), "the shell\n$ ");
    assert_eq!(read(1, &["$ \n$ "]), "$ \n$ ");
}

/// **A newline inside another line stays, and does not cost the next speaker its own removal.** An
/// aarch64 sweep of the delay printed the first line.
#[test]
fn an_unrecognized_newline_does_not_hide_the_next_speaker() {
    let mut filter = BackgroundSpeechFilter::default();
    let mut out = String::new();
    filter.expect_one();
    filter.feed("the sleeper woke  [\n1] job_sleeper done\n$ ", &mut out);
    assert_eq!(out, "  [\n1] job_sleeper done\n$ ");
    filter.expect_one();
    filter.feed("jobs\n$ the sleeper woke\n", &mut out);
    assert!(ends_at_a_prompt(&out), "{out:?}");
}

#[test]
fn a_speaker_is_a_sleeper_with_a_delay_in_the_background() {
    assert!(speaks_in_the_background("job_sleeper 2500 --mem 4 &"));
    assert!(!speaks_in_the_background("job_sleeper 0 --mem 4 &"));
    assert!(!speaks_in_the_background("job_sleeper 40 --mem 4"));
    assert!(!speaks_in_the_background("interrupt_heeder &"));
}

/// **The line after a speaker is the `wait` it speaks under**, which is the one prompt whose answer
/// the shell writes after the job has ended. See this module's `BUGS`.
#[test]
fn every_background_speaker_is_waited_for_by_the_next_line() {
    let mut speakers = 0;
    for script in [&SWISH_CHECK_SCRIPT[..], &SWISH_CHECK_AFTER_REBOOT[..]] {
        for (i, line) in script.iter().enumerate() {
            if speaks_in_the_background(line.typed) {
                speakers += 1;
                assert!(
                    script[i + 1].typed.starts_with("wait %"),
                    "`{}` speaks while `{}` is typed",
                    line.typed,
                    script[i + 1].typed
                );
            }
        }
    }
    assert_eq!(speakers, 2);
}

/// **An Enter on an empty line would pass for the job's newline**, so no line of any script is empty
/// when its Enter goes. The first half shows the mistake: one prompt has been painted, its Enter is
/// taken out, and the wait would believe the shell is ready before it has painted the next.
#[test]
fn no_scripted_line_is_empty_at_its_enter() {
    let stuck = "$ jobs\nthe sleeper woke  [\n1] job_sleeper done\n$ \n";
    assert!(ends_at_a_prompt(&read(1, &[stuck])));

    for script in [
        &SWISH_CHECK_SCRIPT[..],
        &SWISH_CHECK_AFTER_REBOOT[..],
        FILE_SERVICE_RESTART_SCRIPT,
        FAULT_RELAY_SCRIPT,
        BLOCK_DRIVER_RESTART_SCRIPT,
        SWISH_CHECK_KEYBOARD_BOOT,
    ] {
        for line in script {
            assert!(!line.echoed.trim().is_empty(), "{:?}", line.typed);
        }
    }
}
