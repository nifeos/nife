# radon, 2026-12-04 (UTC): the inbound window's size (#4434) and one device per link

Three cold boots of radon (the VisionFive 2, JH7110) from one image, served over the network.
Nothing was flashed: the served script edits only the RAM copy of the device tree, and the kernel
sends the SSD only read and size requests. All three passed. The console capture of all three is
`4434-pcie-cold-boots.log`.

The run covers two changes: nife#4434 (the inbound window's size field is replaced instead of ORed
into) and partsfoundry/pci_configuration_space#11 (a walk reads device 0 alone behind a PCI Express
downstream port).

## What was booted

| item | value |
|---|---|
| nife commit | `b8c57e785b2ed5c8bfc381a7dd01fb495bc6d31c`, a throwaway bench commit, never pushed |
| its parents | `main` at `af95588a4d`, merged with #4434's head `aade6390bc`, then #4312's head `3578e04f50` |
| pci_configuration_space | pinned at `828275cfbe` (#11's head at the time) in place of `4871a75b7a`, #11's parent |
| build | `script/board-image --tftp --server 192.168.8.206 --extra-features disk_read_bench` |
| `nife-vf2.img` SHA-256 | `e993c63ad6c0615011723083735b09fea8056b5658417f1ccfca2f7b28edcf34` (3850352 bytes) |
| `nife-initial-ramdisk.img` SHA-256 | `bb05c92e087c09dbd9b5312155729abcd059aebc492350c6121dad59ca4b0d51` (6853632 bytes) |
| `nife-network-boot.scr.uimg` SHA-256 | `891024438b1b34e34d4bc6852572c07cd399e1ca0c07fe017e409e5588cd9fdb` (1692 bytes) |
| `kernel.elf` SHA-256 | `3bbe7fd3e074bf9b660f5a35685ea42f5a698c540baa20b4509dfc916b6ee0c6` |

The bench commit on top of the two merges moves the pci_configuration_space pin and adds prints. It
adds no register write. Its additions are reads: inbound words 0x600 and 0x604 before and after the
driver's own writes, and the root port's PCI Express capability from configuration space. After the
timed reads it also issues further NVMe reads, to digest the first 16 MiB and to look for a GPT at
the drive's start and end. None of this is on any branch.

## Results

The same on all three boots:

| check | boot 1, 2, 3 |
|---|---|
| payload | `nife: payload came from net`, `nife: bench tree edited` |
| inbound 0x600 | `0x0000003b -> 0x0000004b`; 0x604 `0x00000000 -> 0x00000000` |
| root port | `0x11111556`, PCI Express capability at `0x80`, head `0x0142e010`, version 2, port type 4, ARI forwarding off |
| walk | `00:00.0 1556:1111` and one `01:00.0 15b7:5009`, `2 function(s) over 2 bus(es)` |
| size | `GET_SIZE_BYTES ... answers 500107862016: agrees` |
| landing | blocks 0..16 read twice, `sha256 d9946f5cdaa3c7b9.. both times` |
| DMA buffer | `0x420f9000` |
| SHA-256, bytes 0..65536 | `d9946f5cdaa3c7b92a85d2bfbd47937b58232760e4bdba2e005cc89b3fd09761` |
| SHA-256, bytes 0..16777216 | `78f890f5c6ef1885c6a7968273f34d1c4868ee983be0bb55d49bc59d18eb238d` |
| GPT | primary: no signature (MBR signature present); backup: no signature |
| rate (MB/s) | 167.7, 168.4, 167.3 |

No boot printed a panic, a trap or a refusal. Each ends `disk-read-bench: done, halting.`

The 0x600 word reads `0x3b` before the write on each boot, so each began from a cold entry. It reads
`0x4b` after, the fix's value (2^38), where the old OR gave `0x7b`. The DMA buffer is above 1 GiB,
and `0x3b`'s size field (order 29, 2^30) covers only the first 1 GiB, so the landing also shows the
new size took effect.

For #11: the root port is type 4 with ARI forwarding off, which is the case #11's rule acts on, and
the walk found one function on bus 1. The code before #11 found 33 functions, `01:00.0` through
`01:1f.0`.

## What three boots do not prove

- Zero misses in three only rules out a miss rate above about 63% at 95% confidence. A rare
  failure is still possible.
- The drive's data is unproven by any independent read. The digests repeat across boots, and the
  64 KiB one starts with the 16 hex digits of the landing digest in `../radon-2026-12-03/`, but
  nothing has compared them with a second reader of the same drive. The drive has no GPT, so its partition tables offer no CRC-32 check either; the
  known-content comparison stays open.
- The range above 2^38, and whether any of it aliases onto memory, was not measured.

## pci_configuration_space#11 as merged

This run booted #11 at `828275cfbe`. #11 merged as `8f9385772b`, with head `ae535614ac`. In
`828275cfbe..ae535614ac`, `src/` changes only doc comments: the port rule's documentation moves
from `walk` to `Walk`, "Alternative Routing-ID Interpretation" is written out in place of "(ARI)",
and one test's doc comment changes to match. No code or test body changes, and `Cargo.toml` is
untouched. The rest of the range is `README.md`, `CHANGELOG.md`, and the crate's CI workflows,
which arrive from main's merge of #12 (the crate-workflows pin moved to v14).
