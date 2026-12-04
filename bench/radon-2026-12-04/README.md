# radon, 2026-12-04 (UTC): the device tree in gigapage 3 (#4446)

Two network boots of radon (the VisionFive 2, JH7110) with one image. They differ only in where the
served boot script moves the device tree before `booti`. Both passed.

| item | value |
|---|---|
| nife commit | `8f9162c801aa61dfa4efd29898636941a4e5ad21` (#4446's head, `main` at `0dd3e48b64` merged in), a clean detached checkout |
| build | `script/board-image --tftp --server <the TFTP host's LAN address>` (features `board`) |
| `nife-vf2.img` SHA-256 | `b3702eeb2c9503b1e2a94a3b798a825e9d1d8d17e5f7090c462c3daf83756e8e` (4022532 bytes) |
| `nife-initial-ramdisk.img` SHA-256 | `b1ab714094ae97afd0aa25ef1396fdf70b640e47ecec529700ca130468b8a505` (7100416 bytes) |
| boot 1 | `4446-boot-1.log`, tree at `0x86000000` |
| boot 2 | `4446-boot-2.log`, tree at `0xd0000000` |

The archive holds 132 programs. A fresh checkout built it before nife#4527, and a fresh checkout packs
no program that only a test run builds, so `redoxfs_server` and `mkfs` are among those absent.

## What each boot tests

- Boot 1 is a regression check. `0x86000000` is in gigapage 2, which the boot table already maps, so
  the new code finds that leaf and writes nothing.
- Boot 2 exercises the change. `0xd0000000` is in gigapage 3 (root slot 259), which only the new leaf
  maps.

## The served script

Each boot ran the stock network script plus read-only prints before `booti`. Boot 2's lines after
the archive loads:

```
bdinfo
printenv fdt_high
fdt addr ${fdtcontroladdr}
if fdt move ${fdtcontroladdr} 0xd0000000; then
fdt addr 0xd0000000
fdt print /reserved-memory
echo nife: 4446 boot2 tree at 0xd0000000
booti ${kernel_addr_r} 0x90000000:${nife_archive_size} 0xd0000000
fi
```

Boot 1's script is the same with `0x86000000` in the three tree addresses.

## The gate before boot 2

Boot 2 ran only if boot 1's `bdinfo` put nothing U-Boot owns in `0xcf000000..0xd1000000` and no
`/reserved-memory` child overlapped `0xd0000000..0xd0200000`. Boot 1 measured:

- `relocaddr = 0x00000000fff45000`, `fdt_blob = 0x00000000fffc5dd0`;
- one lmb reserved range, `0x40000000-0x4007ffff`;
- `fdt_high=0xffffffffffffffff`;
- `/reserved-memory` has one child, `opensbi` at `0x40000000`, size `0x80000`.

All are outside both windows. This board's U-Boot (StarFive's 2021.10 fork) relocates itself below
4 GiB, not to the top of its 8 GiB of DRAM; no earlier bench log printed this. Boot 2's `bdinfo`
prints the same values.

## Result

Both boots print `nife: payload came from net` and `Using Device Tree in place at` the address their
script moved it to. The kernel then prints `device tree : 0x0000000086000000` (boot 1) or
`device tree : 0x00000000d0000000` (boot 2), and `firmware handoff` at the same address. In both, the
exceptions, mapping, frames, timer, scheduler and preemption self-tests print `ok`,
`device_interrupt` prints `absent` as this board always does, and the kernel hands the system to the
userspace progenitor. No line reports a panic, trap or refusal. After `Starting kernel ...` the two
logs differ only in the tree address and two timing counts.

What it does not show: a tree that crosses a gigapage boundary, or one above `0x140000000`, the end of
the 4096 MiB the kernel uses.

## The logs

Each log is one UART capture of one boot. Each went through the `tr` of `briefs/bench-session.md`
step 6, which removed 15 control bytes per log (9 backspaces, 5 NULs and 1 SOH) and no line. The rest
is as the board printed it, so the board's serial number, MAC addresses and private LAN addresses
are in. The unfiltered captures hash to
`2c9038d4bcde3373b1dfa526b690beb04be50795c3126457963cd297fcb15840` (boot 1) and
`35819ee89186b6198ae5069867650728176199ab063bc1bb549a21603d732551` (boot 2).
