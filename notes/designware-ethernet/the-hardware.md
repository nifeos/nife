# radon's Ethernet: the hardware facts the crate is built on

*Name: provisional.*

A page beside [`notes/designware-ethernet.md`](https://github.com/nifeos/record/blob/main/notes/designware-ethernet.md). It holds the reference
tables that the `designware_ethernet` crate's module comments link to: where the controller's
registers fall, how the two device trees describe the controller and its PHY, and how the receive
ring's tail pointer is kept. Each fact here is also the reason for a line of code in that crate.

## Where the register pages fall

The register map in `registers.rs` is transcribed from OpenBSD's `sys/dev/ic/dwqereg.h` (commit
`59ec3ab4d107`, 2026-07-31). That is the header OpenBSD's JH7110 driver is built on. Two items come
from elsewhere, both from U-Boot's `drivers/net/dwc_eth_qos.h` (commit `acbb408dcd59`): it names
`EQOS_MAC_CONFIGURATION_LM`, bit 12 (the crate's `MAC_CONFIGURATION_LOOPBACK_MODE`), which no BSD
header names, and it gives the receive buffer size field, `EQOS_DMA_CH0_RX_CONTROL_RBSZ_SHIFT`,
which OpenBSD never writes. Only what the driver uses is transcribed.

| page | holds |
|---|---|
| `0x0000` | MAC: configuration, packet filter, flow control, interrupt enables, version, hardware features, MDIO, the station address |
| `0x0c00` (still page 0) | MTL: the queue operation modes |
| `0x1000` | DMA: the bus mode (with software reset), the system bus mode, and channel 0's control, ring bases, ring lengths, tail pointers and status |

So the channel's tail pointers share a page with its ring bases and with the bit that resets the
whole controller. A process that can move a tail can repoint a ring and reset the MAC, and the
JH7110 has no IOMMU in front of this device. The parent note's "The confinement, stated plainly"
carries what follows from that, and so does the header of
`kernel/src/user/designware_ethernet_service.rs`.

## Two device trees, and radon serves the vendor's

radon's U-Boot hands the kernel its own control tree, built from StarFive's U-Boot fork, not
mainline Linux's (nifeos/record:notes/visionfive2.md, and milestone 239 (radon's device tree does not describe the
TRNG, so a working driver never runs)'s correction). The two describe the same controller in different words:

| | vendor U-Boot (`JH7110_VisionFive2_devel`) | mainline Linux |
|---|---|---|
| `compatible` | `starfive,jh7110-eqos-5.20` | `starfive,jh7110-dwmac`, `snps,dwmac-5.20` |
| PHY | child node `ethernet-phy@0`, register values | `phy-handle` to `mdio/ethernet-phy@0`, picoseconds and microamps |
| interface select | not in the tree: board code writes `AON_SYSCON_BASE + AON_SYSCFG_12`, bits `0x1c0000` | `starfive,syscon = <&aon_syscon 0xc 0x12>` |

Both say `0x1603_0000` and `0x1604_0000`, `phy-mode = "rgmii-id"`, interrupts 7 and 78, and the
same AXI configuration (`BUS_CONFIGURATION`). nife's
`crates/machine_discovery/src/jh7110/designware_ethernet.rs` holds these facts, since the driver
crate knows no chip, and follows OpenBSD's `if_dwqe_fdt.c`
(`dwqe_fdt_attach`, `dwqe_setup_jh7110`). The controller's address picks the port, the `phy-mode`
picks the interface select, and the PHY's node supplies its delays.

## The YT8531's settings, in both spellings

The vendor tree states the PHY's register values directly, and mainline Linux states the physical
quantities they encode. For radon's `gmac0` (VisionFive 2 v1.3B) they agree:

| quantity | vendor U-Boot (`starfive_visionfive2.dts`) | mainline Linux (`...-v1.3b.dts`) | register value |
|---|---|---|---|
| receive clock delay | `rx_delay_sel = <0xa>`, `rxc_dly_en = <0>` | `rx-internal-delay-ps = <1500>` | `0xa`, delay-enable clear |
| transmit clock delay | `tx_delay_sel = <0xa>` | `tx-internal-delay-ps = <1500>` | `0xa` |
| receive clock drive | `rgmii_sw_dr_rxc = <0x6>` | `motorcomm,rx-clk-drv-microamp = <3970>` | `6` at 1.8 V |
| receive data drive | `rgmii_sw_dr = <0x3>` | `motorcomm,rx-data-drv-microamp = <2910>` | `3` at 1.8 V |
| transmit clock inverted at 1000 | `tx_inverted_1000 = <0x1>` | `motorcomm,tx-clk-1000-inverted` | set |

`PORT_0_FALLBACK_SETTINGS`, in the same file, is the last column. It is used only when a tree
states neither spelling, and `Settings::source` says which happened.

The sequence in `motorcomm_physical_layer_device.rs` is OpenBSD's `ytphy_yt8521_init`, `ytphy_yt8531_init` and
`ytphy_yt8521_update` (`sys/dev/mii/ytphy.c`, revision 1.6 of 2024-03-12, commit `9d7a05f92003`).
It sets the RGMII delays, the receive pad drive strengths, the clock output, and the transmit clock
inversion chosen per negotiated speed. Two registers, `MOTORCOMM_EXTENDED_SLEEP_CONTROL_1_REGISTER` and `MOTORCOMM_EXTENDED_CLOCK_GATING_REGISTER`, keep OpenBSD's names (`EXT_SLEEP_CTRL`, `EXT_CLK_GATE`) as aliases, which FreeBSD's `mcommphy.c`
also names. The receive clock enable the driver clears in the clock gating register is bit 12,
which NetBSD's `sys/dev/mii/mcommphy.c` (revision 1.6) names `YT8521_RX_CLK_EN`. The sleep switch
it clears in sleep control 1 is bit 15, which no BSD driver names and no public Motorcomm document
found names: OpenBSD, NetBSD and FreeBSD each name only bit 14 of that register, the PLL-on-in-sleep
bit. Bit 15 has no BSD or vendor source yet, so it stays as the driver has it, unsettled. The
crate's own comments on these two constants, on the loopback bit and on the receive buffer size
mask still cite Linux drivers; re-citing them belongs to the crate's repository.

## The receive tail pointer, and the slot that is never the device's

A tail pointer is the address one past the last descriptor the device may use. The device works
from its current descriptor up to the tail and suspends there; these are OpenBSD's
`GMAC_CHAN_RX_END_ADDR` and `GMAC_CHAN_TX_END_ADDR` writes.

On receive, one descriptor is always held back. Otherwise "the device has every descriptor" and
"the device has none" would be the same tail address. OpenBSD's
`if_rxr_init(..., DWQE_NRXDESC - 1)` makes the same choice. The held-back slot is the one just
behind `DataPlane::rx_cursor`. Each received frame reposts it and holds back the slot just
consumed.

## The second port, `gmac1`

`gmac1` is at `0x1604_0000`, behind its own YT8531. `machine_discovery::jh7110::designware_ethernet::PORTS`
holds each port as data: its registers, the syscon and word that hold its interface select, and the
PHY settings it keeps when a tree states none. What differs from `gmac0`:

| | `gmac0` | `gmac1` |
|---|---|---|
| registers | `0x1603_0000` | `0x1604_0000` |
| interface select | AON syscon (`0x1701_0000`), word `0xc`, bits 18 to 20 | SYS syscon (`0x1303_0000`), word `0x90`, bits 2 to 4 |
| clocks and resets | both domains, AON and SYS | SYS alone (`SECOND_ETHERNET_PORT_BRING_UP`) |
| PHY fallback delays | receive `0xa`, transmit `0xa`, transmit clock inverted at 1000 | receive `0x2`, transmit 0, not inverted |

Two things are read from one source each, and the bench's lines are their check. The SYS syscon
select comes from mainline's `starfive,syscon = <&sys_syscon 0x90 0x2>`; the vendor U-Boot's value
was not read, and the `syscon` line (word before and after, `gmac1 interface 1` after) says whether
it holds. The PHY's MDIO address comes from mainline's `reg = <0>`; the vendor tree's `gmac1` PHY
node has no `reg`, which reads as 0 and agrees, and no capture has yet shown the vendor tree's
node.

The control process takes its port in bit 5 of its second spawn word (the region's base is page
aligned, so the low bits are free), and maps the syscon page that port's row names. The boot tries
`gmac0`, then `gmac1`, and keeps the first with a link; the booted system tries `gmac1` only once
`SECOND_PORT_PROVEN_ON_SILICON` is set, and the bench boot always does.
