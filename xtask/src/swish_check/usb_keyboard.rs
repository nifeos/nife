//! The USB keyboard boots of `script/swish-check`: a keyboard on an xHCI controller, behind no hub
//! or behind a chain of them, types a command and its answer comes back.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::*;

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

/// What [`usb_keyboard_boot`] types next: `echo ` in small letters, `hel` after a press of Caps
/// Lock, and `lo` after a second press. The line that comes back tells whether each press changed
/// the case.
const USB_KEYBOARD_CAPITALS_LOCK_KEYS: [&str; 13] = [
    "e",
    "c",
    "h",
    "o",
    "spc",
    "caps_lock",
    "h",
    "e",
    "l",
    "caps_lock",
    "l",
    "o",
    "ret",
];

/// **The USB keyboard boot** (milestone 242 (USB host and HID, because on commodity hardware the
/// keyboard is not a UART)): the image the first boot built, with an xHCI controller and a USB
/// keyboard attached and nothing else that could type, `echo hello` typed through the QEMU monitor's
/// `sendkey`, and `hello` required back, then `echo HELlo` typed with Caps Lock and `HELlo` back.
/// On all three architectures, behind each one's IOMMU, which the kernel refuses to hand the
/// controller over without. The keyboard enumerates at full speed, as real keyboards do. With
/// `hubs` above zero, the keyboard sits behind that many chained hubs and the boot line must name its place on them. Returns true when both lines came back. It does
/// not prove a real keyboard, a high-speed hub, a low-speed device, or that a Caps Lock light is
/// lit. The name is provisional. See nifeos/record:notes/swish-check-boot.md.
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

    let mut cmd = usb_keyboard_runner(arch, kvm, boot_seconds + 2 * SWISH_CHECK_X86_LINE_SECONDS);
    if hubs > 0 {
        cmd.env("NIFE_USB_HUBS", hubs.to_string());
    }
    cmd.env("NIFE_SCREEN_MON", &sock);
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
    let failed = type_on_the_usb_keyboard(&seen, &sock, boot_seconds, &usb_keyboard_path(hubs));

    // SIGTERM on x86_64, for `swish_check_boot`'s reason: that runner is `qemu-bounded.sh`.
    stop_runner(&mut child, x86);
    let _ = reader.join();
    let _ = std::fs::remove_file(&sock);

    match failed {
        None => {
            eprintln!(
                "swish-check ({arch}): `echo hello` typed on a USB keyboard{behind} answered \
                 `hello`, and Caps Lock turned capitals on and off, through the \
                 xHCI driver behind the IOMMU"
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
    // **Full speed**, the speed a real keyboard enumerates at. QEMU's `usb-kbd` defaults to high
    // speed on an xHCI, which takes a different packet size for endpoint 0 and a different
    // interval encoding; `usb_version=1` makes it the device xenon will actually see.
    cmd.env("NIFE_USB_KEYBOARD_OPTS", ",usb_version=1");
    // **And on x86_64, MSI with no MSI-X**, which is what an Intel PCH's xHCI offers (xenon's), so
    // the kernel's MSI fallback is what delivers the interrupt here rather than first on the bench.
    // QEMU drops the MSI capability as well unless `msi=on` says to keep it. The other two
    // architectures route the controller's INTx pin and ignore both.
    if arch == "x86_64" {
        cmd.env("NIFE_USB_CONTROLLER_OPTS", ",msix=off,msi=on");
    }
    cmd
}

/// The USB keyboard boot's four steps once its runner is up: a prompt, the driver's `usb` line
/// with the keyboard's place on its hubs, `path` after the root port, `echo hello` typed through
/// `sendkey` coming back as `hello`, and the Caps Lock line. `None` when all four held, otherwise
/// the first that did not, in words for the failure line.
fn type_on_the_usb_keyboard(
    seen: &Arc<Mutex<String>>,
    sock: &str,
    boot_seconds: u64,
    path: &str,
) -> Option<String> {
    let wait = |from: usize, done: &dyn Fn(&str) -> bool, seconds: u64| -> bool {
        wait_until(seconds, || {
            done(&degauge(&seen.lock().expect("transcript lock")[from..]))
        })
    };
    if !wait(0, &ends_at_a_prompt, boot_seconds) {
        return Some("the boot never reached a prompt".to_string());
    }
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
        for key in keys {
            sendkey(sock, key);
            std::thread::sleep(Duration::from_millis(200));
        }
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
    if !typed_answers(&USB_KEYBOARD_CAPITALS_LOCK_KEYS, "echo HELlo\nHELlo\n") {
        return Some(
            "`echo HELlo` typed with two presses of Caps Lock did not come back as `HELlo`"
                .to_string(),
        );
    }
    None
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
