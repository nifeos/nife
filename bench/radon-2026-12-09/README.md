# radon, 2026-12-09 (UTC): the storage bench with an eMMC fitted, and the NVMe read bench

Four cold boots of radon (the VisionFive 2, JH7110), each served over the network from the TFTP
host. radon cannot reboot itself, so each boot is a power cycle. An eMMC module was fitted to the
underside socket before the first boot. Each `rN-*.log` is that boot's console capture.

| run | image | card in slot 1 | log |
|---|---|---|---|
| R1 | `storage_bench`, read-only | yes | `r1-storage-bench-read-only.log` |
| R2 | `storage_bench`, `NIFE_STORAGE_BENCH_WRITE=scratch` | yes | `r2-storage-bench-write.log` |
| R3 | R1's image | no | `r3-storage-bench-no-card.log` |
| R4 | `disk_read_bench`, with a PCI Express node added to the tree | no | `r4-disk-read-bench.log` |

## What was booted

Every image was built from nife `main` at `845bda2f8f458a107dc1920c5c0df06a1ab8aad4` with
`script/board-image --tftp --server <the TFTP host's LAN address> --extra-features <feature>`. That
commit pins each crate at its newest tag:

| crate | pin |
|---|---|
| designware_mobile_storage | `f3cf970a9ca9` (v0.1.0-pre.8) |
| non_volatile_memory_express | `680f433d8c62` (v0.1.0-pre.8) |
| pci_configuration_space | `50485b72c843` |

| run | `nife-vf2.img` SHA-256 (bytes) | served script SHA-256 |
|---|---|---|
| R1, R3 | `e849a725862e9be016e84e23bc66995a0cbcb2ecce489479a419e7532bd18dd4` (3907856) | `c047d9c4b275b44637232717196d1f9833369be3456c859f2fd456a3e3d7e773` |
| R2 | `ea84cb8956f37e05d4437e70d763413169ff2832cc3ffb956e50941964c92f4e` (3924240) | `c047d9c4b275b44637232717196d1f9833369be3456c859f2fd456a3e3d7e773` |
| R4 | `3d61b152d833269b287ececc8ca1220a6c56dacee03e94dfd585c095bde70ec4` (3862608) | `a3664f395d2b11e3b8f646d5536bde64816ee005a79c34a699e195b02110be90` |

All three share `nife-initial-ramdisk.img`,
`0f03ad93f6d35e076366b12576baa9afaf41b27b6b5d3677f73b4f2c566dbaef` (8819712 bytes).

R4's served script is the script in `../radon-2026-12-03/README.md`, byte for byte, except its
`bootargs` line, which carries this build's digests:

```
setenv bootargs nife.progenitor=sha256:4f5db8059dd53490e62230c737c7e5674dc14748063bb0b24b194a2a082ed907 nife.base=sha256:0e43b9638e380fe8b60a3adfc08322071e9720f1f0bc2c6540a57bb6918feb43
```

It edits the RAM copy of the tree,
adding a mainline-shaped `pcie@9c0000000` node; nothing was flashed. It was wrapped as a legacy
U-Boot script image the way `cargo xtask board-script` wraps one, which was checked by re-wrapping
the stock script and getting the build's bytes back.

R1 and R2 booted through the card's own `boot.scr`. With no card in R3 and R4 there is no
`boot.scr`, so the session stopped autoboot at the U-Boot prompt over the serial console and typed
`setenv autoload no`, `dhcp`, `setenv serverip <the TFTP host>`,
`tftpboot 0x84000000 nife-network-boot.scr.uimg` and `source 0x84000000`. Each byte sent is
noted in the log as `[uart.py sent ...]`.

The logs are the raw serial capture with one change: six NUL and SOH bytes of power-on line noise
were removed from each, so the files read as text.

## Results

### The storage bench (R1, R2, R3)

| check | R1 | R2 | R3 |
|---|---|---|---|
| slot 1 (microSD) identification | SDHC, 61067264 blocks, 4-bit at 24750000 Hz | the same | `NoCard(NoResponse { command: 1 })` |
| slot 1 polled read | 10390 KiB/s | 10541 KiB/s | none |
| slot 1 IDMAC read | 10706 KiB/s, first 64 KiB match | 10614 KiB/s, match | none |
| slot 1 scratch write | not built | `Verified(2040, 8, true)` polled and through the IDMAC, restored | none |
| slot 1 EL0 block server | `Served` | `Served` | none |
| slot 1 recovery | `RECOVERED` | `RECOVERED` | `NO-CARD`, skipped |
| slot 1 busy | not built | `WITHIN-DEFAULT` | none |
| slot 0 (eMMC) recovery | `RECOVERED` | `RECOVERED` | `RECOVERED` |
| slot 0 read-only probe | stopped, see below | stopped | stopped |
| CDETECT, slot 1 and slot 0 | `0x0`, `0x0` | `0x0`, `0x0` | `0x0`, `0x0` |
| card clock | 49500000 Hz on both slots, where the tree asks 50000000 Hz | the same | the same |

Each recovery verdict is the same sequence: a 1-card-clock data read timeout injected into CMD18 of
8 blocks from block 0 gives `DataTimeout { command: 18, .. }`, the automatic CMD12 does not answer,
the driver sends one CMD12, CMD13 then reads state 4 (tran), and blocks 0..8 read again match the
read before the injection.

R2's busy step, polled FIFO, eight writes of each kind over sectors 2040..2048, in microseconds to
the first STATUS read with DAT0 released:

| command | after the last word, min/median/max | after DTO | after the automatic CMD12 |
|---|---|---|---|
| CMD24, 1 sector | 1039/1072/3536 | 1037/1070/3533 | none sent |
| CMD25, 8 sectors | 408/410/411 | 405/408/408 | 402/405/406 |

The largest, 3536 us, is 0.35% of the 1000000 us default busy deadline. The sectors were written
back and read back intact.

### The eMMC's read-only probe

On all three boots slot 0's probe ends `read of block 1948285285 failed: OutOfRange`. The card
identified: the recovery step reads blocks 0..8 from it twice and they match. The probe read
sector 0, which ends in `55 aa`, took it for an MBR, and asked for the first partition's start.
That start, 1948285285, is `0x74207965`, the ASCII bytes "ey t": the module's sector 0 holds boot
code text where an MBR keeps its partition entries. The crate refused a block past the card's end,
which is correct. Because the probe returns before printing what it identified, these logs carry no
capacity or bus width for the eMMC.

### CDETECT

CDETECT reads `0x0` on slot 1 with a card in (R1, R2) and with none (R3), and `0x0` on slot 0 with
the eMMC fitted. On radon the register does not follow card presence, so it has no polarity to
read; presence shows only as an answer, or `NoResponse`, to identification. Hot removal was not
tried.

### The NVMe read bench (R4)

| check | R4 |
|---|---|
| tree | `nife: bench tree edited` |
| link | up after 1 read, status `0x00000130` |
| walk | `00:00.0 1556:1111` and `01:00.0 15b7:5009`, `2 function(s) over 2 bus(es)` |
| measured driver | `non_volatile_memory_express sha256 1edff1fa09723700..` matches the kernel's table |
| size | `GET_SIZE_BYTES ... answers 500107862016: agrees` |
| landing | blocks 0..16 read twice over `0xaa` then `0x55`, `sha256 d9946f5cdaa3c7b9..` both times |
| verdict | `READ-AT-RATE`: 168893188 B/s over 256 reads of 65536 B, EL0 driver, nothing written |

The landing digest matches the one in `../radon-2026-12-04/4434-README.md`.

## What these boots do not prove

- One boot of each. A rare failure is still possible.
- R4 is not the ordering run. nife's rings hold 16 entries, so 256 reads go round each ring about
  16 times; the long run on a weakly ordered host needs its own build.
- The eMMC was exercised only by identification, an 8-block read and the injected timeout. The
  storage bench's read-only probe does not reach it while its sector 0 looks like an MBR with an
  impossible partition, and the busy step runs on the microSD slot only.
- The card clock was 49.5 MHz and the transfer clock 24.75 MHz. Nothing ran at 50 MHz.
- DMA is unconfined: no IOMMU translates on this machine.
