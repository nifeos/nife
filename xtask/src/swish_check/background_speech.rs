//! **What a background job says, taken out of the transcript as it arrives** (`script/swish-check`).
//!
//! A background job writes to the terminal's sink whenever it likes, over whatever the prompt is
//! doing, and the shell does not paint its prompt again. So `$ ` can be out, and the shell reading,
//! while the transcript ends in the tail of the job's sentence. Every wait in [`super`] reads a
//! bare prompt at the transcript's end, so the sentence comes out first.
//!
//! # The gate never presses Enter on an empty line
//!
//! The sentence's newline after a bare `$ ` reads exactly as an Enter on an empty line does. Taking
//! it out leaves the transcript ending at that prompt, which is true of the job's newline (the shell
//! is still reading) and false of an Enter's (the shell has the line and owes another prompt). The
//! filter cannot tell them apart, so no scripted line may be empty at its Enter;
//! `no_scripted_line_is_empty_at_its_enter` holds it.
//!
//! # BUGS
//!
//! - The sentence's newline is a write of its own. It is recognized directly after the sentence,
//!   at a line start or after a bare prompt. One that lands inside another line (between two
//!   writes of one answer, or inside an echo) stays in, and the filter goes on waiting for one until
//!   the next speaker. If it breaks an echo or a wanted phrase the run fails. The scripts keep a
//!   speaking job's next line a `wait`, which a test holds, so that window is one line wide.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by lane/swish-prompt-wait.

/// The sentence `fixtures/src/job_sleeper.rs` says when it wakes, cut where the terminal's sink cuts
/// it: `terminal_sink_caretaker` prints eight bytes a call, and another writer's whole call can land
/// between any two. The newline is the last piece, which [`BackgroundSpeechFilter`] handles apart.
const PIECES: [&str; 2] = {
    let (first, second) = "the sleeper woke".split_at(8);
    [first, second]
};

/// Whether `typed` starts a job in the background that will speak on its own: a `job_sleeper` with
/// a delay. `0` waits for ever and says nothing.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/swish-prompt-wait.
pub(super) fn speaks_in_the_background(typed: &str) -> bool {
    let mut words = typed.split_whitespace();
    words.next() == Some("job_sleeper")
        && words.next().is_some_and(|delay| delay != "0")
        && words.last() == Some("&")
}

/// **Takes one background sentence out of the stream for each one expected**, and emits everything
/// else as it came. Expecting none, it emits every byte, so a foreground job's same sentence and
/// any prompt that never returns read as they always did.
///
/// Output is only ever appended to. A tail that could start the next piece is held until it is one
/// or is not; no piece starts as `$ ` ends, so a prompt is never held.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/swish-prompt-wait.
#[derive(Default)]
pub(super) struct BackgroundSpeechFilter {
    expected: usize,
    /// Which piece comes next; `PIECES.len()` is the newline.
    next: usize,
    pending: String,
    /// Everything since the last line start emitted, to tell a bare prompt from a line.
    line: String,
    /// Nothing has been emitted since the sentence's last words came out.
    just_spoke: bool,
}

/// Whether the shell is at a bare prompt with nothing echoed since: the one way every wait reads it.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/swish-prompt-wait.
pub(super) fn ends_at_a_prompt(transcript: &str) -> bool {
    transcript.ends_with("$ ")
}

impl BackgroundSpeechFilter {
    /// One more background job will speak. A last sentence whose newline was never recognized is
    /// given up, so it cannot hide this one's.
    pub(super) fn expect_one(&mut self) {
        if self.next == PIECES.len() {
            self.next = 0;
            self.expected -= 1;
        }
        self.expected += 1;
    }

    /// Feed the next chunk, appending to `out` all of it that is not the sentence.
    pub(super) fn feed(&mut self, chunk: &str, out: &mut String) {
        self.pending.push_str(chunk);
        loop {
            if self.expected == 0 {
                return self.emit(self.pending.len(), out);
            }
            let Some(piece) = PIECES.get(self.next) else {
                let Some(at) = self.newline() else {
                    return self.emit(self.pending.len(), out);
                };
                self.emit(at, out);
                self.pending.drain(..1);
                self.next = 0;
                self.expected -= 1;
                continue;
            };
            if let Some(at) = self.pending.find(piece) {
                self.emit(at, out);
                self.pending.drain(..piece.len());
                self.next += 1;
                self.just_spoke = true;
                continue;
            }
            let keep = (1..piece.len())
                .rev()
                .find(|&n| self.pending.ends_with(&piece[..n]))
                .unwrap_or(0);
            self.emit(self.pending.len() - keep, out);
            return;
        }
    }

    /// Where in `pending` the sentence's own newline is: one no shell line ends with, because the
    /// line is empty or is a bare prompt, or the one right behind the sentence.
    fn newline(&self) -> Option<usize> {
        if self.just_spoke && self.pending.starts_with('\n') {
            return Some(0);
        }
        let mut start = 0;
        for (at, _) in self.pending.match_indices('\n') {
            let carried = if start == 0 { self.line.as_str() } else { "" };
            let line = format!("{carried}{}", &self.pending[start..at]);
            if line.is_empty() || line == "$ " {
                return Some(at);
            }
            start = at + 1;
        }
        None
    }

    fn emit(&mut self, bytes: usize, out: &mut String) {
        if bytes == 0 {
            return;
        }
        let text: String = self.pending.drain(..bytes).collect();
        self.just_spoke = false;
        match text.rfind('\n') {
            Some(at) => self.line = text[at + 1..].to_string(),
            None => self.line.push_str(&text),
        }
        out.push_str(&text);
    }
}

#[cfg(test)]
mod tests;
