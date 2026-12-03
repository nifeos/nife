//! stdout/stderr over the **sink contract** (`moho_abi::byte_sink`, milestone 50), on the
//! endpoint the std slot convention puts in slot 1 (see `pal/nife/rt.rs`): SEND, register-only, up
//! to 16 bytes per message. Register-only is forced by substitutability: a sink that also required
//! a page mapped at an agreed address could not be swapped by putting a different capability in
//! this slot, and that is what redirection is here (notes/sink-protocol.md). stderr shares the
//! endpoint, so out and err interleave by 16-byte chunk (a caveat in notes/std.md).

//! # stdin
//!
//! A byte stream when the line gave one (milestone 784 (reuse what the tree wrote), item (f2)): a
//! streamed file or a pipe's read end at `rt::STDIN_STREAM_SLOT`, in the sink contract's frames up
//! to its EOF. The first `RECEIVE` also tests the slot: the kernel's refusal is a negative word,
//! which no frame begins with, and after it reads go to the console, for a program granted it
//! (milestone 892 (a std program at the prompt holds the network and a resolver)). Each read
//! `CALL`s the terminal endpoint at `rt::STDIN_SLOT`, badged as standard input, for up to eight
//! bytes of the line being typed, which the terminal echoes and edits. An empty slot answers an
//! error word rather than a count: end of input at once.

//! # A dead reader ends this program, and a missing one does not
//!
//! `moho_abi::byte_sink::classify` splits the two, and each is routed through std's own seam:
//!
//! - **No sink** ([`moho_abi::byte_sink::SendError::NoSink`]) is [`io::ErrorKind::Unsupported`], which
//!   [`is_ebadf`] accepts, so `io::stdio`'s `handle_ebadf` swallows it and the program runs on.
//! - **A destroyed sink** ([`moho_abi::byte_sink::SendError::Gone`]) is [`io::ErrorKind::BrokenPipe`],
//!   which `is_ebadf` rejects, so `println!` panics and (panic=abort) the process dies with the
//!   fault attributed: what a Rust program on Linux does when its reader exits, as `yes | head`
//!   needs. It is milestone 50's "`SIGPIPE` becomes a return code".

use crate::io;
use crate::sync::Mutex;
use crate::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use crate::sys::pal::nife::moho_abi::byte_sink;
use crate::sys::pal::nife::rt;

pub struct Stdin;
pub struct Stdout;
pub type Stderr = Stdout;

/// The refusal that means "this program holds no output stream". Not an error the caller should
/// act on; `is_ebadf` turns it back into success one layer up.
fn no_sink() -> io::Error {
    io::const_error!(
        io::ErrorKind::Unsupported,
        "this program was not granted an output sink"
    )
}

/// The refusal that must end the program: there *was* a sink and it has been destroyed.
fn sink_gone() -> io::Error {
    io::const_error!(
        io::ErrorKind::BrokenPipe,
        "the sink this program was writing to no longer exists"
    )
}

/// One message on the sink. Returns how many bytes it carried.
fn send_chunk(bytes: &[u8]) -> io::Result<usize> {
    let (words, n) = byte_sink::pack(bytes);
    match byte_sink::classify(rt::send(rt::STDOUT_SLOT, words.word_zero, words.word_one, words.word_two)) {
        Ok(()) => Ok(n),
        Err(byte_sink::SendError::Gone) => Err(sink_gone()),
        Err(byte_sink::SendError::NoSink) => Err(no_sink()),
    }
}

/// **Tell the sink the stream is over.** Called from the PAL's `cleanup`, which std's runtime runs
/// after `main` returns and after it has flushed stdout, so this is the last thing on the wire.
///
/// A file sink closes its handle here and the reader of a pipe stops reading; without it a reader
/// would block forever on a writer that has exited. Errors are dropped on purpose: a program on its
/// way out cannot act on one, and a sink that is already gone has already heard everything it needs.
pub fn end_of_stream() {
    let _ = rt::send(rt::STDOUT_SLOT, byte_sink::end_of_stream(), 0, 0);
}

impl Stdin {
    pub const fn new() -> Stdin {
        Stdin
    }
}

/// Bytes a read took from the terminal and a short buffer could not hold, kept for the next read:
/// the count in the top byte and up to seven bytes below it, little-endian.
static STDIN_AHEAD: AtomicU64 = AtomicU64::new(0);

/// Whether standard input is the byte stream at `rt::STDIN_STREAM_SLOT`: not yet asked, held, not
/// held (the console answers instead), or held and finished.
static STREAM: AtomicU8 = AtomicU8::new(STREAM_UNASKED);
const STREAM_UNASKED: u8 = 0;
const STREAM_HELD: u8 = 1;
const STREAM_ABSENT: u8 = 2;
const STREAM_ENDED: u8 = 3;

/// The bytes of the last frame a short read could not take: the frame, where the rest starts, and
/// where it ends.
static STREAM_AHEAD: Mutex<([u8; byte_sink::MAXIMUM_INLINE_BYTES], usize, usize)> =
    Mutex::new(([0; byte_sink::MAXIMUM_INLINE_BYTES], 0, 0));

/// One read from the byte stream, or `None` when the slot turned out to be empty and the console
/// should answer instead.
fn read_stream(buf: &mut [u8]) -> Option<usize> {
    let mut ahead = STREAM_AHEAD.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let (frame, at, end) = &mut *ahead;
        if *at < *end {
            let took = (*end - *at).min(buf.len());
            buf[..took].copy_from_slice(&frame[*at..*at + took]);
            *at += took;
            return Some(took);
        }
        if STREAM.load(Ordering::Relaxed) == STREAM_ENDED {
            return Some(0);
        }
        let (w0, w1, w2) = rt::receive(rt::STDIN_STREAM_SLOT);
        if (w0 as i64) < 0 && STREAM.load(Ordering::Relaxed) == STREAM_UNASKED {
            STREAM.store(STREAM_ABSENT, Ordering::Relaxed);
            return None;
        }
        STREAM.store(STREAM_HELD, Ordering::Relaxed);
        match byte_sink::Message::decode(byte_sink::MessageWords::new(w0, w1, w2), frame) {
            Ok(byte_sink::Message::Bytes(n)) => {
                *at = 0;
                *end = n;
            }
            // A refused frame ends the input rather than being skipped, `mdr`'s and `wc`'s rule:
            // a document silently missing a paragraph cannot be told from one that never had it.
            Ok(byte_sink::Message::EndOfStream) | Err(_) => {
                STREAM.store(STREAM_ENDED, Ordering::Relaxed);
                return Some(0);
            }
        }
    }
}

impl io::Read for Stdin {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if STREAM.load(Ordering::Relaxed) != STREAM_ABSENT
            && let Some(n) = read_stream(buf)
        {
            return Ok(n);
        }
        let ahead = STDIN_AHEAD.swap(0, Ordering::Relaxed);
        let (n, packed) = match (ahead >> 56) as usize {
            0 => {
                let (n, packed) = rt::call(rt::STDIN_SLOT, rt::STDIN_READ_REQUEST, 0);
                // A count is 0 to 8; anything else is a refusal (an empty slot, a raw-mode
                // terminal), and a refusal is end of input.
                (if n > 8 { 0 } else { n as usize }, packed)
            }
            n => (n, ahead & ((1 << 56) - 1)),
        };
        let bytes = packed.to_le_bytes();
        let took = n.min(buf.len());
        buf[..took].copy_from_slice(&bytes[..took]);
        if took < n {
            let mut rest = [0u8; 8];
            rest[..n - took].copy_from_slice(&bytes[took..n]);
            STDIN_AHEAD.store(((n - took) as u64) << 56 | u64::from_le_bytes(rest), Ordering::Relaxed);
        }
        Ok(took)
    }
}

impl Stdout {
    pub const fn new() -> Stdout {
        Stdout
    }
}

impl io::Write for Stdout {
    /// Writes as much as fits and reports it, which is what `Write` asks for; `write_all` loops.
    /// A partial write that then fails is reported as the bytes that landed, so the caller cannot
    /// mistake a torn write for a whole one.
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut written = 0;
        while written < buf.len() {
            match send_chunk(&buf[written..]) {
                Ok(n) => written += n,
                Err(e) if written == 0 => return Err(e),
                Err(_) => break,
            }
        }
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// **The buffer `io::stdin()` reads through.** Zero would hand every read an empty buffer, which
/// reads as end of input before the terminal is asked. A reply carries at most eight bytes, so a
/// small buffer loses nothing.
pub const STDIN_BUF_SIZE: usize = 64;

/// **The seam that decides whether a failed print is fatal.** `io::stdio`'s `handle_ebadf` swallows
/// an error this accepts and propagates everything else, and a propagated error makes `println!`
/// panic. Only the no-sink refusal is accepted, so a dead sink is fatal and a missing one is not.
pub fn is_ebadf(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::Unsupported
}

pub fn panic_output() -> Option<impl io::Write> {
    Some(Stdout::new())
}
