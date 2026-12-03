//! The USB keyboard boots of `script/swish-check`: a keyboard on an xHCI controller, behind no hub
//! or behind a chain of them, types a command and its answer comes back.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::usb_keyboard_lights::KeyboardCapture;
use super::*;
use crate::scanout::Monitor;

/// The boot line the kernel prints when the USB keyboard driver configured a keyboard. Spelled
/// here rather than imported, as [`JOB_DID_NOT_RUN`] is: a phrase is enough for a transcript.
const USB_KEYBOARD_FOUND: &str = "  usb       : a keyboard on port ";

/// **How many hubs each USB keyboard boot puts between the root port and the keyboard**: none,
/// one, and two chained (USB hubs, nifeos/record#243). QEMU's `usb-hub` is a full-speed USB 1.1
/// hub, so these prove the hub walk and the route string and leave a high-speed hub's transaction
/// translator to the bench. The name is provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
pub(super) const USB_HUB_CHAINS: [u8; 3] = [0, 1, 2];

/// Where the keyboard sits behind `hubs` chained hubs, as the boot line prints it after the root
/// port number: `.1` for each hub, since each sits on port 1 of the one before.
fn usb_keyboard_path(hubs: u8) -> String {
    ".1".repeat(usize::from(hubs))
}

/// What [`usb_keyboard_boot`] types, as QEMU's `sendkey` names the keys.
const USB_KEYBOARD_KEYS: [&str; 11] = ["e", "c", "h", "o", "spc", "h", "e", "l", "l", "o", "ret"];

/// What [`usb_keyboard_boot`] types next, at a person's pace.
const USB_KEYBOARD_ECHO_KEYS: [&str; 5] = ["e", "c", "h", "o", "spc"];

/// And then at once, Caps Lock pressed around `hel`: seven keys are fourteen presses and releases,
/// which fit the sixteen QEMU's keyboard holds, so a byte that is missing is the driver's.
const USB_KEYBOARD_CAPITALS_LOCK_BURST: [&str; 7] =
    ["caps_lock", "h", "e", "l", "caps_lock", "l", "o"];

/// How long [`usb_keyboard_boot`] holds a key down: past the repeat delay, with time for many
/// repeats.
const USB_KEYBOARD_HOLD_MILLISECONDS: u64 = 2000;

/// **The USB keyboard boot** (milestone 242 (USB host and HID, because on commodity hardware the
/// keyboard is not a UART)): the image the first boot built, with an xHCI controller and a USB
/// keyboard attached and nothing else that could type, `echo hello` typed through the QEMU monitor's
/// `sendkey`, and `hello` required back, then `echo HELlo` typed with Caps Lock, the letters
/// right behind each press of it, and `HELlo` back; the Caps Lock light told on and off; and a held
/// key that types again until it is released and not after.
/// On all three architectures, behind each one's IOMMU, which the kernel refuses to hand the
/// controller over without. The keyboard enumerates at full speed, as real keyboards do. With
/// `hubs` above zero, the keyboard sits behind that many chained hubs and the boot line must name its place on them. Returns true when all of it held. It does
/// not prove a real keyboard, a high-speed hub, a low-speed device, or that a lamp is
/// lit: QEMU's capture shows that the keyboard accepted the request. The name is provisional. See nifeos/record:notes/swish-check-boot.md.
pub(super) fn usb_keyboard_boot(arch: &str, hubs: u8) -> bool {
    let x86 = arch == "x86_64";
    let kvm = x86 && kvm_is_usable();
    let behind = match hubs {
        0 => String::new(),
        1 => " behind a hub".to_string(),
        n => format!(" behind {n} chained hubs"),
    };
    eprintln!();
    eprintln!(
        "--- swish-check ({arch}): a USB keyboard{behind} on an xHCI controller types `echo hello` ---"
    );
    let sock = gpu_mon_socket(&format!("{arch}-usb-keyboard-{hubs}"));
    let _ = std::fs::remove_file(&sock);
    let boot_seconds = if x86 {
        SWISH_CHECK_BOOT_SECONDS * 2
    } else {
        SWISH_CHECK_BOOT_SECONDS
    };

    let mut cmd = usb_keyboard_runner(arch, kvm, boot_seconds + 4 * SWISH_CHECK_X86_LINE_SECONDS);
    if hubs > 0 {
        cmd.env("NIFE_USB_HUBS", hubs.to_string());
    }
    cmd.env("NIFE_SCREEN_MON", &sock);
    let capture = match KeyboardCapture::new(&format!("{arch}-{hubs}")) {
        Ok(capture) => capture,
        Err(e) => {
            eprintln!("swish-check ({arch}): no directory for the keyboard's capture: {e}");
            return false;
        }
    };
    // **Full speed**, the speed a real keyboard enumerates at. QEMU's `usb-kbd` defaults to high
    // speed on an xHCI, which takes a different packet size for endpoint 0 and a different
    // interval encoding; `usb_version=1` makes it the device xenon will actually see.
    cmd.env(
        "NIFE_USB_KEYBOARD_OPTS",
        format!(",usb_version=1,pcap={}", capture.path().display()),
    );
    cmd.stdin(std::process::Stdio::piped());
    cmd.stdout(std::process::Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("swish-check ({arch}): failed to start the runner: {e}");
            return false;
        }
    };
    let stdout = child.stdout.take().expect("piped stdout");
    let (seen, reader) = read_console_plain(stdout);
    let failed = reach_a_prompt(&mut child, &seen, boot_seconds)
        .err()
        .or_else(|| type_on_the_usb_keyboard(&seen, &sock, &usb_keyboard_path(hubs)))
        .or_else(|| watch_the_capitals_lock_light(&sock, &capture).err())
        .or_else(|| hold_a_key(&seen, &sock).err());

    // SIGTERM on x86_64, for `swish_check_boot`'s reason: that runner is `qemu-bounded.sh`.
    stop_runner(&mut child, x86);
    let _ = reader.join();
    let _ = std::fs::remove_file(&sock);

    match failed {
        None => {
            eprintln!(
                "swish-check ({arch}): `echo hello` typed on a USB keyboard{behind} answered \
                 `hello`, Caps Lock turned capitals and its light's request on and off with no key \
                 lost, and a held key repeated until released, through the xHCI driver behind \
                 the IOMMU"
            );
            true
        }
        Some(why) => {
            eprintln!("{}", transcript_tail(&transcript_now(&seen), 3000));
            eprintln!("swish-check ({arch}): FAIL: {why}");
            false
        }
    }
}

/// The runner [`usb_keyboard_boot`] starts: [`leg_runner`] with the USB keyboard attached and
/// nothing else that could type.
fn usb_keyboard_runner(arch: &str, kvm: bool, uefi_timeout_seconds: u64) -> Command {
    let mut cmd = leg_runner(arch, kvm, uefi_timeout_seconds);
    // The keyboard and nothing that could also type: no virtio keyboard (which `sendkey` would
    // reach instead), no gpu, no NIC.
    for var in [
        "NIFE_USB_HUBS",
        "NIFE_KEYBOARD",
        "NIFE_GPU",
        "NIFE_GPU_MON",
        "NIFE_NET",
        "NIFE_DISK",
        "NIFE_NVME",
    ] {
        cmd.env_remove(var);
    }
    cmd.env("NIFE_USB_KEYBOARD", "1");
    // **And on x86_64, MSI with no MSI-X**, which is what an Intel PCH's xHCI offers (xenon's), so
    // the kernel's MSI fallback is what delivers the interrupt here rather than first on the bench.
    // QEMU drops the MSI capability as well unless `msi=on` says to keep it. The other two
    // architectures route the controller's INTx pin and ignore both.
    if arch == "x86_64" {
        cmd.env("NIFE_USB_CONTROLLER_OPTS", ",msix=off,msi=on");
    }
    cmd
}

/// Wait for the first prompt. A runner that exits first (a QEMU that refuses an option, say) fails
/// at once, after the error it wrote to the standard error it shares with this process.
fn reach_a_prompt(
    child: &mut std::process::Child,
    seen: &Arc<Mutex<String>>,
    boot_seconds: u64,
) -> Result<(), String> {
    let mut exited = None;
    let mut prompt = false;
    wait_until(boot_seconds, || {
        exited = child.try_wait().ok().flatten();
        prompt = ends_at_a_prompt(&degauge(&seen.lock().expect("transcript lock")));
        prompt || exited.is_some()
    });
    match (prompt, exited) {
        (true, _) => Ok(()),
        (false, Some(status)) => Err(format!(
            "QEMU exited before a prompt ({status}); its own error is above"
        )),
        (false, None) => Err("the boot never reached a prompt".to_string()),
    }
}

/// The USB keyboard boot's typing at its first prompt: the driver's `usb` line
/// with the keyboard's place on its hubs, `path` after the root port, `echo hello` typed through
/// `sendkey` coming back as `hello`, and the Caps Lock line. `None` when all held, otherwise
/// the first that did not, in words for the failure line.
fn type_on_the_usb_keyboard(seen: &Arc<Mutex<String>>, sock: &str, path: &str) -> Option<String> {
    let wait = |from: usize, done: &dyn Fn(&str) -> bool, seconds: u64| -> bool {
        wait_until(seconds, || {
            done(&degauge(&seen.lock().expect("transcript lock")[from..]))
        })
    };
    if !seen
        .lock()
        .expect("transcript lock")
        .contains(USB_KEYBOARD_FOUND)
    {
        return Some(format!(
            "the boot printed no `{}` line: the kernel or the driver did not configure the \
             keyboard (the `usb       :` line, if any, says why)",
            USB_KEYBOARD_FOUND.trim()
        ));
    }
    if !keyboard_at(&seen.lock().expect("transcript lock"), path) {
        return Some(format!(
            "the `{}` line does not put the keyboard at `<root port>{path}`",
            USB_KEYBOARD_FOUND.trim()
        ));
    }
    let typed_answers = |keys: &[&str], answer: &str| -> bool {
        let mark = seen.lock().expect("transcript lock").len();
        press_at_a_persons_pace(sock, keys);
        wait(mark, &|t| t.contains(answer), SWISH_CHECK_LINE_SECONDS)
    };
    if !typed_answers(&USB_KEYBOARD_KEYS, "echo hello\nhello\n") {
        return Some(
            "`echo hello` typed on the USB keyboard did not come back as `hello`".to_string(),
        );
    }
    // A key pressed before the prompt is out echoes ahead of it, and splits the line looked for.
    if !wait(0, &ends_at_a_prompt, SWISH_CHECK_LINE_SECONDS) {
        return Some("the prompt never came back after `echo hello`".to_string());
    }
    let mark = seen.lock().expect("transcript lock").len();
    press_at_a_persons_pace(sock, &USB_KEYBOARD_ECHO_KEYS);
    if let Err(e) = press_at_once(sock, &USB_KEYBOARD_CAPITALS_LOCK_BURST) {
        return Some(format!("QEMU's monitor did not take the keys: {e}"));
    }
    std::thread::sleep(Duration::from_secs(1));
    press_at_a_persons_pace(sock, &["ret"]);
    if !wait(
        mark,
        &|t| t.contains("echo HELlo\nHELlo\n"),
        SWISH_CHECK_LINE_SECONDS,
    ) {
        return Some(
            "`echo HELlo` typed with two presses of Caps Lock and no pause after them did not \
             come back as `HELlo`"
                .to_string(),
        );
    }
    if !wait(0, &ends_at_a_prompt, SWISH_CHECK_LINE_SECONDS) {
        return Some("the prompt never came back after `echo HELlo`".to_string());
    }
    None
}

fn press_at_a_persons_pace(sock: &str, keys: &[&str]) {
    for key in keys {
        sendkey(sock, key);
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Press `keys` with a millisecond between a press and its release and nothing between the keys.
fn press_at_once(sock: &str, keys: &[&str]) -> std::io::Result<()> {
    let mut monitor = Monitor::connect(sock)?;
    keys.iter().try_for_each(|key| monitor.hold_key(key, 1))
}

/// Press Caps Lock twice and find, after each press, the keyboard accepting its light on, then off.
fn watch_the_capitals_lock_light(sock: &str, capture: &KeyboardCapture) -> Result<(), String> {
    for (lit, word) in [(true, "on"), (false, "off")] {
        let position = capture
            .position()
            .map_err(|e| format!("QEMU's capture of the keyboard could not be read: {e}"))?;
        press_at_a_persons_pace(sock, &["caps_lock"]);
        capture.until_capitals_lock(position, lit).map_err(|e| {
            format!("a press of Caps Lock did not tell the keyboard its light is {word}: {e}")
        })?;
    }
    Ok(())
}

/// Hold `a` down: it must type again while it is down, and not after it goes up.
fn hold_a_key(seen: &Arc<Mutex<String>>, sock: &str) -> Result<(), String> {
    let mark = seen.lock().expect("transcript lock").len();
    // The longest run, so a kernel line printed meanwhile counts for nothing.
    let typed = || {
        degauge(&seen.lock().expect("transcript lock")[mark..])
            .split(|c| c != 'a')
            .map(str::len)
            .max()
            .unwrap_or_default()
    };
    Monitor::connect(sock)
        .and_then(|mut monitor| monitor.hold_key("a", USB_KEYBOARD_HOLD_MILLISECONDS))
        .map_err(|e| format!("QEMU's monitor did not take the held key: {e}"))?;
    // Two repeats past the first byte, so a key typed twice by mistake is not taken for one.
    if !wait_until(SWISH_CHECK_LINE_SECONDS, || typed() >= 3) {
        return Err(format!("a held key typed {} bytes, not several", typed()));
    }
    std::thread::sleep(Duration::from_millis(USB_KEYBOARD_HOLD_MILLISECONDS + 1000));
    let released = typed();
    std::thread::sleep(Duration::from_secs(2));
    if typed() != released {
        return Err(format!(
            "a released key went on typing: {released} bytes, then {}",
            typed()
        ));
    }
    Ok(())
}

/// Whether `transcript`'s keyboard line names a root port followed by exactly `path`, as
/// `port 1.1 (` does for `.1`.
fn keyboard_at(transcript: &str, path: &str) -> bool {
    transcript.lines().any(|line| {
        line.strip_prefix(USB_KEYBOARD_FOUND)
            .and_then(|rest| rest.split_once(" ("))
            .is_some_and(|(place, _)| {
                place.strip_suffix(path).is_some_and(|root| {
                    !root.is_empty() && root.bytes().all(|b| b.is_ascii_digit())
                })
            })
    })
}

#[cfg(test)]
mod tests {
    use super::{keyboard_at, usb_keyboard_path};

    #[test]
    fn the_keyboard_line_names_the_place_on_the_hubs() {
        let line =
            |place: &str| format!("  usb       : a keyboard on port {place} (full, 0627:0001)\n");
        assert!(keyboard_at(&line("1"), &usb_keyboard_path(0)));
        assert!(keyboard_at(&line("5.1"), &usb_keyboard_path(1)));
        assert!(keyboard_at(&line("1.1.1"), &usb_keyboard_path(2)));
        // One hub too few or too many, or no root port, is not the place.
        assert!(!keyboard_at(&line("1.1"), &usb_keyboard_path(0)));
        assert!(!keyboard_at(&line("1.1.1"), &usb_keyboard_path(1)));
        assert!(!keyboard_at(&line("1"), &usb_keyboard_path(1)));
        assert!(!keyboard_at(&line(".1"), &usb_keyboard_path(1)));
    }
}
