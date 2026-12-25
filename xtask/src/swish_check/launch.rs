//! **What a leg does after its script**: keystrokes over the monitor, the reboot phase, the
//! graphical terminal's launch, and the `rg` walk. See nifeos/record:notes/swish-check-harness.md, "What a leg
//! does after its script".
//!
//! Name: provisional (milestone 847's lane, 2026-10-11 UTC; §280 (the swish-check harness
//! splits into submodules, with its script in one)).

use std::io::Write;
use std::time::{Duration, Instant};

use driver_process_contract::display;

use super::*;

/// **How the graphical launch's one key press reaches the session** (milestone 632 (graphics on
/// demand)). [`swish_check_boot`] boots the normal UART system with a virtio-gpu, and
/// [`launch_graphical_terminal`] types `graphical_terminal`, then presses one key and requires its
/// echo on the screen.
///
/// Neither the screen nor the session can tell which variant a byte came by, so a change that made
/// it matter turns exactly one run red. Any `$ ` on the screen is the proof, since a
/// capability-slot collision anywhere in the session's build fails in total silence. See
/// nifeos/record:notes/swish-check-harness.md, "What a leg does after its script".
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Keystrokes {
    /// A virtio-input device, pressed with the monitor's `sendkey`. Milestone 177.
    Device,
    /// The guest's own UART, typed down the child's stdin (`-serial stdio`), with no keyboard
    /// attached. Milestone 192 (a keyboard on real silicon), option A, and the only source any of
    /// the three real machines has: the session reads the boot's line discipline raw, the shell's
    /// own §227 (how Tab reaches the shell) shape, and paints the echo itself.
    Serial,
}

/// The firmware line a reset must come back through, where the architecture has firmware of its own
/// between the reset and the kernel: OpenSBI on riscv64, OVMF and `uefi_loader` on `x86_64`. aarch64
/// `virt` boots `-kernel` with nothing in between, so there the second banner is the proof.
fn firmware_marker(arch: &str) -> Option<&'static str> {
    match arch {
        "riscv64" => Some("OpenSBI"),
        "x86_64" => Some("uefi_loader"),
        _ => None,
    }
}

/// **Type `reboot` and see the machine come back** (milestone 805 (`reboot` at the prompt), the
/// phase ending each leg's first boot). It writes a file, types `reboot`, and asks for, in order:
/// - `reboot`'s own report that its sync was answered (the block server's count of completed
///   `blk::FLUSH`es, through its sync-only capability), before the kernel's first `reboot:` line;
/// - no word of a PMIC route before that line, since no machine this check boots has one, so
///   `reboot` went to the reboot object alone;
/// - the kernel's attempt line, and no refusal;
/// - the firmware's line where there is firmware ([`firmware_marker`]);
/// - a second prompt banner, then `wc reboot.txt` answering `1 3 18`.
///
/// Every error is prefixed `reboot phase:`. The sync line is the sync's evidence, since under QEMU
/// the host cache outlives a guest reset and the read-back cannot fail for want of one.
pub(super) fn reboot_phase(
    arch: &str,
    stdin: &mut std::process::ChildStdin,
    seen: &std::sync::Arc<std::sync::Mutex<String>>,
) -> Result<String, String> {
    use RebootPhase as P;
    let mut phase = RebootPhase { seen, stdin };
    if !phase.wait_prompt(P::LINE_SECONDS) {
        return Err(P::failure(
            "the first boot was not at a bare prompt when the phase began",
        ));
    }
    let at = phase.len();
    phase.type_line(P::WRITE_LINE)?;
    if phase
        .wait_after(at, &format!("{}\n", P::WRITE_LINE), P::LINE_SECONDS)
        .is_none()
        || !phase.wait_prompt(P::LINE_SECONDS)
    {
        return Err(P::failure(&format!(
            "`{}` never came back to a prompt",
            P::WRITE_LINE
        )));
    }
    let typed = phase.len();
    phase.type_line("reboot")?;
    let Some(asked) = phase.wait_after(typed, P::KERNEL_ASKED, P::LINE_SECONDS) else {
        return Err(P::failure(
            "the kernel never said it was asked to restart the machine",
        ));
    };
    let before = phase.text()[typed..asked].to_string();
    if !before.contains(P::SYNCED) {
        return Err(P::failure(&format!(
            "`reboot` reached the kernel without reporting a completed sync (no {:?} \
             before the kernel's line): {:?}",
            P::SYNCED,
            before.trim()
        )));
    }
    if before.contains(P::ROUTE) {
        return Err(P::failure(&format!(
            "`reboot` asked a PMIC route on a machine that has none ({:?} before the kernel's \
             line): {:?}",
            P::ROUTE,
            before.trim()
        )));
    }
    phase.come_back(arch, asked)?;
    let at = phase.len();
    phase.type_line(P::READ_LINE)?;
    if phase
        .wait_after(at, P::READ_ANSWER, P::LINE_SECONDS)
        .is_none()
    {
        return Err(P::failure(&format!(
            "`{}` after the reset did not answer {:?}: the file the first boot \
             wrote is not there",
            P::READ_LINE,
            P::READ_ANSWER
        )));
    }
    let synced = before
        .lines()
        .find(|l| l.contains(P::SYNCED))
        .unwrap_or("")
        .trim()
        .to_string();
    Ok(format!(
        "swish-check ({arch}): typed `reboot`; {synced}; the machine reset{} and came back to a \
         prompt, and `{}` read back what the first boot wrote",
        firmware_marker(arch).map_or(String::new(), |fw| format!(" through {fw}")),
        P::READ_LINE
    ))
}

/// The console [`reboot_phase`] types at and reads, and what it types and waits for.
struct RebootPhase<'a> {
    seen: &'a std::sync::Arc<std::sync::Mutex<String>>,
    stdin: &'a mut std::process::ChildStdin,
}

impl RebootPhase<'_> {
    const BOOT_SECONDS: u64 = SWISH_CHECK_BOOT_SECONDS;
    const LINE_SECONDS: u64 = SWISH_CHECK_X86_LINE_SECONDS;
    const WRITE_LINE: &str = "echo survives a reboot > reboot.txt";
    const READ_LINE: &str = "wc reboot.txt";
    // `survives a reboot` and its newline: 18 bytes, 3 words, 1 line.
    const READ_ANSWER: &str = "1 3 18";
    // Without the `reboot:` prefix on purpose: the shell's next prompt can land inside the
    // kernel's line ("reboo$t:  the kernel was..."). The tail is the claim.
    const KERNEL_ASKED: &str = "the kernel was asked to restart the machine";
    const KERNEL_REFUSED: &str = "the firmware refused the reset";
    const SYNCED: &str = "reboot: filesystem synced";
    // `reboot`'s words when it holds a PMIC route (milestone 1062 (the device control planes
    // leave the kernel), step 5). No machine this check boots has one, so they must never appear:
    // `reboot` went to the reboot object alone.
    const ROUTE: &str = "the board's power controller";

    /// Every error this phase returns names it, so a red leg says it was the reboot and not a
    /// scripted line.
    fn failure(why: &str) -> String {
        format!("reboot phase: {why}")
    }

    fn text(&self) -> String {
        degauge(&self.seen.lock().expect("transcript lock"))
    }

    fn len(&self) -> usize {
        self.text().len()
    }

    /// Where `needle` first appears after `from` in the degauged transcript, waiting up to `seconds`.
    fn wait_after(&self, from: usize, needle: &str, seconds: u64) -> Option<usize> {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < deadline {
            let t = self.text();
            if let Some(at) = t.get(from..).and_then(|rest| rest.find(needle)) {
                return Some(from + at);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    }

    fn wait_prompt(&self, seconds: u64) -> bool {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < deadline {
            if ends_at_a_prompt(&self.seen.lock().expect("transcript lock")) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    fn type_line(&mut self, line: &str) -> Result<(), String> {
        writeln!(self.stdin, "{line}")
            .and_then(|()| self.stdin.flush())
            .map_err(|e| format!("reboot phase: could not type `{line}`: {e}"))
    }

    /// **From the kernel's restart line to a bare prompt on the second boot**: the firmware's line
    /// where there is firmware, no refusal, a second banner, and its prompt.
    fn come_back(&mut self, arch: &str, asked: usize) -> Result<(), String> {
        let resumed = match firmware_marker(arch) {
            Some(fw) => match self.wait_after(asked, fw, Self::BOOT_SECONDS) {
                Some(at) => at,
                None => {
                    let refused = self.text()[asked..].contains(Self::KERNEL_REFUSED);
                    return Err(Self::failure(&if refused {
                        "the firmware refused every reset route".to_string()
                    } else {
                        format!("no {fw:?} line after the reset: the machine did not come back")
                    }));
                }
            },
            None => asked,
        };
        if self.text()[asked..].contains(Self::KERNEL_REFUSED) {
            return Err(Self::failure("the firmware refused every reset route"));
        }
        if self
            .wait_after(resumed, &crate::install::SHELL_BANNER, Self::BOOT_SECONDS)
            .is_none()
        {
            return Err(Self::failure(&format!(
                "no second prompt banner within {}s of the reset",
                Self::BOOT_SECONDS
            )));
        }
        if !self.wait_prompt(Self::LINE_SECONDS) {
            return Err(Self::failure("the second boot never reached a bare prompt"));
        }
        Ok(())
    }
}

/// **The screendump decoded back into rows of text, in the terminal's own scheme**: the font
/// `glyph_atlas::REGULAR` at `video_terminal`'s cell, drawn 1:1 (what `Vt::pixel` paints and
/// [`super::super::scanout`] grades), in `video_terminal::Attr::DEFAULT`'s colors.
///
/// The decoder is `serial_console::screen::decode_exact` (milestone 377 (two screendump decoders,
/// in two crates, reading the same font)). `alphabet` is the caller's, which searches only for what
/// it typed. `Err` for a scanout that is not the surface's size, a `SET_SCANOUT` bug rather than a
/// near miss, so the next poll tries again.
fn screen_rows(
    bytes: &[u8],
    alphabet: &[u8],
) -> Result<serial_console::screen::Screendump, String> {
    let (fg, bg) = video_terminal::Attr::DEFAULT.colors();
    let screen = serial_console::screen::decode_exact(
        bytes,
        video_terminal::CELL_W,
        video_terminal::CELL_H,
        1,
        alphabet,
        |ch, x, y| glyph_atlas::REGULAR.cell_pixel(ch, x, y, fg, bg),
    )
    .map_err(|e| e.to_string())?;
    if (screen.width, screen.height) != (display::WIDTH, display::HEIGHT) {
        return Err(format!(
            "scanout is {}x{}, the surface is {}x{}",
            screen.width,
            screen.height,
            display::WIDTH,
            display::HEIGHT
        ));
    }
    Ok(screen)
}

/// **Launch `graphical_terminal` twice from the prompt a boot is sitting at**, read the screen and
/// press one key each time, through either [`Keystrokes`] source. Called by [`swish_check_boot`]
/// once its script has finished and the prompt is back, on a boot that has a virtio-gpu attached;
/// `sock` is that gpu's monitor socket, which `screendump` reads. `Ok` carries the sentence to print.
///
/// The second launch is what requires the devices to be handed to new drivers: on a direct grant the
/// spawn service resets them first. It may be refused while the first session is being reaped, so
/// a refusal is tried again, [`RELAUNCHES`] times.
///
/// On a boot whose keystrokes come from a device the session is not ended, unless it lingers: its
/// `terminal_supervisor` splits its budget, so the session's region has children and no reap can
/// take it back (`children.rs`'s `BUGS`).
///
/// Under [`Probe::LingeringSession`] the first session never ends, and the second launch must be
/// refused each time.
///
/// Under [`Probe::DirectCarveRefused`] the display is mediated, and only the first session is
/// launched.
pub(super) fn launch_graphical_terminal(
    arch: &str,
    keystrokes: Keystrokes,
    stdin: &mut std::process::ChildStdin,
    seen: &std::sync::Arc<std::sync::Mutex<String>>,
    sock: &str,
) -> Result<String, String> {
    let mut session = GraphicalSession {
        arch,
        keystrokes,
        stdin,
        seen,
        sock,
    };
    let key = video_terminal::script::HOST_KEY;
    let Launched::Prompt(before) = session.launch()? else {
        return Err("the first `graphical_terminal` was refused".to_string());
    };
    eprintln!("swish-check ({arch}, graphical): session prompt found: {before:?}");
    let first = session.echo(key)?;
    let lingers = probe() == Probe::LingeringSession;
    // A mediated display takes one session a boot: a second gpu driver on the same mediated
    // transport stops the device (`children.rs`'s `BUGS`).
    let one_session = probe() == Probe::DirectCarveRefused;
    if !lingers && (one_session || matches!(keystrokes, Keystrokes::Device)) {
        return Ok(format!(
            "swish-check ({arch}, graphical): the session's prompt reached the screen, and a key \
             press reached it back through {}: {first:?}",
            session.path()
        ));
    }
    session.end(if lingers { "linger" } else { "quit" })?;
    let mut refused = 0;
    while refused < RELAUNCHES {
        match session.launch()? {
            // Only the live-driver refusal counts while the session lingers: any other would pass
            // with the guard gone, because the ledger's `admit` against the graphical session's
            // ceiling refuses first.
            Launched::Refused if lingers => {
                return Err(
                    "a launch while the last session was still running was refused, but not \
                     because its drivers were still running"
                        .to_string(),
                );
            }
            Launched::Prompt(_) if lingers => {
                return Err(
                    "`graphical_terminal` was launched while the last session was still running"
                        .to_string(),
                );
            }
            Launched::Prompt(_) => {
                let second = session.echo(SECOND_KEY)?;
                return Ok(format!(
                    "swish-check ({arch}, graphical): the session's prompt reached the screen, and \
                     a key press reached it back through {}: {first:?}; a second session did the \
                     same: {second:?}",
                    session.path()
                ));
            }
            Launched::Refused | Launched::Busy => refused += 1,
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    if lingers {
        Ok(format!(
            "swish-check ({arch}, graphical): a launch was refused {refused} times while the last \
             session was still running, each because its drivers were"
        ))
    } else {
        Err(format!(
            "the second `graphical_terminal` was refused {refused} times after the first ended"
        ))
    }
}

/// How often a launch after the first session is tried again when it is refused.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
const RELAUNCHES: usize = 10;

/// The key pressed in the second session: not the first's, so the first session's row cannot answer.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
const SECOND_KEY: &str = "z";

/// What one `graphical_terminal` line answered.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
enum Launched {
    /// The session's prompt row, off the screen.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    Prompt(String),
    /// The shell's `could not spawn`.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    Refused,
    /// The spawn service's answer that the last session's drivers are still running
    /// ([`DISPLAY_BUSY`]).
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    Busy,
}

/// What the shell prints for `spawn_protocol::SPAWN_DISPLAY_BUSY`, up to where a row could wrap.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
const DISPLAY_BUSY: &str = "drivers are still running";

/// Whether `row` is the session's prompt with nothing typed at it. The cursor is drawn on the row and
/// decodes as no character of the alphabet.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
fn is_bare_prompt(row: &str) -> bool {
    row.strip_prefix("$ ")
        .is_some_and(|typed| !typed.contains(|c: char| c.is_ascii_alphanumeric()))
}

/// One boot's way to launch sessions, type into them and read the screen.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
struct GraphicalSession<'a> {
    arch: &'a str,
    keystrokes: Keystrokes,
    stdin: &'a mut std::process::ChildStdin,
    seen: &'a std::sync::Arc<std::sync::Mutex<String>>,
    sock: &'a str,
}

impl GraphicalSession<'_> {
    /// Where a screendump is written.
    fn shot(&self) -> std::path::PathBuf {
        workspace_root().join(format!("target/gpu-swish-check-{}.ppm", self.arch))
    }

    /// What the UART has printed so far.
    fn printed(&self) -> String {
        self.seen.lock().expect("transcript lock").clone()
    }

    /// The first row on the screen that `wanted` accepts.
    fn row(&self, wanted: impl Fn(&str) -> bool) -> Option<String> {
        // `a`..`z`, `0`..`9`, space and `$`: every byte this check's own reads look for, plus enough
        // of the alphabet that a decode failure names the wrong character instead of silently
        // reading `?` for one this check simply never bothered to include.
        let mut alphabet: Vec<u8> = (b'a'..=b'z').collect();
        alphabet.extend(b'0'..=b'9');
        alphabet.extend(b" $");
        let shot = self.shot();
        if !screendump(self.sock, &shot) {
            return None;
        }
        let screen = screen_rows(&std::fs::read(&shot).ok()?, &alphabet).ok()?;
        screen.rows.into_iter().find(|row| wanted(row))
    }

    /// Type `bytes` down the UART.
    fn type_at_uart(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.stdin
            .write_all(bytes)
            .and_then(|()| self.stdin.flush())
            .map_err(|e| format!("could not type into the UART: {e}"))
    }

    /// Press `key`, a monitor key name of one character, or `ret`, where this session reads its keys.
    fn press(&mut self, key: &str) -> Result<(), String> {
        match self.keystrokes {
            Keystrokes::Device => sendkey(self.sock, key),
            Keystrokes::Serial => {
                self.type_at_uart(if key == "ret" { b"\n" } else { key.as_bytes() })?;
            }
        }
        Ok(())
    }

    /// Type `graphical_terminal` over the UART, exactly as a person would, and wait for an answer.
    /// The prompt is out and nothing was echoed since it appeared, so the line is read by the
    /// prompt, not buffered ahead of it.
    fn launch(&mut self) -> Result<Launched, String> {
        // Where the UART transcript stood at the launch, so a launch that fails can say what the
        // shell and the progenitor printed after it rather than only that the screen stayed dark.
        let launched_at = self.printed().len();
        self.type_at_uart(b"graphical_terminal\n")?;
        // **The session's prompt, on the screen.** This is the silent-failure assertion: a collision
        // anywhere from the shell's seven slots through the session build fails without a word, so a
        // bare prompt decoded off the scanout disproves one. Bare, so that no row an earlier session
        // left is taken for it. The deadline covers the session's whole build, not just its first
        // paint.
        let deadline = Instant::now() + Duration::from_secs(SWISH_CHECK_BOOT_SECONDS);
        while Instant::now() < deadline {
            if let Some(row) = self.row(is_bare_prompt) {
                return Ok(Launched::Prompt(row));
            }
            let answered = &self.printed()[launched_at..];
            let refusal = if answered.contains(DISPLAY_BUSY) {
                Some(Launched::Busy)
            } else if answered.contains("could not spawn") {
                Some(Launched::Refused)
            } else {
                None
            };
            if let Some(refusal) = refusal {
                return if self.back_at_prompt() {
                    Ok(refusal)
                } else {
                    Err("no prompt after a refused `graphical_terminal`".to_string())
                };
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Err(format!(
            "`graphical_terminal` was launched but no `$ ` prompt reached the scanout within \
             {SWISH_CHECK_BOOT_SECONDS}s (see {}). A capability-slot collision fails in silence, so \
             this is the check's central assertion. The UART after the launch: {:?}",
            self.shot().display(),
            &self.printed()[launched_at..],
        ))
    }

    /// Press `key` and wait for the session to echo it behind its prompt. `HOST_KEY` is the kernel
    /// keyboard test's key too, so a wrong evdev mapping fails in one place.
    fn echo(&mut self, key: &str) -> Result<String, String> {
        self.press(key)?;
        let want = format!("$ {key}");
        let deadline = Instant::now() + Duration::from_secs(SWISH_CHECK_LINE_SECONDS);
        while Instant::now() < deadline {
            if let Some(row) = self.row(|row| row.contains(&want)) {
                return Ok(row);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let blame = match self.keystrokes {
            Keystrokes::Device => {
                "the session's `keyboard_driver` came up but its bytes are not reaching the \
                 discipline, or the host's `sendkey` is not reaching the device"
            }
            Keystrokes::Serial => {
                "the session is not reading the boot discipline raw, or the byte written to \
                 the runner's stdin is not reaching the guest's UART"
            }
        };
        Err(format!(
            "the session's prompt appeared but the key press ({key:?}) never echoed back within \
             {SWISH_CHECK_LINE_SECONDS}s (see {}): {blame}",
            self.shot().display(),
        ))
    }

    /// Finish the line the session is on, type `line` at it, and wait for the shell's prompt after
    /// its sentence.
    fn end(&mut self, line: &str) -> Result<(), String> {
        let at = self.printed().len();
        self.press("ret")?;
        for key in line.chars() {
            self.press(&key.to_string())?;
        }
        self.press("ret")?;
        let ended = wait_until(SWISH_CHECK_LINE_SECONDS, || {
            self.printed()[at..].contains("the graphical terminal session ended")
        });
        if ended && self.back_at_prompt() {
            return Ok(());
        }
        Err(format!(
            "`{line}` did not bring the shell's prompt back within {SWISH_CHECK_LINE_SECONDS}s. The \
             UART after it: {:?}",
            &self.printed()[at..]
        ))
    }

    /// Wait for the shell's prompt.
    fn back_at_prompt(&mut self) -> bool {
        let (seen, stdin) = (self.seen, &mut *self.stdin);
        RebootPhase { seen, stdin }.wait_prompt(RebootPhase::LINE_SECONDS)
    }

    /// Which way a key press takes to this session's screen.
    fn path(&self) -> &'static str {
        match self.keystrokes {
            Keystrokes::Device => "the session's `keyboard_driver`, through its line discipline",
            Keystrokes::Serial => {
                "the boot's line discipline in raw mode, echoed by the session itself"
            }
        }
    }
}

/// **`bytes` as text, holding back a character the read cut in two.** A pipe read ends wherever the
/// 1024-byte buffer fills, so a multi-byte character can straddle two reads. An incomplete sequence
/// at the end waits in `split` for the next read; bytes invalid anywhere else are replaced.
pub(super) fn whole_characters(split: &mut Vec<u8>, bytes: &[u8]) -> String {
    split.extend_from_slice(bytes);
    let keep = match std::str::from_utf8(split) {
        Ok(_) => 0,
        // `error_len() == None` is exactly "the input ended inside a character".
        Err(e) if e.error_len().is_none() => split.len() - e.valid_up_to(),
        Err(_) => 0,
    };
    let tail = split.split_off(split.len() - keep);
    let text = String::from_utf8_lossy(split).into_owned();
    *split = tail;
    text
}

/// **The line that walks [`crate::disk::RIPGREP_CORPUS`]**, typed in `/search` on the second boot:
/// `rg` by its bare name, the program `jig install ripgrep` installed from basalt's index, looking
/// for [`crate::disk::RIPGREP_WALK_PATTERN`]. Spelled out because a `Line` wants a `&'static str`;
/// a test holds it to the two constants the disk is staged from.
pub(super) const RG_WALK_LINE: &str = "rg BUGS crates";

/// **What [`RG_WALK_LINE`] would grant, asked before it runs**: `caps` previews the same words.
pub(super) const RG_WALK_PREVIEW: &str = "caps rg BUGS crates";

/// **Where [`RG_WALK_LINE`] is typed**, [`crate::disk::RIPGREP_WALK_HOME`]; skipped with it, since
/// the directory is on the disk only beside `rg`.
pub(super) const RG_WALK_CD: &str = "cd /search";

/// **How long [`RG_WALK_LINE`] may take**, typed to prompt-back, on every leg (milestone 121
/// (`ripgrep` on nife)). The slowest measured walk was 432.1 s, emulated `x86_64` on patagonia
/// under load on 2026-10-07 UTC; ten minutes covers it with room, and a hang still reports inside
/// one CI job. The table, and why `x86_64` is slower, are in nifeos/record:notes/swish-check-harness.md, "The
/// `rg` walk".
pub(super) const RG_WALK_SECONDS: u64 = 600;

/// **How long any other line naming `rg` may take**, the install from basalt included. Loading
/// or fetching a 2.8 MiB image is most of it: up to 38.7 s to load and 46.1 s to fetch on `x86_64`
/// under TCG on patagonia, so the shared 30 s bound is too short. Where the time goes inside a
/// spawn of that size is not measured (milestone 121's BUGS). The figures and their dates are in
/// nifeos/record:notes/swish-check-harness.md, "The `rg` walk".
pub(super) const RG_LINE_SECONDS: u64 = 90;

/// **How long the line that spawns a 64 MiB image may take** (`installed/std-echo-window`,
/// [`crate::disk::INSTALLED_STD_ECHO_WINDOW`]), typed to prompt-back: the shell reads the whole
/// image into its window, and the progenitor maps a view of every frame, copies every page and
/// hashes it, all under emulation. A bound of its own, as `rg`'s lines have, so the shared 30 s
/// bound stays tight for every other line. Its measured times are in the pull request that added
/// it (nifeos/nife#4783).
///
/// # BUGS
///
/// The line takes about four minutes under TCG and ten seconds under KVM, and where those minutes
/// go (the shell's read, the views, the copy or the hash) is not measured. A bound this wide hides
/// a slowdown until it reaches 600 s.
///
/// Name: provisional, minted 2026-12-12 (UTC) by lane/boot-memory-not-stranded.
pub(super) const WINDOW_LINE_SECONDS: u64 = 600;

/// **Whether `rg`'s answer at the prompt is the host's answer**, as a set of lines: every line the
/// host's `rg` printed must appear exactly as often in `answer`, and nothing else may. A set and
/// not a sequence, because the order `rg` walks a directory in is the order the filesystem lists
/// it, and RedoxFS and APFS list differently; nothing about the order is a claim this line makes.
/// `Ok` carries a sentence for the log, `Err` the failure with the first differences.
pub(super) fn rg_walk_verdict(answer: &str, expected: &str) -> Result<String, String> {
    use std::collections::BTreeMap;
    let count = |text: &str| {
        let mut lines: BTreeMap<String, usize> = BTreeMap::new();
        // The shell indents the first line of an answer (`  crates/...`, every leg), and every
        // line `rg` prints here starts with the path, so leading blanks are never `rg`'s.
        for line in text.lines().map(|l| l.trim_end_matches('\r').trim_start()) {
            *lines.entry(line.to_string()).or_default() += 1;
        }
        lines
    };
    let (got, want) = (count(answer), count(expected));
    let wanted: usize = want.values().sum();
    if wanted == 0 {
        return Err(
            "the host's `rg` found nothing in the corpus, so there is nothing to compare".into(),
        );
    }
    let differ = |a: &BTreeMap<String, usize>, b: &BTreeMap<String, usize>| {
        a.iter()
            .filter(|(line, n)| b.get(*line).copied().unwrap_or(0) < **n)
            .map(|(line, _)| line.clone())
            .collect::<Vec<_>>()
    };
    let (missing, extra) = (differ(&want, &got), differ(&got, &want));
    let files = want
        .keys()
        .filter_map(|l| l.split_once(':').map(|(f, _)| f))
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    if missing.is_empty() && extra.is_empty() {
        Ok(format!(
            "`{RG_WALK_LINE}` printed the host's {wanted} lines from {files} files, no more and no fewer"
        ))
    } else {
        Err(format!(
            "`{RG_WALK_LINE}` differs from the host's `rg` over the same corpus ({wanted} lines from \
             {files} files): {} missing, {} extra; first missing {:?}, first extra {:?}",
            missing.len(),
            extra.len(),
            &missing[..missing.len().min(3)],
            &extra[..extra.len().min(3)],
        ))
    }
}

/// **What the prompt printed in response to the first `line` at or after `from`**, plus where to
/// resume looking. `None` when that line is not in the transcript at all.
///
/// `kernel::user::pipeline_service::answer` does this inside the guest and this does it on the
/// host, for the same reason: an assertion should be able to name the command it is about instead
/// of counting lines.
pub(super) fn swish_check_answer<'a>(
    transcript: &'a str,
    from: usize,
    line: &str,
) -> Option<(&'a str, usize)> {
    let echo = format!("$ {line}\n");
    let at = from + transcript[from..].find(&echo)? + echo.len();
    let rest = &transcript[at..];
    // The answer runs to the next prompt, always at a line start, and `rest` begins at one because
    // the echo consumed its newline. So a silent command (`>`, `>>`) has an empty answer rather
    // than swallowing the line after it.
    let end = if rest.starts_with("$ ") {
        0
    } else {
        rest.find("\n$ ").map(|e| e + 1).unwrap_or(rest.len())
    };
    Some((&rest[..end], at + end))
}

#[cfg(test)]
mod tests;
