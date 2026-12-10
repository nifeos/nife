# radon: milestone 1172's tone out of the 3.5 mm jack, the run sheet

Milestone 1172 (audio on radon: a tone out of the 3.5 mm jack, then I2S), first path. This sheet is
for the person at the board and the lane beside them. It is written before the session; the
session's own folder, `bench/radon-<date>/README-1172.md`, records what happened.

## What is not ready yet

The sheet's steps 1 and 4 need two programs that are not in the tree: the PWMDAC driver, an EL0
server of interface 28 (`moho_abi::audio_output`), and the tone client. Both wait for nife's
`moho_abi` pin to reach the commit that added interface 28 (`nifeos/moho_abi@bd9cbc2d72e4`). What
is in the tree is their pure logic, `crates/jh7110_audio_output`, tested on the host. Neither QEMU
machine nife boots models a PWMDAC or this DMA engine, so this board run is the first test of any
register store.

The driver programs a DMA engine with no IOMMU in front of it. Under §86 (whether an NVMe driver can
leave the kernel), such a driver runs only with a bench-proof entry for the board and the owner's
`nife.unconfined=<driver>` word. Its first run gets the entry from a bench build (ruled 2026-12-10
UTC): the kernel feature `bench_driver_under_test`, with `NIFE_BENCH_DRIVER_UNDER_TEST` naming the
driver, counts that one driver as bench-proven. No release or distribution image carries such a
kernel. The owner's word is still needed, and nife's boot scripts do not write it, so it is typed
at U-Boot's prompt (step 3). The driver's word is its entry in `Driver`, added with the driver;
`<audio driver word>` stands for it below.

## What the session needs

- radon booting nife over the network, as for any radon session (`briefs/bench-session.md`).
- Something that records a line input at 48 kHz or more, 16-bit, stereo: a laptop's line-in, a USB
  audio interface or a handheld recorder. A 3.5 mm stereo cable from radon's jack to it.
- No headphones on anyone's ears for the first run. The converter's full scale is not known, and a
  wrong control word can put a loud square wave on the jack.
- The recorder's input gain low, raised only after the first second shows the level.

## Steps

1. **Build.** From the lane's worktree,
   `NIFE_BENCH_DRIVER_UNDER_TEST=<audio driver word> script/board-image --tftp --extra-features bench_driver_under_test`.
   It must print `SEALED`, list the variable on its `features:` line, and exit 0.
2. **Ask for the go.** Opening the serial port and power-cycling radon's outlet each need the
   maintainer's go, as `briefs/bench-session.md` says. Start the recorder before power-on.
3. **Boot to the prompt, with the owner's word.** Stop U-Boot's autoboot, run the boot script's
   commands by hand with `nife.unconfined=<audio driver word>` added to its `bootargs`, then
   `booti`. The console must show the kernel's bench-build line naming the driver, and the driver's
   line that nothing confines its device. A refusal line instead means the word or the build is
   wrong; stop there. Then read from the console: the driver's line giving the clock dividers it
   read (the audio root's and the converter core's), the core rate, the divider it chose and the
   sample rate it reports. The expected rate is 48,340 Hz (12.375 MHz over 256); a different number
   means the audio root's divider is not what the record assumed.
4. **Play the tone.** At the prompt, run the tone client. Its 10 seconds are, in order: 1 second of
   zero samples, 4 seconds of a 1 kHz sine on the left half of each stereo word only, 4 seconds on
   the right half only, 1 second on both. The client prints `POSITION` after it stops.
5. **Stop the recorder** and keep the file unedited. Note its SHA-256.

## What to read off the recording

| row | question | how to read it | pass |
|---|---|---|---|
| A1 | does the jack play at all | the waveform | a tone appears |
| A2 | the tone's frequency | a spectrum of seconds 2 to 9 (`sox <file> -n trim 2 7 stat -freq`, or any spectrum view) | 1,000 Hz within 1 percent |
| A3 | which half of a stereo word is left | which recorded channel carries seconds 1 to 5 | either; record which. Bits 15:0 left is the crate's guess |
| A4 | is a zero sample silence | the first second, against the noise with radon powered off | no tone and no hum above the off-board noise. If it hums, `CONTROL_INVERT_MOST_SIGNIFICANT_BIT` does not do what its name says |
| A5 | clicks or gaps | listen at low volume, and look for steps in the waveform | none. A click every 20 ms points at the block boundary and the descriptor revalidation |
| A6 | the counters | the client's `POSITION` line | played frames 9 times the rate (the 9 seconds of tone), give or take a block; silence frames about one rate's worth plus the blocks after the client's last write |
| A7 | the link pointer | the driver's log of the channel's link pointer at each block interrupt | each value is a descriptor address of the chain; the crate's `LoopingChain::block_at` assumes it names the next descriptor |
| A8 | the converter's queue depth | the driver's count of handshake requests per block, if the engine exposes it | record what is seen; the crate assumes bursts of 16 frames |

## After the session

Write `bench/radon-<date>/README-1172.md` with the rows filled, the console log unedited and the
recording's SHA-256. The recording itself stays with the maintainers if it is large. Every row
that fails becomes a `BUGS` entry in `crates/jh7110_audio_output/src/lib.rs` or a fix in the same
lane. A4 and A3 answer two of the record's open questions in
`0337-the-audio-out-contract/radon-audio-path.md`; the lane that writes the README says so there.

If rows A1, A5 and A6 pass, the run is the driver's bench proof: an ordinary pull request adds
`(Board::VisionFive2, <audio driver>)` to `BENCH_PROVEN_WITHOUT_AN_IOMMU` in
`kernel/src/unconfined_device.rs` and cites the README and its console log.
