//! **The three-word messages the shell and `feed_relay` exchange** (nifeos/nife#5385): a `GO` from
//! the shell, a `READY` from the relay, and then the byte-sink messages the relay forwards to the
//! head stage. The two control words carry an opcode top byte that
//! [`moho_abi::byte_sink::Message::decode`] refuses, so a byte sink never accepts either as a
//! message of its own.
//!
//! A new `SEND` operation or a spawn-protocol word was considered and refused; the relay reuses the
//! three words a `SEND` already carries and the existing byte-sink framing.
//!
//! Name: provisional, minted 2026-12-27 (UTC) by lane/5385-swish-feed-relay.

/// The shell's first word to `feed_relay`: it may feed the head stage. The top byte (`0x47`) is an
/// opcode `moho_abi::byte_sink::Message::decode` refuses.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5385-swish-feed-relay.
pub const GO_WORD: u64 = 0x474f_0000_0000_0001;

/// The relay's word back to the shell: it is ready for the next chunk. The top byte (`0x52`) is an
/// opcode `moho_abi::byte_sink::Message::decode` refuses.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5385-swish-feed-relay.
pub const READY_WORD: u64 = 0x5244_0000_0000_0002;

/// The three words of a `GO` message, the first message the shell sends on the relay's input.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5385-swish-feed-relay.
pub const fn go() -> (u64, u64, u64) {
    (GO_WORD, 0, 0)
}

/// The three words of a `READY` message, the relay's answer before each chunk.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5385-swish-feed-relay.
pub const fn ready() -> (u64, u64, u64) {
    (READY_WORD, 0, 0)
}

/// Whether `words` is a `GO` message: the word with both trailing words zero.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5385-swish-feed-relay.
pub const fn is_go(words: (u64, u64, u64)) -> bool {
    words.0 == GO_WORD && words.1 == 0 && words.2 == 0
}

/// Whether `words` is a `READY` message: the word with both trailing words zero.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5385-swish-feed-relay.
pub const fn is_ready(words: (u64, u64, u64)) -> bool {
    words.0 == READY_WORD && words.1 == 0 && words.2 == 0
}

#[cfg(test)]
mod tests {
    use moho_abi::byte_sink::{DecodeError, MAXIMUM_INLINE_BYTES, Message, MessageWords};

    use super::*;

    fn decode(words: (u64, u64, u64)) -> Result<Message, DecodeError> {
        let mut buf = [0u8; MAXIMUM_INLINE_BYTES];
        Message::decode(MessageWords::new(words.0, words.1, words.2), &mut buf)
    }

    #[test]
    fn the_control_words_are_distinct_and_a_byte_sink_refuses_both() {
        assert_ne!(GO_WORD, READY_WORD);
        assert!(matches!(
            decode(go()),
            Err(DecodeError::UnknownOperation { .. })
        ));
        assert!(matches!(
            decode(ready()),
            Err(DecodeError::UnknownOperation { .. })
        ));
    }

    #[test]
    fn each_word_matches_only_its_own_message() {
        assert!(is_go(go()));
        assert!(is_ready(ready()));
        assert!(!is_go(ready()));
        assert!(!is_ready(go()));
    }

    #[test]
    fn a_nonzero_trailing_word_is_not_a_control_message() {
        for words in [
            (GO_WORD, 1, 0),
            (GO_WORD, 0, 1),
            (READY_WORD, 1, 0),
            (READY_WORD, 0, 1),
        ] {
            assert!(!is_go(words), "{words:#x?} was accepted as GO");
            assert!(!is_ready(words), "{words:#x?} was accepted as READY");
        }
    }
}
