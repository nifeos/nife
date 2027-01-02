# xenon, 2026-12-28 (UTC): USB 3 hubs and the SanDisk Ultra settle ladder

One sitting on xenon (Intel 200-series PCH xHCI, `8086:a2af`) in two blocks. The first brings up a
USB 3 hub in the keyboard driver, for [nife#5094](https://github.com/nifeos/nife/issues/5094). The
second bounds how long the SanDisk Ultra (`0781:556c`) needs between `SET_CONFIGURATION` and
`GET_MAX_LUN`, for [nife#4986](https://github.com/nifeos/nife/issues/4986). The capture files date from 04:54 to 05:33 UTC on 2026-12-28. The comments on those two issues date the sitting 2026-12-27.

## Images

Every image is an x86_64 `cargo xtask uefi-image` debug build.

| logs | nife commit | features | `BOOTX64.EFI` SHA-256 |
|---|---|---|---|
| `xenon-hub-h1`, `h2` | `eff420135a187ce1b5ae4c8dd3512045350f8769` | none | `9421ad81ba90883d734f70071be9a23d5ff43e5d6928de91ceaa60550dfd13ed` |
| `xenon-hub-h3` | the same | `xhci_port_probe` | `2ea8e9153b2807cd62d43fcf45f161184e2a1a431bf07ae4049f97cc402abab0` |
| `xenon-ladder-0-*` | `b231c0b31d85de29f16c8acd935aa46ef2ef6cff` | `usb_host_probe` | `b4f817702870266217a4d3c3b7d4e427dbecb0a4037e0f162ba53ebe206316f0` |
| `xenon-fixed-ladder-*` | the same, plus `probe.patch` | `usb_host_probe` | `a8dc052fe006ab0ca8010a003a8c64dd90340f62284ccd4d991d3d9c34281d22` |
| `xenon-dec9-probe-1` | `8ae3000523281793660aacdaf4ba439e7e6d33a0` | `usb_host_probe` | `b7c874958e9f2eb373ff546ff3d841f89fbf960bd5dddd23575b88eabd6c7a53` |

| commit | `universal_serial_bus_host` | `extensible_host_controller_interface` |
|---|---|---|
| `eff420135a` | 0.2.0 | 0.1.0-pre.10 (`2ae9113357`) |
| `b231c0b31d` | 0.1.0 | 0.1.0-pre.8 (`9a5245d55d`) |
| `8ae3000523` | 0.1.0-pre.3 (`80d6c11af9`) | 0.1.0-pre.8 (`9a5245d55d`) |

`probe.patch` was the bench-only patch for that sitting. It moves the probe's `waited` line
from before `inquire()` to after it, and nifeos/nife#5481 puts that move in main. The December 9 image here is a rebuild of that day's commit. Its bytes differ from the image that day booted (`926d0d60e0e9bb6973007199b6ce6b487a3b6b9e5377a86a9dbf8983e980bbe1`).

## The logs

Each log is the serial capture with carriage returns and every other byte outside tab, newline and
printable ASCII removed. The maintainers keep the raw captures and unit-specific details of the bench off-tree. One
further boot at 500 microseconds left an empty capture when the serial
adapter dropped; this folder leaves it out and no count includes it.

| log | SHA-256 | raw capture |
|---|---|---|
| `xenon-dec9-probe-1.log` | `4cfc93a0f44f5bdfd64e3b0d6f163cc83b10128f62509cc91455f5af3ec30e11` | 48585 bytes, `ec1c7439290dd212013d43dff7cce2169bd570aa78d22e70ee597b8f3a449944` |
| `xenon-fixed-ladder-0-1.log` | `ea29b4f5539f892166473f37b51a9b20ca1900673b227dbeff51133efd91184f` | 36722 bytes, `0f3d12ec062aa74ac6a66a611ecd7a301c251a1e593ef16f22f1d7be8c0254ed` |
| `xenon-fixed-ladder-0-2.log` | `eeecb0dedbf87e72923a5f3793a41cd5491203f8d4a240a9fe83730d036a1fb7` | 36279 bytes, `55ef301811e1e08c2471703f03ca144e9a4ec8ae069dbcea39bd592c3d4bf0f5` |
| `xenon-fixed-ladder-0-3.log` | `c56896af6b860966ca67692abb5cfbc506c24ea784cdbc283002880bed817ad7` | 46868 bytes, `9d11acc7302678dcea1241c7dce50575cd1960e505b1aaffcf994d0433788a37` |
| `xenon-fixed-ladder-100-1.log` | `bd5475772b71cbfc3ff448d023426906398f1ec1518a3477c674780908f62022` | 37020 bytes, `701fdcb9e8bbc5c9473da7adb4fc4c7bc94b250c4fcd4916b3754f33a9e4a4b0` |
| `xenon-fixed-ladder-100-2.log` | `2885593e638fe96a976af3bc671ff097f10a2b9f05955af7663e99f6c1e24b71` | 37075 bytes, `160f6b6b3e2f7fb0c6390bae543fff1fec86bcaa21f53a299f3d8a8430ca4ced` |
| `xenon-fixed-ladder-100-3.log` | `117b2abb31efcbe89b85899e6c9fe425780953128358e7d5d3b9628d9d193ef0` | 37046 bytes, `3d7c785149632d18de6d6405e6c7b3c3ea5cc026700708385622ee00b8d9e15b` |
| `xenon-fixed-ladder-500-1b.log` | `a17394480efec78c705a787d801e73dfbfa8b54beaf145044a2c3a056391558c` | 43270 bytes, `7c638f9cbe015f557b127db48dd317212f5403c8d0af992b1c4774cff885b4ba` |
| `xenon-fixed-ladder-500-2.log` | `4f7051c63220d5e9a7927f887e2203f97654ba240020953f6fb00d2824f2cd9f` | 32907 bytes, `4fce27c4d2e13e27639091b1c751f502c5576a941edb13cbeebbb4b92217e594` |
| `xenon-fixed-ladder-500-3.log` | `91f641c2b0f3157115bfab993d14e09bd4b42a8c48a423a198e7a6a6a5e4ac2e` | 44364 bytes, `b1e9f5e86c9f50611616c400b9ad49bb65177e750bd566f27397bdcac98021b4` |
| `xenon-hub-h1.log` | `32facfbea16f551d786a68e81b80198e41f7284653e9807f2967e5a4473a32f5` | 34745 bytes, `d9c6ca6ed4a11bed8d50927725643be9816dae5d981a425b1bd854958f54858b` |
| `xenon-hub-h2.log` | `86ba3e05a9745128f3bb8c11e25c326b2d6308d1f75a314142f8a9686d74c646` | 17329 bytes, `80b743af114cd56ef452363ef4774b40da6bec6be610c78f010393a1b1a575a6` |
| `xenon-hub-h3.log` | `eaed000675040c9ea49e1f87622ba5471190553d0fbd416de15f713767a2176e` | 29510 bytes, `85b6ecb809c64e30d531965446bd89ca29fe6ff7a75692c28bbdbc5be40bacd0` |
| `xenon-ladder-0-1.log` | `9a6786f354169b36828ad02098c55c41d5dd96d6a35bcc2d08a6ab328d75f9d0` | 35690 bytes, `8664ddd40d82e0c58932bf471d5b8796f169d6c10196680c83933502283531b9` |
| `xenon-ladder-0-2.log` | `3b82076d901661f78187fd1cc10282c3f0ae1a74b8e331400742d7f94c459fdd` | 46130 bytes, `8b4c6e367e5a638f3bc28c8103886d4de173ac0a740b9bd9757ab3eddd734e32` |
| `xenon-ladder-0-3.log` | `78c5550578ebfbb3bb2dd21f72bf7146c150bbf5a92799dfc96704c0fc46d236` | 48806 bytes, `0bf90c2d632803e7dd1b8068fa5a97d4a9c34e808877220c94c0b8040a538cd6` |

## USB 3 hubs

The hub is a Realtek `0bda:0411` (its USB 2 half is `0bda:5411`) in a front USB-C jack. Its
SuperSpeed half came up on root port 24 and its USB 2 half on root port 2.

| run | arrangement | result |
|---|---|---|
| H1 | SuperSpeed stick (`05dc:a838`) on hub port 4, no keyboard | `no keyboard yet`, with port 24 refused as not a boot keyboard (4) |
| H2 | low speed keyboard (`c0f4:08f5`) behind the hub | `a keyboard on port 2.4`; `echo hub` typed on it printed `hub` |
| H3 | H1's plugs, port probe image | the stick read at boot and again after each of two replugs |

- `xenon-hub-h1.log` holds two boots. The keyboard was still on a root port in the first, so only the
  second counts.
- H3 has three `18 bytes, 05dc:a838` lines, one at boot and one per replug. That the port was in U3
  before each pull follows from the driver's code. The log does not print it.
- The sitting tried no SuperSpeed keyboard. No link step failed, so the USB 3 failure sentences did not run
  on hardware.

## The settle ladder

The Ultra was the boot stick on controller port 1. A Kingston DataTraveler on port 7 was the control,
and the keyboard was on port 4. Each row is a fresh boot. The wait is what the probe sleeps after
`SET_CONFIGURATION` returns, set by the settle file on the boot stick. Nobody measured the gap
on the bus.

| log | wait | Ultra `get_max_lun` | Ultra inquiry | control |
|---|---|---|---|---|
| `xenon-fixed-ladder-0-1` | 0 us | `failed Timeout` | not reached | passed |
| `xenon-fixed-ladder-0-2` | 0 us | `failed Timeout` | not reached | passed |
| `xenon-fixed-ladder-0-3` | 0 us | `failed Timeout` | not reached | passed |
| `xenon-fixed-ladder-100-1` | 100 us | `Ok(LogicalUnit(0))` | Passed | passed |
| `xenon-fixed-ladder-100-2` | 100 us | `Ok(LogicalUnit(0))` | Passed | passed |
| `xenon-fixed-ladder-100-3` | 100 us | `Ok(LogicalUnit(0))` | Passed | passed |
| `xenon-fixed-ladder-500-1b` | 500 us | `Ok(LogicalUnit(0))` | Passed | passed |
| `xenon-fixed-ladder-500-2` | 500 us | `Ok(LogicalUnit(0))` | Passed | passed |
| `xenon-fixed-ladder-500-3` | 500 us | `Ok(LogicalUnit(0))` | Passed | passed |
| `xenon-dec9-probe-1` | none (December 9 code) | `failed Timeout` | not reached | passed |

On this one drive the shortest wait that works is above 0 and at most 100 microseconds, as the probe
measures it. The sitting ran nothing between those two, nothing at 1000, 2000 or 2350 microseconds,
and no Linux ladder.

### Three logs that are not zero-wait results

`xenon-ladder-0-1.log`, `0-2` and `0-3` are **invalid** as runs at 0 microseconds. All three show the
Ultra passing, but the unpatched `b231c0b31d` probe printed its `waited 0 us` line after
`SET_CONFIGURATION` and before `GET_MAX_LUN`. Writing that line to the console takes time, so the
drive got a wait that the setting did not name
([nife#5481](https://github.com/nifeos/nife/issues/5481), which moves the waited line after the
inquiry). They stay here as the evidence for that defect.

## Also observed, not explained

- In `xenon-fixed-ladder-500-2.log` the low speed keyboard came up as full speed, failed
  `ReadControlPacketSize` with `Code(4)`, and the probe skipped it.
- In `xenon-fixed-ladder-500-1b.log` the `budget` self-test failed once, one free frame short
  ([nife#5482](https://github.com/nifeos/nife/issues/5482)).

## BUGS

- The ladder is evidence for `b231c0b31d` and its crate pins, not for later drivers.
- One drive, one controller, three boots per wait.
- The wait milestone 859 (a USB mass-storage driver) should carry is still open.
