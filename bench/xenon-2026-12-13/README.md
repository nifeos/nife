# xenon, 2026-12-13 (UTC): the mass storage wait runs, W1 and L0

Two boots of xenon (Intel 200-series PCH xHCI, `8086:a2af`) for
[partsfoundry/universal_serial_bus_host#82](https://github.com/partsfoundry/universal_serial_bus_host/pull/82).
W1 boots the `usb_host_probe` image, which waits 1000 ms after `SET_CONFIGURATION` before its first
class request, with the SanDisk Ultra (`0781:556c`) attached and the SanDisk Cruzer (`0781:5530`) as
the control drive. L0 boots Fedora Linux 44 Live with `usb_storage`'s `delay_use` at 0 and captures
the Ultra's control transfers under `usbmon`. The same sitting captured the CH343 (`1a86:55d3`)
line-coding evidence for
[partsfoundry/universal_serial_bus_host#84](https://github.com/partsfoundry/universal_serial_bus_host/pull/84),
recorded on that issue.

## What was booted

The probe image and the two capture scripts were built from nife
`bb9879a1badb9eaf8981ec5881dfaffc4ba47549` on 2026-12-13 (UTC). The build record gives the crate
pins: `universal_serial_bus_host` 0.1.0 from crates.io, and
`extensible_host_controller_interface` 0.1.0-pre.8 from
`https://github.com/partsfoundry/extensible_host_controller_interface` at
`9a5245d55d7f575256b02f0576fd745a77e89a62`. Its Fedora build container held
`gcc-16.2.1-3.fc44.x86_64`, `glibc-2.43-9.fc44.x86_64`, `libusb1-1.0.30-1.fc44.x86_64` and
`libusb1-devel-1.0.30-1.fc44.x86_64`; the record's `fedora-image` line names the container image
digest `ae7fd5c3b1196aa09784f39fc90ad49daab39b7939f9194c83e77d0416fc87e8`.

| file on the stick | SHA-256 |
|---|---|
| `EFI/BOOT/BOOTX64.EFI` (the `usb_host_probe` image) | `93da6b9d9b02e19d87e9fc7a5e9b34f06e6c65d7f32358587c94749216c4276e` |
| `xenon-usb-82-84/ch343-line-coding.sh` | `993a7f30a42d68d1d1353190331e50133c3bd98903ee4a878a1f79ddc33f798c` |
| `xenon-usb-82-84/get-line-coding` | `172b29589663ec33c035cf7353523fd243192b8e121a6510730fffe4bea51169` |
| `xenon-usb-82-84/ultra-delay-use-0.sh` | `9d5133183dbb2c03b3a889f8c252fbcc673609f51c354dce7630c70833047e1c` |

L0 ran on Fedora Workstation Live 44 (`Fedora-Workstation-Live-44-1.7.x86_64.iso`, SHA-256
`1620295f6a00c27c3208f0c00b8ece4eab1ec69b9002152d97488bf26a426ddf`), kernel
`6.19.10-300.fc44.x86_64`. The build record's rehearsal passed (`rehearse-fedora: pass`): it booted
Fedora 44 Live under QEMU with SELinux enforcing and no denials, and ran both capture scripts
against stand-ins for the CH343 and the Ultra. It checked both line-coding directions, the L0 four
lines and the scrub. The build record's probe check also passed (`check-probe: pass`): three waits, each
before its `GET_MAX_LUN`, with timer gaps 1.055, 0.980 and 1.060 seconds.

## The arrangement

The run sheet expected two Ultra sticks: the test drive in the front jack and stick A in rear port
5. The desk had one SanDisk Ultra (`0781:556c`, volume `NIFE`), the same unit that had been stick A
on 2026-12-09. Before the sticks were written, the operator ruled that the one Ultra would serve as
both. W1 therefore booted the probe from the Ultra in the front jack (controller port 1), as
2026-12-09 run X1 did, and the probe waited 1000 ms before sending `GET_MAX_LUN` to device 1, its
own boot stick. The Cruzer (`0781:5530`) on controller port 4, the leftmost rear jack facing the
back, was the control drive. The keyboard sat on port 7. A USB 2 hub on port 2, with its SuperSpeed
half on port 23 and a microphone behind it, remained attached, and the mouse sat in the rear port 5
jack. None of these touches the Ultra on root port 1.

For L0 the Cruzer held the Fedora 44 Live image and booted xenon. The Ultra was unplugged while the
scripts were copied to `/tmp`; it was mounted only to copy them and, at the end, to receive the
captures. `ultra-delay-use-0.sh` then prompted for the Ultra to be plugged into the front jack.

## The logs

`xenon-w1.log` is the console capture of W1 with the firmware's lines cut off the front, carriage
returns kept as line ends, and every other byte outside the printable set dropped; it begins at
nife's first line. The three Linux files are the captures `ultra-delay-use-0.sh` took on Fedora 44
Live: the `dmesg` extract, the four `usbmon` lines of L0, and the script's own log.

Serial numbers are withheld. The probe image withholds serial strings itself, and the Linux scripts
delete `SerialNumber:` lines from the dmesg extract before the capture. The session ran
`usb-scrub-check.sh` over the public and Linux files with the serials it collected, and the check
reported `usb-scrub-check: clean`; `serials.private` was deleted as the run sheet requires.
Unit-specific details of the bench are kept off-tree by the maintainers.

| log | SHA-256 |
|---|---|
| `xenon-w1.log` | `0d441ba616b54031b19f46f2759d0b748274d98a69555183802b4fcc0b558346` |
| `dmesg-delay-use-0.txt` | `708bfd4a738304cb7dafc010d74a2c5a55d3ee48b51d860c5a9fbb3497593cab` |
| `linux-usbmon-delay-use-0.txt` | `8ee6d13c22471dc4535d565b722183935abf71eab31173f61afb8422ed0f75f7` |
| `ultra-delay-use-0-log.txt` | `3e07e3f67420a994bc0c7c764421e951d311ff948eee39f872b01b656da612fa` |

## What each run shows

- **W1:** device 1, the Ultra on controller port 1, printed `exchange 1 mass_storage waited 1000 ms`,
  `exchange 1 mass_storage get_max_lun Ok(LogicalUnit(0))` and `exchange 1 mass_storage inquiry
  ended Passed`. That image printed the waited line before `get_max_lun`; nifeos/nife#5481 moves it
  after the inquiry. The same drive had given no answer to `GET_MAX_LUN` sent at once in five earlier
  boots. Device 4, the Cruzer on port 4, printed the same three results, so the control passed.
- **L0:** `delay_use` was 1; the script set it to 0 for the capture and wrote it back to 1. The four
  `usbmon` lines show `SET_CONFIGURATION` completed at timestamp 1679943272 and `GET_MAX_LUN`
  submitted at 1679945620, 2348 microseconds later; it completed at 1679945690, 70 microseconds
  after submission, with answer `00`.

The results and what they establish are argued at
[partsfoundry/universal_serial_bus_host#82](https://github.com/partsfoundry/universal_serial_bus_host/pull/82).
