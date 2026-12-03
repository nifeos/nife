# radon, 2026-12-03 (UTC): the watchdog pet and the M.2 port's first link

Eight netboots of radon (the VisionFive 2, JH7110) with one NVMe drive (PCI ID `15b7:5009`, 500107862016
bytes) in the M.2 socket. They exercise two milestones, through issue #4298's radon items:

- milestone 593 (a wedged kernel resets itself): the three-access watchdog pet of #4322;
- milestone 163 (the JH7110's PCIe root complex): the link poll budget and the inbound translation
  window of #4321.

Each boot printed `nife: payload came from net`, and no boot printed a panic, trap or refusal.

## What ran

The kernel is `main` at `c033dbd61c380ba38e5aad21e8cfd64ec654df52` **plus `bench-diagnostic.diff`**
(this directory), a throwaway commit that was never pushed and is not for merging. The diff adds
register reads, `BENCH` prints, and a wedge on a typed `w`. It adds no register write of its own.
To rebuild, check out that commit, `git apply` the diff, and build the row's command.

| set | build (release) | `nife-vf2.img` SHA-256 |
|---|---|---|
| P-diag, P-pcie | `script/board-image --tftp --server <host> --soak --extra-features watchdog_soak_test` | `1ac9663921774b6ac2bd35f97cf0aae701a5ae0f55eeb8c0f2a545c4df572e5b` |
| D-pcie | `script/board-image --tftp --server <host> --extra-features disk_read_bench` | `1a4ed0d498b248f16dd5d222216fced8cc4d1a3a3fb94911f21579086d33c450` |

Each set uses the same archive, `nife-initial-ramdisk.img`, SHA-256
`a64eaf8aa3b316f9025b4d00c7a3e186602859350279a397b2b994d85dcb23cb`. P-diag boots with the stock
network script, SHA-256 `a90daccb89ade8c34468265576f8f5f5207dac3e27c522bcddf0613c55723d6a`. P-pcie and
D-pcie boot with the script quoted under [The served script](#the-served-script), SHA-256
`e9b68ddb290a4f2d70ceea91bda035269cfe414681caf5e50221a22f752be904`.

**The PCIe boots do not use the firmware's device tree.** That tree has two PCIe nodes. Both are
`status = "disabled"` with the vendor compatible `plda,pci-xpressrich3-axi`, so stock nife leaves the
port off; boots 1 and 2 print `port One stays off`. The served script moves the tree to
RAM and adds one `starfive,jh7110-pcie` node, `/soc/pcie@9c0000000`, with the values of Linux v6.12
(`adc218676eef`). The vendor's nodes stay as they were.

## The log

`163-593-session.log` is one UART capture of the eight boots, split on `U-Boot SPL 2021.10`.

- Unfiltered SHA-256 `fb66a41b996b16521ac795ea9d028929710c24b2caa75ff4a0eb21c1c813269d`, 156146 bytes.
- The `tr` of `briefs/bench-session.md` step 6 removed 120 control bytes (72 backspaces, 40 NULs and 8
  SOH) and no line.
- The board's serial number is replaced with `<stripped>` on the 8 `Product full SN:` lines, one per
  boot. No drive serial number is printed. No other line is altered. LAN and MAC addresses are left in.
- The log carries no timestamps and does not record how a boot began. "Cold" (power off for about
  10 s), "warm" and the reset times below are the session operator's.

| boot | set | began | result |
|---|---|---|---|
| 1 | P-diag | cold | 121 pets to t=609s, `WEDGING NOW` at t=614s, then firmware's banner |
| 2 | P-diag | watchdog reset | 6 pets, `WEDGING NOW` at t=35s, then firmware's banner |
| 3 | D-pcie | watchdog reset, warm | link up, `READ-AT-RATE` 172354638 B/s |
| 4 | D-pcie | cold | link up, `READ-AT-RATE` 171752085 B/s |
| 5 | D-pcie | cold | link up, `READ-AT-RATE` 171559332 B/s |
| 6 | D-pcie | cold | link up, `READ-AT-RATE` 171290903 B/s |
| 7 | D-pcie | cold | link up, `READ-AT-RATE` 169541323 B/s |
| 8 | P-pcie | cold | link up; 27 pets, the last `petted` line at t=126s (beat 25); no wedge |

## Watchdog pet

`starfive,dskit-wdt at 0x13070000`, armed for 720000000 ticks of the 24 MHz clock counted twice, 60.0 s.
The counter measured 23999780 to 23999840 Hz against the kernel's timer.

- In 154 pets over three boots the count before the pet was 594009735 to 599378866, and after it
  719999991 or 719999992. The pet reloads the count.
- Boot 1 ran past 600 s, ten times the armed limit, without a reset.
- After `WEDGING NOW` the firmware banner returned. The operator measured 61.8 s for boot 2 (a
  host-side clock; the output was not kept) and, loosely, 61 to 66 s for boot 1.

What it does not show: each pet ran with the count near full, so clearing a pending first expiry is
not exercised. A reset into a card boot is not exercised either.

## The PCIe link and the walk

All six PCIe boots (3 to 8) print the same values.

- Clocks and resets: the SYS domain's was already up; the STG domain's `3 turned on, 6 of 6, 0
  rejected`. The STG domain was down at kernel start each time, also on warm boot 3.
- `link up after 1 read(s), status 0x00000130, 3 window(s) translated`, with the diagnostic's
  `3 us after the 100 ms wait`. A poll budget of 10 reads would also have passed these boots.
- `33 function(s) over 2 bus(es)`: the root port `1556:1111` at 00:00.0, then the drive, `15b7:5009`
  class `010802`, at 01:00.0 **and** at 01:01.0 through 01:1f.0. This bridge answers for each device
  number on bus 1 with the same drive. The drive is one device; the other 31 entries are aliases. No
  configuration read trapped.
- Zero misses in five cold boots excludes only a miss rate above about 45 percent, at 95 percent.

## The inbound translation window

Register words printed before and after the kernel's write, in all six boots:
`0x600 0x0000003b -> 0x0000007b, 0x604 0 -> 0`.

- `0x600` was `0x3b` before the write: enabled, with size field `0x1d`.
- The kernel **ORs** in the size field `0x25`, so the result holds `0x3d`, not `0x25`. By the encoding
  in `translated_size_bytes`, `0x25` is 2^38 bytes, `0x1d` is 2^30 and `0x3d` is 2^62. The read-back
  therefore does not show the 2^38 window the code asks for. What the hardware does with `0x3d` is
  not known.
- No boot ran without the write, so the session does not show that the write is needed. That `0x3b`
  is the reset value is a reading of these boots. Nothing here inspected what U-Boot does to the port.

## The disk read

D-pcie boots (3 to 7): `controller nvme 01:00.0`, `DMA unconfined: no iommu`, 500107862016 bytes in
512-byte blocks. `landing` is sha256 `d9946f5cdaa3c7b9..` on both reads in all five boots.
Then 256 sequential 64 KiB reads take 97341 to 98956 us (169541323 to 172354638 B/s): one request in flight,
polled. Verdict `READ-AT-RATE`; nothing was written.

What it shows: the identify command and block reads complete, and the DMA lands in this memory with
the same bytes each time. What it does not show:

- that the bytes are the drive's. No other machine read the same blocks for comparison;
- the inbound window's size, or that 2^38 bytes of it work;
- that the link holds under write traffic, interrupts or sustained load. The test reads only;
- anything beyond the first 16 MiB of the drive. The digest covers the first 64 KiB;
- any other drive or board, or Port 0. This is one drive, one board and one run of five cold boots.

QEMU models neither the bridge nor this watchdog, so nothing here has a QEMU counterpart.

## The served script

The stock script of milestone 257 (boot radon over the network, so the microSD card stops being the
tax on every boot), with the `fdt` lines added, verbatim. The SHA-256 above is of the image
`mkimage` makes from these 1620 bytes (1692 with its headers, which hold a timestamp); the text's
own is `001601096330403bdc25c2cd773559dd2f089306dc0835792594f0d5cf9711af`.

```
echo nife: the served boot script is driving this boot, milestone 257
setenv nife_next none
if tftpboot ${kernel_addr_r} nife-vf2.img; then
setenv nife_next archive
fi
if test x${nife_next} = xarchive; then
setenv nife_next none
if tftpboot 0x90000000 nife-initial-ramdisk.img; then
setenv nife_archive_size ${filesize}
setenv nife_next boot
fi
fi
if test x${nife_next} = xboot; then
echo nife: payload came from net
setenv bootargs nife.progenitor=sha256:f74faa8146f007a699dea0e8fca0d3d6632168ad31cd4586a888ffaa059a56a1 nife.base=sha256:a84c37e091956552717150462472dfd060e0ccbb61916b68159fc4d609af8e5d
fdt addr ${fdtcontroladdr}
if fdt move ${fdtcontroladdr} 0x86000000 0x10000; then
setenv nife_next unedited
if fdt mknode /soc pcie@9c0000000; then
if fdt set /soc/pcie@9c0000000 status disabled; then
if fdt set /soc/pcie@9c0000000 compatible starfive,jh7110-pcie; then
if fdt set /soc/pcie@9c0000000 reg "<0x9 0xc0000000 0x0 0x1000000 0x0 0x2c000000 0x0 0x100000>"; then
if fdt set /soc/pcie@9c0000000 reg-names cfg apb; then
if fdt set /soc/pcie@9c0000000 linux,pci-domain "<0x1>"; then
if fdt set /soc/pcie@9c0000000 ranges "<0x82000000 0x0 0x38000000 0x0 0x38000000 0x0 0x8000000 0xc3000000 0x9 0x80000000 0x9 0x80000000 0x0 0x40000000>"; then
if fdt set /soc/pcie@9c0000000 perst-gpios "<0x0 0x1c 0x1>"; then
if fdt set /soc/pcie@9c0000000 status okay; then
setenv nife_next edited
fi
fi
fi
fi
fi
fi
fi
fi
fi
echo nife: bench tree ${nife_next}
fdt print /soc/pcie@9c0000000
booti ${kernel_addr_r} 0x90000000:${nife_archive_size} 0x86000000
fi
fi
echo nife: the network did not deliver the kernel and its archive
```
