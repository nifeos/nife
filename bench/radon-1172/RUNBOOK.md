# radon: milestone 1172's tone out of the 3.5 mm jack, the run sheet

Milestone 1172 (audio on radon: a tone out of the 3.5 mm jack, then I2S), first path. This sheet is
for the person at the board and the lane beside them. It is written before the session; the
session's own folder, `bench/radon-<date>/README-1172.md`, records what happened.

## What runs

The boot is `audio_bench`, a kernel measurement boot (kernel/src/audio_bench.rs). In place of the
hand-over it routes the PWMDAC's two outputs to the jack's pads, starts the EL0 driver
`jh7110_audio_output`, an interface 28 (`moho_abi::audio_output`) server, and plays through it as
its one client. Then it prints a `verdict` line and halts. Neither QEMU machine nife boots models a
PWMDAC or this DMA engine, so this run is the first test of any register store.

The driver programs a DMA engine with no IOMMU in front of it. Under §86 (whether an NVMe driver can
leave the kernel), such a driver runs only with a bench-proof entry for the board and the owner's
`nife.unconfined=<driver>` word. Its first run gets the entry from a bench build (ruled 2026-12-10
UTC): the kernel feature `bench_driver_under_test`, with `NIFE_BENCH_DRIVER_UNDER_TEST` naming the
driver, counts that one driver as bench-proven. No release or distribution image carries such a
kernel. The owner's word is still needed, and nife's boot scripts do not write it, so it is typed
at U-Boot's prompt (step 3). The driver's word is `pulse_width_modulation_audio`.

## What the session needs

- radon booting nife over the network, as for any radon session (`briefs/bench-session.md`).
- Something that records a line input at 48 kHz or more, 16-bit, stereo: a laptop's line-in, a USB
  audio interface or a handheld recorder. A 3.5 mm stereo cable from radon's jack to it.
- No headphones on anyone's ears for the first run. The converter's full scale is not known, and a
  wrong control word can put a loud square wave on the jack.
- The recorder's input gain low, raised only after the first second shows the level.

## Steps

1. Build. From the lane's worktree,
   `NIFE_BENCH_DRIVER_UNDER_TEST=pulse_width_modulation_audio script/board-image --tftp --extra-features bench_driver_under_test,audio_bench`.
   It must print `SEALED`, list the variable on its `features:` line, and exit 0.
2. Ask for the go. Opening the serial port and power-cycling radon's outlet each need the
   maintainer's go, as `briefs/bench-session.md` says. Start the recorder before power-on.
3. Boot with the owner's word. Stop U-Boot's autoboot, run the boot script's commands by hand
   with `nife.unconfined=pulse_width_modulation_audio` added to its `bootargs`, then `booti`. The
   console must show the kernel's bench-build line naming the driver, and the line that nothing
   confines its device. An `audio-bench:` line saying the DMA gate refused the driver means the
   word or the build is wrong; stop there.
4. Read the console while it plays. `audio-bench:` lines give, in order: each pin-mux word
   before and after the routing, the core clock and the DMA and transfer regions, the rate the
   driver opened at with its channels, ring and block sizes and the divider. After that comes one
   line as each segment starts and one before each `WRITE` with the position so far. About half a
   second after
   `START`, a run of `audio-bench: engine` lines gives the engine's source address, link pointer
   and channel enable word every 5 ms, each with the block or descriptor it names, then one
   `write-back seen` line. The expected rate is 48,340 Hz (12.375 MHz over 256); a different number means
   the audio root's divider is not what the record assumed. The 10 seconds are, in order: 1 second
   of zero samples, 4 seconds of a 1 kHz triangle wave at a quarter of full scale on the left half
   of each stereo word only. Then come 4 seconds on the right half only and 1 second on both. The
   boot then
   stops the driver, prints the position line, closes it and prints `audio-bench: verdict`.
   `STOP` drops what the ring still holds, so the last segment is up to one ring (about a third of
   a second) short. A boot with no verdict 30 seconds after `audio-bench: start` gets one from its
   watch thread: `verdict FAILED: no verdict within 30 s`, naming the step it stood at.
5. Stop the recorder and keep the file unedited. Note its SHA-256.

## What to read off the recording

| row | question | how to read it | pass |
|---|---|---|---|
| A1 | does the jack play at all | the waveform | a tone appears |
| A2 | the tone's frequency | a spectrum of seconds 2 to 9 (a triangle: odd harmonics at 3, 5 and 7 kHz are expected) (`sox <file> -n trim 2 7 stat -freq`, or any spectrum view) | 1,000 Hz within 1 percent |
| A3 | which half of a stereo word is left | which recorded channel carries seconds 1 to 5 | either; record which. Bits 15:0 left is the crate's guess |
| A4 | is a zero sample silence | the first second, against the noise with radon powered off | no tone and no hum above the off-board noise. If it hums, `CONTROL_INVERT_MOST_SIGNIFICANT_BIT` does not do what its name says |
| A5 | clicks or gaps | listen at low volume, and look for steps in the waveform | none. A click every 20 ms points at the block boundary and the descriptor revalidation |
| A6 | the counters | the `audio-bench: position` line | played frames about 10 times the rate less up to one ring; silence frames a few blocks at most, since the boot writes ahead of the engine |
| A7 | which register follows the block playing | the `audio-bench: engine` lines: the block each source address names, and the descriptor each link pointer names, sample by sample | the source address's block advances one block per block's time and wraps after the last, which is what the driver counts from (`LoopingChain::block_in_flight`); record whether the link pointer's descriptor equals that block or the one after it |
| A8 | the converter's queue depth | not answered by this run: the driver counts no handshake requests | none; the crate assumes bursts of 16 frames |
| A9 | are the engine's writes seen by the processor | the `audio-bench: write-back seen on N of M descriptors` line | N above 0 while the A7 lines show the engine moving. 0 means the engine's descriptor write-back does not reach the processor's view, the DMA is not coherent on this path, and the driver needs cache maintenance it has no means to do (the crate's BUGS); stop and report |
| A10 | does the boot end | the console's last lines | an `audio-bench: verdict` line within 30 seconds of `audio-bench: start`. `verdict FAILED: no verdict within 30 s` names the step the boot hung at; with the `engine now` line beside it, that is the row's finding |

## After the session

Write `bench/radon-<date>/README-1172.md` with the rows filled, the console log unedited and the
recording's SHA-256. The recording itself stays with the maintainers if it is large. Every row
that fails becomes a `BUGS` entry in `partsfoundry/jh7110_audio_output`'s `src/lib.rs` or a fix in
the same lane. A4 and A3 answer two of the record's open questions in
`0337-the-audio-out-contract/radon-audio-path.md`; the lane that writes the README says so there.

If rows A1, A5 and A6 pass, the run is the driver's bench proof: an ordinary pull request adds
`(Board::VisionFive2, Driver::PulseWidthModulationAudio)` to `BENCH_PROVEN_WITHOUT_AN_IOMMU` in
`kernel/src/unconfined_device.rs` and cites the README and its console log.
