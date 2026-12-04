# xenon, 2026-11-28 (UTC): the I219 cabled run

One boot of the `network_bench` kernel on xenon's I219-LM (`8086:15e3`), cabled to a switch, run by
[notes/e1000e/the-i219-cabled-run.md](https://github.com/nifeos/record/blob/main/notes/e1000e/the-i219-cabled-run.md).
It is the boot that `e1000e_service::PCH_PROVEN_ON_SILICON` cites.

| item | value |
|---|---|
| nife commit | `4c86f224b39e1c36225aa04e8715b602ba2b49a0` |
| image SHA-256 | `812730dbe71d3569e5dcc7a24f40caa4c24060ebb2adbacfa27744775da16619` |
| booted | about 03:44 UTC |
| log | `i219-cabled-run.log`, SHA-256 `c9e0b784faa726f31ff0a3c0cee269efc415a57e6665ac9becdc68ca6be8935c` |
| verdict | `LEASED-AND-MEASURED`, 104857600 bytes in 22.200 s = 37.785 Mbit/s |

The log is the serial console as captured, with no line changed or removed. It keeps the NIC's MAC
address and the private LAN addresses it printed. Unit-specific details of the bench are kept
off-tree by the maintainers.

The peer, `192.168.8.155:9494`, was the peer host's Wi-Fi interface, so the stream crossed a
router and a radio hop before it reached xenon's cable. The rate is that path's and says nothing
about the I219's ceiling. What the run proves is the PCH path itself: link up at 1000 Mbit/s full
duplex, a lease, and a transfer with 0 CRC errors and 0 missed frames.

## The receive trace run

A boot of the same NIC and cabling with the receive trace that
`crates/network_stack/src/receive_trace.rs` keeps, to find where the received stream's time goes.
The image was built locally from two pull requests' heads merged together. That merge commit is
not on any branch.

| item | value |
|---|---|
| nife commits | `eac7e71692906e60829ee3abbf937c777001cbe1` (#4167) merged with `3fc302d36d076581b6ff89f7e0fe8c266ef491a8` (#4168) |
| image SHA-256 | begins `bf0fc0a7`; the rest was not recorded |
| booted | about 18:00 UTC |
| log | `receive-trace-run.log`, SHA-256 `f9b9190985a5de2f6fbd39fb1492c6753895d00be4f4271b37c68726358f24f7` |
| verdict | `LEASED-AND-MEASURED`, 104857600 bytes in 23.167 s = 36.208 Mbit/s |

The log starts with the last two lines of an earlier boot; the measured boot starts at line 3. It
is otherwise as captured, with the same addresses kept.

Its peer was the same Wi-Fi address as the cabled run's, so its rate is not the I219's ceiling
either. A capture on the peer's wired adapter during a later run on that address saw no packets,
which confirms the path. The receive-side figures below hold whatever the path: they time the
stack against frames as they arrived.

What it shows:

- Nearly all of the 23.1 s is about 16,000 pauses of 128 us to 8 ms, about 1.4 ms on average,
  each between bursts of about 4.5 segments that arrive 8 to 15 us apart, which is wire speed.
- Each pause starts at an acknowledgment the stack has just sent (`ack->data`), while the
  window it advertised still had 8 KiB or more of room (`room`).
- The stack is not where the time goes: no timed sleep, all but 447 of 38 million yields under
  2 us, about 2 us of poll work per frame, and RDTR and RADV at 0.

So something past this machine's stack held each burst until about 1.4 ms after the
acknowledgment left it. The wired run below, with the same trace, has no such pauses, so they
belonged to the Wi-Fi path.

## The wired run

The same NIC and cabling with the receive trace, against the peer host's wired gigabit adapter
(a USB one) on the same switch, with a capture on that adapter during the transfer.
The image was built locally from a merge of two public commits, `7163c25ea06389b7631f57284b123c9a196dd369`.
That merge commit was never pushed.

| item | value |
|---|---|
| nife commits | `eac7e71692906e60829ee3abbf937c777001cbe1` merged with `3fc302d36d076581b6ff89f7e0fe8c266ef491a8` (#4168's head), both on main |
| build | `cargo xtask network-bench --stage-only --peer 192.168.8.206:9494` from a clean tree |
| image SHA-256 | `BOOTX64.EFI`, `e8ebb8d9dc7f7798936d56be387b281a798aa52127cdb3a375dd08584d4dc059` |
| transfer | about 21:20 UTC |
| log | `wired-run.log`, SHA-256 `b5550073aa369d124fbea2af6efebe6bc5ce9b398fc840ac6307d3febe70ac23` |
| peer capture | 10,761,804 bytes, SHA-256 `d466f10f7293e10fed732400aa7ccd7b01cac65fb088d49c2f8445bed72a644b`, not in the tree |
| capture summary | `wired-run-peer-capture.txt`, SHA-256 `6ab82ac490a063576ae4cf911a45831666b75bc477ccc8b413f532f1869ef701` |
| verdict | `LEASED-AND-MEASURED`, 104857600 bytes in 1.574 s = 532.621 Mbit/s |

The log is as captured, with the same addresses kept. The capture is 107,580 packets at snaplen
96, too large a binary for the tree, so `wired-run-peer-capture.txt` reduces it to the figures
below and records its hash. Its timestamps are the peer's.

The rate is bound by xenon's receive window against the round trip. Neither end is slow:

- The window is full whenever the peer stops. xenon advertises 16384 bytes, unscaled, and in
  10,955 of 11,451 pauses the peer had sent all but 324 bytes of it, less than one segment.
- The peer sends within 6 us (p50; p99 23 us) of an acknowledgment reaching it, in full
  1460-byte segments. It is not pacing itself.
- xenon acknowledges every second segment, and `to reply` is 15 us or less at p50. Poll work is
  3 us or less per frame at p50, there is no timed sleep, and the gaps between segments sit at
  wire pace (8 to 15 us) or at the 32 to 127 us wait for the next window.
- The round trip at the peer is 243 us at p50 (min 104 us). 16384 bytes per 243 us is about
  539 Mbit/s, which is the measured 532.6.

Most of that round trip lies outside xenon. xenon sends one acknowledgment per two segments, and
two segments take about 25 us on the wire, but the acknowledgments reach the peer's capture in
clumps: 2.7 on average within 2 us of each other, one clump every 119 us on average (129 us at
p50). That is what a USB adapter handing up received frames in batches looks like. A clump of 2.7
frees about 5.5 segments, and 5.5 segments of 1460 bytes every 119 us is 533 Mbit/s.

A larger receive window is the lever on xenon's side. 1 Gbit/s over a 243 us round trip is about
30 KB in flight, nearly twice the 16 KiB that `TCP_RECEIVE_BUF` gives with no window scaling.

## The interrupt probe run

The same NIC, cabling and peer as the wired run, booted with the interrupt probe that milestone
1181 (the `e1000e` driver waits on a receive interrupt instead of polling) uses to choose how the
driver clears the cause register. The probe routes the NIC by plain MSI and unmasks the receive
causes; `net_stack` still polls, so the interrupt carries no data.

| item | value |
|---|---|
| nife commit | `02f3e35a5e4604d63698b894b6b6d382a3f6c814` |
| build | `cargo xtask network-bench --interrupt-probe --stage-only --peer 192.168.8.206:9494` from a clean tree |
| image SHA-256 | `BOOTX64.EFI`, `c03927f567f6ffd33f79444acf44319cc4e448756fa4fb3d32e930a95f9ac7cb` |
| booted | about 22:55 UTC |
| log | `interrupt-probe-run.log`, SHA-256 `efadc958b2c1c579af5e205e22ae65ee95998fe2b7b7ecd339c9518565f200d3` |
| verdict | `LEASED-AND-MEASURED`, 104857600 bytes in 1.559 s = 537.751 Mbit/s |

The log is as captured, with the same addresses kept.

The three answers:

- **The NIC holds back the next message until the cause register (ICR) is read: yes.** With
  nothing reading ICR, the NIC sent 1 message for the 4689 frames received before the lease, and
  16 RXT0 writes to the cause-set register (ICS) drew 0 more. With the handler reading ICR on
  every message, the transfer drew 56989 messages for 67153 frames.
- **One ICR read clears every cause, link change included: yes.** The first read returned
  `0x80040097`, the link change from link-up among them, and the second `0x00000000`. After
  writing `0xdf` to ICS, the reads were `0x800000df` then `0x00000000`.
- **The function offers MSI only.** Its capability list is MSI, PCI Express and PCI Advanced
  Features; it has no MSI-X capability.

The control in the probe (16 ICS writes with ICR read on every message) drew 752 messages, not
16 or fewer. That count is frames, not ICS writes. The peer starts sending the moment xenon has
a lease, so the transfer was already running at about 45 frames per millisecond through the
control's 16 ms window, and 16 x 45 is about 720. The unread step ran in the same traffic and
drew 0, which makes it the stronger test of holding back. What this run does not show is whether
an ICS write by itself raises a message on this NIC.

## The interrupt run

The same NIC, cabling and peer as the wired run, booted with the driver of milestone 1181 (the
`e1000e` driver waits on a receive interrupt instead of polling). The peer held the connection
open for 20 s after its last byte, so the trace's idle window ran on an open connection. The boot
was on 2026-11-29 (UTC).

| item | value |
|---|---|
| nife commit | `ccf521b248c00419f144aee9c4e1a14f589a09c2` (#4184's head) |
| crate | `partsfoundry/e1000e@f3c619f792fd2abd71c2271e3606376cdcc4b84a` |
| build | `cargo xtask network-bench --stage-only --peer 192.168.8.206:9494` from a clean tree |
| peer | `while true; do { head -c 104857600 /dev/zero; sleep 20; } \| nc -l 9494; done` |
| image SHA-256 | `BOOTX64.EFI`, `f02c0485fc45f4d64eb68ded0c51865eae8b1f4b0e432e9e8b8095d66c17ff4c` |
| capture started | 01:51 UTC |
| log | `interrupt-run.log`, SHA-256 `74fe4a477f2ea7b7922256dca044d223e50b488a960d1881681b46487d891b03` |
| verdict | `LEASED-AND-MEASURED`, 104857600 bytes in 2.431 s = 344.978 Mbit/s |

The log is as captured, with the same addresses kept.

Each line the boot was expected to print, against what it printed:

| expected | printed | holds |
|---|---|---|
| `transfer` at 532.6 Mbit/s or more | 344.978 Mbit/s | no |
| `yield : none` and `sleep : none` | both `none` | yes |
| an `interrupt` spread with a nonzero count | `n 30411` | yes |
| `frames ... 0 missed` after the transfer | 71862 received, 0 CRC errors, 0 missed | yes |
| `timing` with a nonzero ITR and `IMS 0xd0` | `ITR 0xc3 IMS 0xd0`, RDTR and RADV 0 | yes |
| `idle` header with `the peer still connected` | pending 9.999 s, 4 frames, the peer still connected | yes |
| `idle yield: none` and `idle sleep: none` | both `none` | yes |
| `idle woken` timer wakes no more than `idle asked`'s count | 5 by the interrupt, 0 by smoltcp's timer; `idle asked: none` | yes |
| `verdict LEASED-AND-MEASURED` | the same | yes |

The idle window is quiet. Five waits ended in it, all by the interrupt, against 4 frames. No
timer woke `net_stack`, because smoltcp asked for none.

The transfer is 35% slower than the wired run's polled 532.621 Mbit/s, at the same 16 KiB window:

- Each wake takes about 2.4 frames (`per poll` mean 2, against 1 polled). That is 71844 data
  segments over 30411 interrupt waits.
- 20600 of those waits last 32 to 63 us. ITR's 195 units of 256 ns hold an interrupt until 49.9 us
  after the one before, so a frame that lands inside that gap waits for it.
- The stack acknowledges about every 3.8 segments (18756 acknowledgments), against every 2 polled.
  Each acknowledgment also advertises less: a mean of 11783 bytes, against 14889.
- The window over the round trip gives the rate. 11783 bytes at 344.978 Mbit/s is 273 us, and
  14889 bytes at 532.621 Mbit/s is 224 us. The 49.6 us between them is ITR's gap.

The last item is a consistency check, not a measurement: the mean advertised window is a mean per
acknowledgment, not over time. The trace does not time the path from the interrupt to the wake.

## The 100 and 10 Mbit/s runs

Two boots of the same NIC and cabling, against the same wired peer, run by the cabled-run runbook
for milestone 1182 (a second I219 configuration runs on silicon). Each image advertises only the
speed under test, at both duplexes, with autonegotiation on; nothing is forced.

| item | 100 Mbit/s | 10 Mbit/s |
|---|---|---|
| nife commit | `088e6aaa2fe19144dd469510a1dd61799526b58e` (#4185's head) | the same |
| crate | `partsfoundry/e1000e@f3c619f792fd2abd71c2271e3606376cdcc4b84a` | the same |
| build, from a clean tree | `cargo xtask network-bench --stage-only --peer 192.168.8.206:9494 --speed 100` | the same with `--speed 10` |
| image SHA-256 | `f79ffd5828c57519e677a957ba69e3a4d907ac613906ff43ef73605290ceb26c` | `c13a6e1aac6004043cd3459998a50e8121b656bd693a7b12a5026c2f0886e49d` |
| capture started | 22:46 UTC | 22:51 UTC |
| log | `i219-100-megabit-run.log` | `i219-10-megabit-run.log` |
| log SHA-256 | `0b72a390ab339d8fc4546cd5d854083a68b724be41183c927ec975e06e431bec` | `84a44343f25bb0cf76b295919c1992c2fb12c03904f3214bf00b920e4f9e5b90` |
| link check | `Up { speed: HundredMegabitsPerSecond, is_full_duplex: true }` | `Up { speed: TenMegabitsPerSecond, is_full_duplex: true }` |
| frames after the transfer | 71843 received, 35836 transmitted, 0 CRC errors, 0 missed | 71863 received, 35932 transmitted, 0 CRC errors, 0 missed |
| verdict | `LEASED-AND-MEASURED`, 104857600 bytes in 8.832 s = 94.971 Mbit/s | `LEASED-AND-MEASURED`, 104857600 bytes in 88.380 s = 9.491 Mbit/s |

The logs are as captured, with the same addresses kept. Each shows its `autoneg` line, the link
check at the speed it advertised, full duplex, a lease and the transfer.

Both rates are the line's. A 1460-byte segment costs 1538 bytes of wire time with its headers,
preamble and gap, so TCP carries at most about 94.9 Mbit/s of a 100 Mbit/s line and 9.49 of a 10.
The switch links at 10 Mbit/s and negotiates full duplex there.

## The QEMU rehearsal with a 65,535-byte window

Milestone 1183 (a receive window that does not cap TCP below the link rate) raises
`TCP_RECEIVE_BUF` to 65,535 bytes and both drivers' receive rings to 64 entries. This is
`helpers/qemu-bounded.sh 900 cargo xtask network-bench` on that tree, against QEMU's `e1000e` and
helpers/network-bench-peer, which the cabled-run runbook runs before any boot on xenon.

| item | value |
|---|---|
| nife commit | `0c0c721ab48a6d5fa79643534f11555159c4e161`, a clean tree |
| emulator | QEMU 11.1.3, `-device e1000e` behind `-device intel-iommu` |
| log | `qemu-rehearsal-1183.log`, SHA-256 `f41c1165cd5d2ee4f75cb1f2812585e1a9484e88f58f44c2061d5ac6889b9f96` |
| verdict | `LEASED-AND-MEASURED`, 8388608 bytes in 0.219 s = 306.016 Mbit/s |

The `advertised` line reaches 65535 bytes, so the window leaves the stack at its new size. The log
does not show the SYN's window scale; the peer capture on xenon's wired run records it. The rate
is QEMU's and says nothing about the I219, since the emulator's user-mode network decides it. Most
acknowledgments advertise 4096 to 8191 bytes, because the client drains 4 KiB per call and the
stack acknowledges as it drains. The wired run on xenon is what the milestone's numbers are judged
by.

## The wired run with a 65,535-byte window

The wired run's NIC, cabling, peer and capture, booted from milestone 1183's tree. The transfer ran
on 2026-11-29 (UTC), a few hours after the runs above, and sits beside them for the comparison.

The two wired runs differ in more than the window. They booted different nife commits (`eac7e716`
merged with #4168's head, against `3da66f01`) and different initial ramdisks, 130 programs in
7,050,240 bytes against 140 in 12,412,416, because the packer at both commits packed some programs
only when an earlier build had left them in `target` (#4527 made every archive a declared list).
The archive does not account for the rate: the receive path never reads those entries, 941.6
Mbit/s is 99.2% of what TCP carries on a gigabit line, and 532.6 Mbit/s is 98.7% of the 539.4
Mbit/s that a 16384-byte window allows over the 243 us round trip.

| item | value |
|---|---|
| nife commit | `3da66f012c2df56fd2259ab5b55cec5cbf1b41a2` |
| crate | `partsfoundry/e1000e@f2a8969881374e682d25bb221f3b4e53665ae1d2`, 64 receive descriptors |
| build | `cargo xtask network-bench --stage-only --peer 192.168.8.206:9494` from a clean tree |
| image SHA-256 | `BOOTX64.EFI`, `dcd669643254821bbb55a8c7b77c620c4689d8fe8bc29cef594a05476eda80da` |
| transfer | about 01:32 UTC |
| log | `wired-run-1183.log`, SHA-256 `7c58a81db416c503968f6582a773f3a2bd63199c7d55c2164adec678f19ce9f3` |
| peer capture | 10,749,340 bytes, SHA-256 `71d66754336c1c1189bf6942f421298adaf4b8ce418f85330fd6c9a42b153ad1`, not in the tree |
| capture summary | `wired-run-1183-peer-capture.txt`, SHA-256 `ac1c792d54f3c47340d7a0955954091308ce63094f20e445617dfeedc1e0dc5a` |
| link check | `Up { speed: OneGigabitPerSecond, is_full_duplex: true }` |
| frames after the transfer | 71841 received, 35594 transmitted, 0 CRC errors, 0 missed |
| verdict | `LEASED-AND-MEASURED`, 104857600 bytes in 0.890 s = 941.639 Mbit/s |

The log is as captured, with the same addresses kept. 941.6 Mbit/s is 1.77 times the 532.6 above,
and 99.2% of the 949.3 Mbit/s that TCP can carry on a gigabit line, where each 1460-byte segment
costs 1538 bytes of wire time.

The line is the bound now, and the window is not:

- xenon's SYN offers 65535 bytes at window scale 0, so no peer has to honor scaling.
- That window over the peer's p50 round trip, 65535 bytes per 490 us, allows about 1070 Mbit/s,
  more than the line carries.
- The peer still stops with less than one segment of room in 6,480 of 7,016 pauses. That is what a
  window larger than the line needs looks like: the extra bytes queue on the way to xenon. The
  round trip grew from 243 us at p50 to 490 us, which is the time to drain that queue at line rate.
- The window is filled by bytes in flight, not by bytes xenon has not read. xenon's own `room`
  averages 61,762 of 65,535 bytes, and its `advertised` p50 is the full 65535.
- xenon keeps the line's pace: segments arrive 8 to 15 us apart (`gap`), `to reply` is 15 us or
  less at p99, and the peer sends within 6 us (p50) of an acknowledgment reaching it.

## The interrupt run with a 65,535-byte window

Run on xenon on 2026-11-29 (UTC): the interrupt run's driver on milestone 1183's tree, with the same
NIC, cabling and holding peer. It is the boot exit criteria 2, 4, 5 and 6 of milestone 1181 read.

| item | value |
|---|---|
| nife commit | `10c0b8462601176a84eda9aba76ddb64f15f6760` (#4184's head, main merged) |
| crate | `partsfoundry/e1000e@f2a8969881374e682d25bb221f3b4e53665ae1d2`, 64 receive descriptors |
| build | `cargo xtask network-bench --stage-only --peer 192.168.8.206:9494` from a clean tree |
| image SHA-256 | `BOOTX64.EFI`, `d4f72e52c8d74e3ec7aa26a2110199fc419932bb4a299a53a4384ffb0e4a32f7` |
| capture started | 03:17 UTC |
| log | `interrupt-run-1183.log`, SHA-256 `4c8e1ddb7add4426bd0b98373462ef66e5b27042bc0ec61c1d4f2c666c262f5c` |
| link check | `Up { speed: OneGigabitPerSecond, is_full_duplex: true }` |
| frames after the transfer | 72000 received, 16507 transmitted, 0 CRC errors, 0 missed |
| verdict | `LEASED-AND-MEASURED`, 104857600 bytes in 0.946 s = 885.961 Mbit/s |

The log is as captured, with the same addresses kept. Two builds of one tree differ in 2 bytes,
so the image is identified by its hash, not by rebuilding it.

```text
network-bench: transfer  : 104857600 bytes in 0.946 s = 885.961 Mbit/s
network-bench: yield     : none
network-bench: sleep     : none
network-bench: interrupt : n 16510, mean 40, p50 <= 63, p90 <= 63, p99 <= 63, max 46127 us
network-bench: per poll  : n 25896, mean 2, p50 <= 3, p90 <= 7, p99 <= 7, max 43 frames
network-bench: advertised: n 16499, mean 59983, p50 <= 65535, p90 <= 65535, p99 <= 65535, max 65535 bytes
network-bench: room      : n 71978, mean 56004, p50 <= 65535, p90 <= 65535, p99 <= 65535, max 63487 bytes
network-bench: idle      : the 10 s after the last data segment: a receive pending for 9.999 s, 7 frames, the peer still connected
network-bench: idle yield: none
network-bench: idle sleep: none
network-bench: idle woken: 7 by the interrupt, 0 by smoltcp's timer, 0 by the request's bound; 1 still waiting at its end
network-bench: idle asked: none
network-bench: frames    : after the transfer, received 72000 good, 0 CRC errors, 0 missed
network-bench: timing    : after the transfer, RCTL 0x04008002 RDTR 0x0 RADV 0x0 RXDCTL 0x00010000 ITR 0xc3 IMS 0xd0
```

The `interrupt`, `per poll`, `advertised`, `room` and `frames` lines are shortened here to their
figures; the log has them whole.

Against the two polled rates:

| bar | rate | interrupt run |
|---|---|---|
| criterion 4: the polled rate at 16 KiB, 2026-11-28 | 532.621 Mbit/s | 166.3% of it |
| the polled rate at 65,535 bytes, above | 941.639 Mbit/s | 94.1% of it, 56 ms longer |

Where the 56 ms goes:

- **One wait of 46.1 ms.** It is the `max` of `interrupt`, `gap`, `to frame` and `ack->data`
  alike. Neither polled wired run has a gap over 302 us. The 16 KiB interrupt run above has one
  such wait too, of 34.0 ms.
- **The ring was full when it ended.** `per poll` peaks at 43 frames, nearly the 45 segments a
  65,535-byte window holds. So the frames had arrived and sat unread; the peer had not paused.
- **Without that wait** the transfer would take about 0.900 s, about 932 Mbit/s or 99.0% of the
  polled rate. That is arithmetic on one wait, not a measurement.
- **ITR's gap costs latency, not rate, at this window.** 15978 of the 16510 waits last 32 to 63 us,
  and each takes about 4.4 frames. Yet `room` averages 56,004 bytes, so the peer is rarely out of
  window.
- **The acknowledgment arrives before the read, as predicted.** `advertised` averages 59,983 bytes,
  5,552 short of 65,535, or about 3.8 segments. The polled run's shortfall is about 1 segment.
  The window is still about 26 KB above what 1 Gbit/s needs in flight.

The trace does not record what ended the 46.1 ms wait, so its cause is open.
