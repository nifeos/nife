# xenon, 2026-12-02 (UTC): the xHCI probe run

One boot of the `xhci_port_probe` image on xenon's Intel 200-series PCH xHCI (`8086:a2af`), for the
hardware checks of milestone 1060 (the outside review's findings land before its first release).

| item | value |
|---|---|
| nife commit | `d179b8d9f0f36b7a62486cb414dc702c4fe13303`, as reported by the bench session; the log does not name its commit |
| build | `cargo xtask uefi-image --features xhci_port_probe`, debug profile |
| image SHA-256 | `738e18a7c398bfe564e5923f3e4f45f12426f1c2d8118279dd665abcadfccbbd` |
| capture | first bytes 20:22:14 UTC, stopped 20:41:34 UTC; the log has no timestamps |
| log | `xhci-probe-run.log`, SHA-256 `940f0785ca9df0826dc42aec7900d32260d9e5b3a85d6e8e25ae9cea7470265a` |
| raw capture | 35,454 bytes, SHA-256 `a16b4edcff4c4c264533320f5a6504236ceb8a2f8d921a8c30e8f586f0fc36ec`, kept off-tree |

The log is the raw capture cleaned by the bench brief's step 6 command, which drops the bytes that
are not printable. It keeps the LAN addresses the boot printed. Unit-specific details of the bench
are kept off-tree by the maintainers.

## How the session ran

- A raw read-only reader captured the serial line, not `script/board-console`.
- The serial adapter vanished once and the operator replugged it.
- No clean eject of the boot stick was seen before xenon was booted from it.
- The operator followed the instructions partly out of order. They skipped the first drive step and
  moved the keyboard from port 5 to port 7 unasked.
- What the operator held, and which jack it was in, is the operator's word throughout. The log shows
  only ports and, for an attached device, descriptors.

The image predates `98dd41a0ee`, which fixed what the probe prints. Three lines of this log need
that correction:

- `(Hi=2 Lo=1)` is swapped. `HCSPARAMS2=0x14200054` holds Hi=1 and Lo=2. The count, 34, is right.
- `port 21 ... at its reset` is not a reset. `PORTSC` was `0x00001203`, already enabled, so the driver issued none.
- `NOT the default id` means not one of default ids 1 to 5.

## What each check shows

| check | result |
|---|---|
| Legacy support handoff | not presented |
| Port debounce | settled every time; no bounce seen |
| USB 3 port, and its USB 2 twin | speed id 4 on ports 19 and 21; port 21 pairs with port 7 |
| 64-byte contexts, scratchpads | scratchpads shown; 64-byte contexts not presented |
| Event ring wrap | shown |
| Command ring wrap | shown |
| Endpoint 0 stall and recovery | shown, 10 times |
| Speed ids other than the defaults | shown; one drive reported an id the USB 3 table does not define |

### Legacy support handoff

`USBLEGSUP=0x00002201`: bit 16, the BIOS semaphore, reads 0, and so does bit 24, the OS one. The
firmware held nothing to hand over. `USBLEGCTLSTS=0xc0000000` sets only bits 31 and 30, the
write-one-to-clear events for a BAR write and a PCI command write; every enable bit reads 0.

### Debounce

Ten debounce lines: one for every port at boot and nine for hot plugs (port 5 three times, port 7
four times, ports 4 and 21 once each). Each settled after 100 ms with 0 bounces in 4 samples. None
timed out. No bounce was seen, so "after its last bounce" is not exercised. The three
devices present at boot were found at the scan that followed the boot line.

### USB 3 and the twin

The operator says one drive was used for all three connects:

| connect | port | keyboard's port | attached |
|---|---|---|---|
| first | 19 | 7 | no |
| second | 21 | 4 | no |
| third | 21 | none | yes |

Each reported `PORTSC=0x00001203`: enabled, speed id 4. Only the third was addressed. It answered a
device qualifier with 10 bytes, stalled on `bRequest` 0xff, recovered, and its 18-byte device
descriptor read again as `154b:1006`. The probe's
source expects a device at this speed to refuse the qualifier; this one did not. The driver serves keyboards, so it served no class of the
drive. The earlier two connects were not attached, so their identity is the operator's word.

After the second and third connects a device appeared on port 7, with no keyboard there. The first
of those read full speed before any reset, and was not attached because a keyboard was being served.
The second read full speed, then high speed after its reset. `PORTSC`'s speed field is invalid on a
USB 2 port until after a reset (xHCI 1.2 Table 5-27, section 5.4.8), so the full speed readings mean
nothing. No descriptor of the port 7 device was read. The operator says the keyboard was next in the
drive's jack, and it came up on port 7. So port 21 pairs with port 7, by that inference. Nothing
appeared on a USB 2 port after the first connect, so port 19's twin is not known. Speed id 5 was not
presented.

### Scratchpads and contexts

`Max Scratchpad Buffers=34`, `34 of 34 array entries`, and `HCH=0` once running. `HCCPARAMS1` is
`0x200077c1`, so `CSZ` (bit 2) is 0: 64-byte contexts were not presented.

### Event ring, interrupt ring, command ring

Event ring laps 1 to 7: each wrote EHB=1 and read back EHB=0. The busy bit is write-one-to-clear, and
reading 0 afterward does not prove it was set beforehand. Interrupt ring laps 1 and 2. The command
ring took 511 of 511 No Ops, 2 laps, PASS.

### Endpoint 0 stall and recovery

Ten stalls, each with Reset Endpoint Success, Set TR Dequeue Pointer Success and a Success re-read of
18 bytes. Eight were the keyboard (`c0f4:08f5`), once at boot and at seven re-plugs; one was the boot
stick (`0781:556c`); one was the drive. The keyboard refused the qualifier; the stick and the drive
answered it and then stalled on `bRequest` 0xff. All ten recoveries named endpoint 1, endpoint 0's
index; no interrupt endpoint recovery is among them.

### Speed ids

The USB 2 capability (ports 1 to 16) defines ids 1 to 3 with the default values. The USB 3.0 one
(ports 17 to 26) defines ids 1, 2 and 3 at 1248, 2496 and 4992 Mb/s, not the defaults. Those three
dwords are the SSIC rows 1 to 3 of xHCI 1.2 Table 7-12, its example for an SSIC implementation. The
drive reported id 4, observed on one drive at one speed. The specification settles what that is:

- Section 7.2, on `PSIC`: with a nonzero count "all speeds supported by the protocol shall be
  defined using PSI Dwords, i.e. no implied Speed ID mappings apply".
- Table 7-13's footnote 120: default ids appear in `PORTSC` only if `PSIC` is 0.
- Table 7-10: an attached device's `PSIV` is what `PORTSC` reports.

Id 4 is not in this controller's table, so reporting it departs from those rules. In the same
example Table 7-12, row 4 is another SSIC rate, 1458 Mb/s; in default Table 7-13, id 4 is SuperSpeed. The field is not misread:
`PORTSC` bits 13:10 of `0x00001203` are 4, and the USB 2 table decodes to the defaults by the same
code. Why the controller does it is unknown. No erratum was looked for, and the link rate
was not measured. The driver treats id 4 as SuperSpeed, which the table does not say.

## Also observed

- Caps Lock does not work on the keyboard. It is milestone 1213 (nifeos/record#332).
- The 4K screen shows 10 rows of text: the terminal covers the top 546 rows of pixels, 137x10 cells
  at scale 2, and the log says the screen is too large to map whole. A separate lane has it.
