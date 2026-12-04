# xenon, 2026-12-04 (UTC): the PCI walk at pci_configuration_space 8f938577

One boot of xenon with the head of #4540, which pins partsfoundry/pci_configuration_space@8f9385772b
(the merge of partsfoundry/pci_configuration_space#11: walk only device 0 below a PCI Express
downstream port). xenon's PCI walk is unchanged by it. This is evidence for that one image and for no
other.

| boot | nife commit | image SHA-256 | log |
|---|---|---|---|
| 2026-12-04, image built 19:21, log last written 19:46 | `baec58d6db32e2f8644b7d767d2bd4f49cc6b6d7` | `fb6cc4f3f3777cd3c8ac06ec049c5e3ae10c5ff0945a9a2abef4541bc50e8be6` | `session.log`, lines 82 to 339 |

## What ran

`cargo xtask uefi-image --release` at `baec58d6db`, with no extra features. `BOOTX64.EFI` is
7,983,616 bytes. `cargo xtask uefi-boot --release` passed under OVMF with this file first. The file was
written to a FAT32 stick as `/EFI/BOOT/BOOTX64.EFI` and booted from the stick through the firmware's
boot menu (F12).

What ties the log to the image: the QEMU boot of this file printed the same `running at`
(`0xffffffff82020930`), `stack top` (`0xffffffff82196000`) and ramdisk size (6406144 bytes, 134
programs) as lines 84, 215 and 223. That QEMU log is not committed.

Lines 1 to 80 are an earlier boot of a different kernel: its `running at` is `0xffffffff8203fcf0`,
and it ends at the screen probe's `2160 rows, using 2116` line. The log does not say which image that
was, so nothing here rests on it.

## The log

| log | source | cleaned |
|---|---|---|
| `session.log` | 21,045 bytes, SHA-256 `ecdf58b38843cdeb2e0978587c00d50f5abfcbe7cdaeb56f406e244c0d32460e` | the same bytes |

The `tr` of `briefs/bench-session.md` step 6 removes nothing (0 bytes). The log has no timestamps.
Lines 274 to 326 interleave the output of more than one core and are partly unreadable as captured.

The capture tool was run without `--board xenon`, so it printed a `failed: ... clock (absent on radon
...)` line of its own. That line is a capture artifact, judged against radon's expectations. It is not
in `session.log` and is not a result.

## What the log shows

- **The PCI walk** (lines 167 to 187) lists the same 17 functions as
  `bench/xenon-2026-12-03/keyboard-crate-8d2eb653.log` lines 88 to 108, byte for byte, ending
  `17 function(s) over 3 bus(es) of the 128 described`. The root ports `00:1b.0` and `00:1c.0` lead
  to buses 01 and 02, and each has one device: `01:00.0 1344:5411` and `02:00.0 8086:24fd`.
- **Self-tests** (line 339): `v1 12 of 15 passed, 3 absent: block_device clock
  true_random_number_generator`, the same three absences as 2026-12-03.
- **Keyboard and screen**: line 245, `a keyboard on port 5 (low speed, c0f4:08f5); its keys reach the
  shell`. Line 248, `3840x2116 pixels of it at scale 2 served by framebuffer_driver, a 137x40 terminal
  on it`.
- **Network**: line 268, the e1000e has no link, so no stack started.
- **`walk ends: NotPresent`** (line 326) is not the PCI walk. `report_walk` in
  `kernel/src/arch/x86_64/exceptions.rs` prints it, as part of the page-table walk it reports for a user
  thread the self-tests kill on purpose. `bench/xenon-2026-12-03/keyboard-crate-8d2eb653.log` line 244
  has the same diagnostic in the same place, a level 2 entry `[5] = 0x0000000000000000` ending the walk.

Operator's word, and not in the log: after the shell prompt, the monitor showed `$ echo hello`, then
`hello`, then `$`, typed on the USB keyboard. Serial does not carry the shell's output after the
kernel hands the screen to the userspace terminal. A photo of the monitor exists and is kept off-tree.

## Limits

- Both root-port links on xenon had only device 0 below them, so this boot shows no regression, not
  the fix. The fix shows on radon (JH7110), whose root port answers at every device number: nife#4434,
  `bench/radon-2026-12-04/4434-README.md`.
- One boot of one image, with no switch on the path. The log does not show whether either root
  port forwards Alternative Routing-ID Interpretation (ARI) function numbers.
