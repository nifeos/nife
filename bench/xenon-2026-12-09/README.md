# xenon, 2026-12-09 (UTC): the USB host probe, the port probe and a Linux control boot

Seven boots of xenon (Intel 200-series PCH xHCI, `8086:a2af`), following
[nifeos/record:notes/usb-host-probe-bench.md](https://github.com/nifeos/record/blob/main/notes/usb-host-probe-bench.md).
Five boot the `usb_host_probe` image (X1, X2, X2b, X2c, X2d), one the `xhci_port_probe` image (X3),
and one SystemRescue 13.03 as the runbook's boot 3, the Linux control (X4). Each log is that boot's
serial console capture.

| run | image | boot stick | log |
|---|---|---|---|
| X1 | `usb_host_probe` | the Ultra (`0781:556c`), front jack | `x1-usb-host-probe.log` |
| X2 | `usb_host_probe` | the Ultra, front jack | `x2-usb-host-probe.log` |
| X2b | `usb_host_probe` | the Ultra, front jack | `x2b-usb-host-probe.log` |
| X2c | `usb_host_probe` | the Ultra, front jack | `x2c-usb-host-probe.log` |
| X3 | `xhci_port_probe` | the Ultra, front jack | `x3-xhci-port-probe.log` |
| X2d | `usb_host_probe` | the Cruzer (`0781:5530`), controller port 4 | `x2d-usb-host-probe.log` |
| X4 | SystemRescue 13.03, serial console entry | the Cruzer, controller port 4 | `x4-linux-control.log` |

X2d ran after X3: it was added once X3 had shown which jack is which port.

## What was booted

Both nife images were built from nife `8ae3000523`, whose source outside `bench/` is `main` at
`845bda2f8f458a107dc1920c5c0df06a1ab8aad4`, with `cargo xtask uefi-image --features <feature>`,
debug profile. That commit pins `universal_serial_bus_host` at
`80d6c11af9566a0ba899b166b34793e23f9eaaae` and `extensible_host_controller_interface` at
`9a5245d55d7f575256b02f0576fd745a77e89a62`.

| image | `BOOTX64.EFI` SHA-256 |
|---|---|
| `usb_host_probe` | `926d0d60e0e9bb6973007199b6ce6b487a3b6b9e5377a86a9dbf8983e980bbe1` |
| `xhci_port_probe` | `0d0d80aced68a9c602d113b8313d0639075ae7c8c965667857abd545e7ced253` |

X4's stick holds SystemRescue 13.03 (`systemrescue-13.03-amd64.iso`, SHA-256
`b71b98ba6b92145524cb1a72206b9888a59861ad6fb05d127faf618ca0136891`). The SHA-256 matches the
project's published checksum, and its detached signature verifies against the project's key
`62989046EB5C7E985ECDF5DD3B0FEA9BE13CA3C9`, fetched over HTTPS from the project's site and certified
by nothing else. The ISO's files were copied to a FAT32 volume labeled `RESCUE1303` and checked file
by file against the ISO; the copy also left a macOS `._100-defaults.yaml` beside the real one, which
SystemRescue reports as a configuration error and ignores. GRUB mirrors its menu to `ttyS0`, and the
entry "Boot SystemRescue with serial console (ttyS0,115200n8)" puts the shell there.

## The logs

Each log is the capture with four changes: terminal escape sequences (GRUB's screen drawing and the
shell's OSC 3008 marks) are removed, carriage returns become line ends, other control bytes are
dropped, and every unit serial number is replaced with `<serial withheld>`. That covers the device
serials in dmesg, the NVMe serial in `nvme list`, the serial adapter's device node name, and one
usbmon line whose payload is the Ultra's serial string descriptor in UTF-16, which reads
`<serial string descriptor withheld>`. The probe images withhold serial strings themselves. The
firmware's boot menu does not reach the serial line. The probe logs hold the keystrokes typed in each
keyboard window; nothing private was typed. Unit-specific details of the bench are kept off-tree by
the maintainers.

| log | SHA-256 |
|---|---|
| `x1-usb-host-probe.log` | `2c1cbe5f6dee2e0d8542adfcc86656b5a47de433915c3a0a41c03a3fc4a5356f` |
| `x2-usb-host-probe.log` | `e394bf1919cb0c55125060b42644fcc79fbe03b6a3c60e239ae05f8a80023809` |
| `x2b-usb-host-probe.log` | `43824d0a10c4061d990f32b706721705c16452322a2be92602bd5f51ec6487f4` |
| `x2c-usb-host-probe.log` | `29a3bfabdd6f0a8826108fc1be9099b8218eb1e2c481a3fd46afe3bba7340c0e` |
| `x3-xhci-port-probe.log` | `cf9f8cda98a23542cf4a26e00ad36819859545b2eb532f3317556503453599fd` |
| `x2d-usb-host-probe.log` | `ea08fe8bd7e74036ab22c593458bc5893d78a0e2cb19338afc18d2e690430355` |
| `x4-linux-control.log` | `d0e5bb3d467caffccc37a28956dac93b3cb3cf54faa3f3ef6f9d4219932ec65e` |

## How the session ran

- The operator moved devices between boots and reported each arrangement; which jack held what is the
  operator's word. The logs show controller ports and descriptors.
- The serial adapter dropped twice during X3 and X2d. The capture reopened it each time and marks
  each drop in the log.
- Firmware leaves the controller halted (`USBCMD=0`, `USBSTS=0x11`), so the keyboard stops working as
  soon as nife takes over. `USBLEGSUP=0x00002201`: the firmware holds nothing to hand over.
- At X4's first boot the GRUB countdown ran out on the default entry, which has no serial console.
  The operator rebooted and picked the serial entry. Keys the session sent to select it arrived after
  the kernel had started and show in the log as `^[[B` at the initramfs; nothing read them.
- The CDC ACM adapter in X2b and X2c is radon's console adapter (a CH343), borrowed with its UART
  leads left on radon's header. After X4 it went back on the bench host's USB, so radon's console is
  restored; the operator confirmed both. That is why X4 has no `stty` row.

## What each run shows

### X1 to X2d: `usb_host_probe`

| run | arrangement | result |
|---|---|---|
| X1 | Ultra on port 1; USB 2 hub on port 2 with the microphone (2.2), the Cruzer (2.3) and the mouse (2.4); keyboard on port 7; Lexar on SuperSpeed port 19; a SuperSpeed hub on port 23 | every device enumerated. Cruzer and Lexar: `get_max_lun` one unit, `inquiry ended Passed`. Microphone: report descriptor read, 24 items. Mouse window 2 reports; keyboard window 0. Ultra: `get_max_lun failed Timeout` |
| X2 | as X1 but the Cruzer on port 3, the mouse on port 5, the Lexar behind the SuperSpeed hub | Lexar not seen, as the runbook expects (the crate does not descend a SuperSpeed hub). Keyboard 1 report, mouse 0. Whether the operator typed during the keyboard window is not established. Ultra timeout |
| X2b | X2 plus the CDC ACM adapter on a root port, on an unproven cable | keyboard 32 reports (the window's cap) in 3.88 s; mouse 0, not moved; the adapter never connected (CCS=0 on every port), which the cable explains |
| X2c | hub unplugged; CDC ACM adapter on port 2 on a known-good cable; Cruzer on port 3 | **CDC ACM**: `set_line_coding Ok`, `line-coding unchanged true` (9600 8N1). **Mouse**: 32 reports, both signs of motion, the right button. **Keyboard**: 32 reports. Cruzer passed. Ultra timeout |
| X2d | booted from the Cruzer on port 4; Ultra plugged in but not the boot device, port 1 | Cruzer passed; Ultra `get_max_lun failed Timeout` again; keyboard 26 reports |

X2d rules out "being the boot stick" as the cause of the Ultra's timeout. It does not rule out firmware
contact in general, since the firmware enumerates the Ultra for its boot menu either way.

### X3: `xhci_port_probe`

| check | result |
|---|---|
| USB 3 ports and their USB 2 twins | front jack 17/1; rear jacks from the left, facing the back: 19/4, 20/5, 21/7, 22/3 |
| Speed id | 4 on every SuperSpeed connect (ports 17, 19, 20, 21, 22) |
| Debounce | 11 lines, 1 at boot and 10 for hot plugs, each settled after 100 ms with 0 bounces in 4 samples. The operator made several deliberate half-inserted wiggles; the log shows one connect on port 19 for them. A bounce was not provoked by hand |
| Endpoint 0 stall and recovery | 13 stalled requests (`0x80 0x06 0x0600` and `0x80 0xff`), each followed by Reset Endpoint Success and a device descriptor read Success |

### X4: Linux control

| capture | result |
|---|---|
| Ultra `GET_MAX_LUN`, cold attach, captured with usbmon | answered: status 0, one byte `00` (one unit), 119 µs after the request. Linux sends it 1.027 s after `SET_CONFIGURATION`, because `usb_storage`'s `delay_use` is 1 s. INQUIRY, TEST UNIT READY, READ CAPACITY and READ(10) all pass. No quirk applies: `usb_storage` quirks empty, device quirks `0x0`, driver `usb-storage` |
| sysfs descriptors | nine devices, as bytes |
| HID report descriptors | microphone (50 bytes), mouse (64) and keyboard interface 0 (65) match the probe's byte for byte. Keyboard interface 1 (115 bytes) is one the probe does not read |
| SCSI identity | Cruzer `SanDisk`/`Cruzer`/`1.00`; Lexar `Lexar`/`USB Flash Drive`/`1100`; Ultra `SanDisk`/`Ultra`/`1.26` |
| Hubs | USB 2 hub `0bda:5411`, 5 ports; SuperSpeed hub `0bda:0411`, 4 ports, with the Lexar on port 4 at 5 Gbps |
| CDC ACM `stty` | not taken: the adapter was not attached during X4 |
| dmesg | no USB disconnects or resets |
| NVMe namespace formats | `nlbaf 0`, `flbas 0`: the drive offers one LBA format, 512 bytes |

nife sends `GET_MAX_LUN` straight after `SET_CONFIGURATION` and waits 5 s; the setup packet is the
same bytes Linux sends. Linux, asking a second later, gets an answer at once. Whether the Ultra
ignores a request that arrives too soon after configuration, or the probe's control-IN path fails on
this device in a way the Cruzer does not trigger, this capture cannot say.
