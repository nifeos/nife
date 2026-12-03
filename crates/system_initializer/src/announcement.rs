//! What the progenitor says: [`OutputWindow::announce`], the one sentence at a time it prints at the
//! terminal before the shell starts, and `sentence`, which composes one without an allocator. A private
//! module of the crate root, under §279 (the system-initializer crate root splits into private
//! modules).
//!
//! Name: provisional (milestone 843's lane, 2026-10-11 UTC).

use super::*;
use crate::boot_steps::Terminal;

/// **The shell's output page, mapped here** at [`PROGENITOR_SHELL_OUTPUT_VIRTUAL_ADDRESS`], and the
/// terminal it is read through. The one way to make one is to map the page, and
/// [`give_up`](Self::give_up) takes it, so nothing can announce before the page is mapped or after
/// it is gone. A step that runs before either records what it has to say ([`Refusals`]).
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/announce-needs-its-window.
pub(super) struct OutputWindow {
    terminal: Terminal,
}

impl OutputWindow {
    /// The window onto `terminal`'s output page, its page tables from `memory`; `None` if it will
    /// not map.
    pub(super) fn map(terminal: Terminal, memory: u64) -> Option<Self> {
        map_page_frame(
            terminal.out,
            PROGENITOR_SHELL_OUTPUT_VIRTUAL_ADDRESS,
            true,
            memory,
        )
        .then_some(Self { terminal })
    }

    /// **Say one sentence at the terminal**, through the line discipline, the way the shell does:
    /// stage the bytes in the shell's output page and `CALL` `Operation::WRITE`.
    ///
    /// The only thing this process ever prints, and it is called before the shell is started so
    /// nothing else is writing that page. It exists for the negative control: a claim about what
    /// the progenitor can no longer do is worth only as much as the check behind it, and only the
    /// holder can run that check.
    pub(super) fn announce(&self, text: &[u8]) {
        let out = PROGENITOR_SHELL_OUTPUT_VIRTUAL_ADDRESS as *mut u8;
        for (i, &b) in text.iter().enumerate() {
            // SAFETY: the shell's output frame is mapped read/write here for as long as `self`
            // exists, and one line is far under a page.
            unsafe { core::ptr::write_volatile(out.add(i), b) };
        }
        call(
            self.terminal.ep,
            proto::request(proto::Operation::WRITE, text.len())
                .expect("a count the operation takes"),
            0,
        );
    }

    /// **Give up the page**, the capability and the mapping (milestone 95 (an unmap primitive),
    /// §249 (a running address space stays nameable)), so this process cannot read what the shell
    /// prints or write into it.
    pub(super) fn give_up(self) {
        capability_delete(self.terminal.out);
        process_builder::give_up_own_page(PROGENITOR_SHELL_OUTPUT_VIRTUAL_ADDRESS);
    }
}

/// **What the boot went without because the table does not vouch for it**, one line each, decided
/// before any [`OutputWindow`] exists and said through one before the prompt.
///
/// Name: provisional, minted 2026-12-03 (UTC) by lane/announce-needs-its-window.
#[derive(Clone, Copy, Default)]
pub(super) struct Refusals {
    pub(super) clock: Option<&'static [u8]>,
    pub(super) file_service: Option<&'static [u8]>,
    pub(super) tree: Option<&'static [u8]>,
}

impl Refusals {
    /// Say each one.
    pub(super) fn announce(self, window: &OutputWindow) {
        for line in [self.clock, self.file_service, self.tree]
            .into_iter()
            .flatten()
        {
            window.announce(line);
        }
    }
}

/// The buffer one printed sentence is composed in. A page would fit, but the sentences are one line
/// each and a fixed frame-local buffer is what keeps [`sentence`] free of an allocator.
pub(super) const SENTENCE: usize = 192;

/// Compose `prefix name name ... suffix` into `buf`, skipping empty names.
///
/// A hand-rolled `write!` because there is no allocator and `core::fmt` would drag its machinery
/// into a program whose whole job is to be small. It **truncates** rather than failing: a diagnostic
/// cut short still names the first thing that went wrong, and the alternative is a refusal that says
/// nothing at all.
pub(super) fn sentence<'b>(
    buf: &'b mut [u8; SENTENCE],
    prefix: &[u8],
    names: &[&str],
    suffix: &[u8],
) -> &'b [u8] {
    fn push(buf: &mut [u8; SENTENCE], n: &mut usize, src: &[u8]) {
        for &b in src {
            if *n < SENTENCE {
                buf[*n] = b;
                *n += 1;
            }
        }
    }
    let mut n = 0usize;
    push(buf, &mut n, prefix);
    for name in names {
        if name.is_empty() {
            continue;
        }
        push(buf, &mut n, b" ");
        push(buf, &mut n, name.as_bytes());
    }
    push(buf, &mut n, suffix);
    &buf[..n]
}
