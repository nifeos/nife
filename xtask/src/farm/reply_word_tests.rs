//! Host tests for std's reply-word classifier, which reads a file-system reply under both error
//! conventions. They compile the overlay file itself against the `moho_abi` crate std copies, so
//! what they prove is what std builds.

/// What the overlay file names as `super::service_error`.
mod service_error {
    pub use moho_abi::service_error::*;
}

#[path = "../../../patches/std-nife/overlay/std/src/sys/fs/nife/reply_word.rs"]
mod reply_word;

use reply_word::{ReplyWord, classify};

fn word(signed: i64) -> u64 {
    signed as u64
}

#[test]
fn a_word_that_is_not_negative_is_a_result() {
    assert_eq!(classify(0), ReplyWord::Result(0));
    assert_eq!(classify(4096), ReplyWord::Result(4096));
    assert_eq!(classify(i64::MAX as u64), ReplyWord::Result(i64::MAX as u64));
}

#[test]
fn the_errno_range_runs_from_minus_one_to_minus_255() {
    assert_eq!(classify(word(-1)), ReplyWord::Errno(1));
    assert_eq!(classify(word(-20)), ReplyWord::Errno(20));
    assert_eq!(classify(word(-62)), ReplyWord::Errno(62));
    assert_eq!(classify(word(-255)), ReplyWord::Errno(255));
}

#[test]
fn the_service_range_runs_from_minus_256_to_minus_4095() {
    assert_eq!(classify(word(-256)), ReplyWord::Service(-256));
    assert_eq!(classify(word(-4095)), ReplyWord::Service(-4095));
}

/// The two ranges meet with no gap and no overlap: -255 is the last errno word and -256 the first
/// service word, and the bounds are the ones `moho_abi` publishes.
#[test]
fn the_ranges_meet_at_the_first_service_code() {
    assert_eq!(service_error::FIRST_SERVICE_CODE, -256);
    assert_eq!(service_error::LAST_SERVICE_CODE, -4095);
    let first = service_error::FIRST_SERVICE_CODE;
    assert_eq!(classify(word(first + 1)), ReplyWord::Errno(255));
    assert_eq!(classify(word(first)), ReplyWord::Service(first));
}

#[test]
fn a_word_below_the_last_service_code_breaks_the_protocol() {
    assert_eq!(classify(word(-4096)), ReplyWord::ProtocolViolation);
    assert_eq!(classify(word(i64::MIN)), ReplyWord::ProtocolViolation);
}

/// Every code a server can send today reads as a service word, never as errno.
#[test]
fn every_named_code_reads_as_a_service_word() {
    use service_error::{Code, Decoded};
    let mut named = 0;
    for signed in service_error::LAST_SERVICE_CODE..=service_error::FIRST_SERVICE_CODE {
        if let Some(Decoded::Code(code)) = Code::from_word(signed) {
            assert_eq!(classify(word(code.word())), ReplyWord::Service(signed));
            named += 1;
        }
    }
    assert!(named > 0, "moho_abi names no service code");
}
