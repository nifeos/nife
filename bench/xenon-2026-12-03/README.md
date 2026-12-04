# xenon, 2026-12-03 (UTC): the USB keyboard with the status stage fixed

Two boots of xenon with the fix of #4416 (send a control transfer's status stage the right way), and
one boot without it as the comparison. The controller is the Intel 200-series PCH xHCI
(`8086:a2af`). Each boot is evidence for the extensible_host_controller_interface (xHCI) crate commit
it carried and for no other. No boot here ran the head #4416 merged.

| boot | fix | xHCI crate | image SHA-256 | log |
|---|---|---|---|---|
| comparison, 2026-12-02 22:00:21 | no | `7a5724b3` | `8639dbada4dd040fbcca8548a69b484700fd062e454935912c7ccc344c3ebada` | `keyboard-crate-7a5724b.log`, lines 1 to 491 |
| second, 00:00:32 | yes | `7a5724b3` | `e0248b799888d950e683df4724454f5e2de441792ac9fefbaa363910e76f704e` | same file, lines 492 to 851 |
| third, about 02:50 | yes | `8d2eb653` | `a5abd1fdf4f2be162dfefc6d2810a259d07996ca4858a501f6c7d59dd44766cf` | `keyboard-crate-8d2eb653.log` |

"First", "second" and "third" count the boots with the fix, as #4416 does. The first (2026-12-02, the
second boot's image) has no serial log: the adapter was off the bus. What it showed is the operator's
word and a photo, so it is not evidence here. Photos are kept off-tree.

## What ran

| boot | nife commits in the image |
|---|---|
| comparison | `e34677d9fddb2725715e268224d22f199cbf85b3` (#4408, map the whole of a 4K screen) |
| second | `2107032f0f72b7d38d57cf78b628fd1e6eb6deb7`: the fix, `938fbaef212ba6bdea14f02fd46ac9ba456dce89`, merged with `e34677d9fd` as `c8745f16b8ec9e84251ad6dc665f0408714317c8`, plus a throwaway display diagnostic (the `bands:` lines) |
| third | `aaabb01db34b699d25f29553468eda5db577af35`: main `1237cf96471eab4db14f7b9427353b8d77b2352f`, #4416 at `317d9feda871cb760ec942e26f35520b3c54fe7a`, #4422 at `5e24f8672b7a26924ae6f098affbffe2e9ee1864`, #4408 at `e34677d9fd`. The four merge without conflict and nothing else is in it |

`2107032f0f`, `c8745f16b8` and `aaabb01db3` are local commits that nobody pushed. Full crate commits, from
each image's `Cargo.lock`:

- extensible_host_controller_interface: `7a5724b36a327231544eb811b725f866c53ba81a` in the comparison
  and second boots, `8d2eb653464941cf37207bfafcefcdf13dea8e95` in the third.
- universal_serial_bus_host: `5ee8dd30a2643d1b91211d933d162006a6d36f9b` in all three.

A log names neither its image nor its commit. What ties them together:

- The image files hash as above, and their strings name the checkouts `7a5724b`, `7a5724b` and `8d2eb65`.
- A QEMU boot of each image printed the same `running at` address, `stack top` and ramdisk size as its
  xenon log: `0xffffffff82039b80` and 6120960 bytes, `0xffffffff8205d1c0` and 6125056 bytes,
  `0xffffffff820754f0` and 6145536 bytes. Those QEMU logs are not committed. For the comparison
  boot, this rests on the QEMU log being that image's, by its build directory.
- The boot stick still held `e0248b79...` when the third boot's session replaced it.
- Commit to image is the build session's record.

## The logs

| log | source | cleaned |
|---|---|---|
| `keyboard-crate-7a5724b.log` | 64,346 bytes, SHA-256 `94828bf7cdc8a371a394734bd3886545fe2688d2b19909854824fcdf8056f246` | 64,338 bytes, SHA-256 `c49d1d10a111eb68af5e79fa749f6c02965b3152168ff29a04123d6139360445` |
| `keyboard-crate-8d2eb653.log` | 30,401 bytes, SHA-256 `b1204c9b09131eb9bc1d28c8f62943fa6b98e3730476d537ae96acb9fc534510` | the same bytes |

The `tr` of `briefs/bench-session.md` step 6 removes nothing from either. In the first log, the only
change is the network address on four lines, replaced with `[redacted]`.

- The first log's source is a capture that prefixed each line with the UTC time its newline arrived.
  With the prefixes removed it equals the unstamped capture (53,285 bytes, SHA-256
  `2cf8bfdc6060fa5e1e66cfa06f36ecc69ecd70f87a632de1af85488880603db8`) except for that one's final
  `$ ` prompt, which no newline followed. The stamps carry no date; the dates here come from the
  capture files' modification time, 2026-12-03 00:01:52 UTC.
- The third boot's log has no timestamps. Its capture opened the port at 02:48:50 UTC by the bench
  session's event file, the operator gave 02:50, and the file was last written in minute 02:50. A
  capture started earlier in that session ended with 0 bytes when the adapter dropped off the bus.

## What each log shows

**Comparison, no fix.** Line 165: `no keyboard yet (3 of 26 ports in use; port 9: a control transfer was never completed (6)); one plugged in later is found`. No keyboard line follows. The six commands typed
from 22:05:27 match, in order, a script the bench session wrote to the serial port with. Operator's
word: the keyboard was dead, and a replug did not help. The line names port 9 and the later boots
name port 5, so the log does not show that the keyboard's own port was the one that failed.

**Second, crate `7a5724b`.** Line 656, 00:00:38.844: `a keyboard on port 5 (low speed, c0f4:08f5); its keys reach the shell`. Line 848, 00:01:33.198: `$ echo one`, then `one`. Line 850, 00:01:52.010:
`$ echo two`, then `two`.

**Third, crate `8d2eb653`.** Line 166: the same keyboard line, port 5. Line 272: `$ echo one`, then
`one`. Lines 274, 338 and 402: `$ help`, each with its output. Line 466: `$ echo two`, then `two`.

Operator's word, or the bench session's, and not in either log:

- The replug between `echo one` and `echo two`, in both boots. No line records a replug.
- That the keys came from the USB keyboard. The logs show what reached the shell, not from where. For
  the third boot the bench session says it typed nothing over serial. For the second, the capture
  opened the port read-only, and no record here says whether anything else wrote to it.
- That the keyboard was in the same jack throughout.

## Limits

- No image is the #4416 head alone. The third is a merge of four lines of work, the second carries
  the display diagnostic, and both are unpushed.
- The split driver that #4416 merged (`0900ccd5d8`) has not run on hardware in either boot. A boot of
  `317d9feda8` is a boot of the driver before the split.
- No log shows a hub in the keyboard's path, so the hub requests are not shown on hardware with the
  fix, at either crate commit.
- One keyboard, at low speed, on one port of one controller. One boot per crate commit.
- The comparison and second boots differ by the fix and by the display diagnostic, not by the fix alone.
- QEMU completes a status stage sent the wrong way, so it has no counterpart to this result.
