# jh7110_pci_express

[![check](https://github.com/partsfoundry/jh7110_pci_express/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/partsfoundry/jh7110_pci_express/actions/workflows/ci.yml?query=branch%3Amain)
[![proofs](https://github.com/partsfoundry/jh7110_pci_express/actions/workflows/proofs.yml/badge.svg?branch=main)](https://github.com/partsfoundry/jh7110_pci_express/actions/workflows/proofs.yml?query=branch%3Amain)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](https://github.com/partsfoundry/jh7110_pci_express#license)
[![minimum Rust version](https://img.shields.io/badge/rust-1.88%2B-blue.svg)](https://github.com/partsfoundry/jh7110_pci_express/blob/main/Cargo.toml)

The logic that brings up a Peripheral Component Interconnect (PCI) Express root port of the StarFive
JH7110, the RISC-V system-on-chip of the VisionFive 2. The chip has two ports, each an XpressRICH
bridge inside StarFive glue. On a VisionFive 2, port 1 is the M.2 slot and port 0 carries the
board's Universal Serial Bus (USB) 3 controller. The crate holds the bridge's registers, the glue's
fields, the bring-up sequence and the root port's bus and window words.

It never maps a register. You map the five windows a bring-up writes and implement `Registers`
over them with volatile accesses, and `bring_up` says which word to write and in what order. It is
`no_std`, has no unsafe code, and its tests run on the host.

## What it does

On a JH7110, nothing that runs before the operating system leaves the controller answering. Until
the bridge is a root port with its link trained and its address translation programmed, a read of
the configuration window decodes as nothing. Three steps change that, in this order:

1. `bring_up` puts the physical layer into PCI Express mode, tells the glue it is a root
   port, has you turn on the port's clocks, holds and releases the `PERST#` reset pin, and polls
   the link. It then programs the address translation table.
2. Outbound entry 0 maps the configuration window in the Enhanced Configuration Access Mechanism
   (ECAM) layout. Entries 1 and 2 map the 32-bit and prefetchable memory ranges one to one. Inbound
   entry 0 lets a device's direct memory access (DMA) reach the first 2^38 bytes of memory.
3. `root_port::configure` writes bus numbers 0, 1 and 1 and a memory window over the 32-bit range,
   through configuration space. Firmware does this on a personal computer. Here the root port reads
   zero bus numbers and forwards nothing until it runs.

After the third step, a configuration space walker such as `pci_configuration_space` finds the
device on bus 1 as it finds a device behind any generic ECAM host.

| step | windows | what |
|---|---|---|
| physical layer | physical layer, system top group (STG), system (SYS) | oscillator tuning on both ports; port 0 also leaves USB 3 mode |
| glue | STG | root port, not endpoint; reference clock source 2; `CLKREQ#` |
| clocks | yours | `Registers::enable_clocks_and_resets` |
| `PERST#` | SYS pin controller | driven low, output enabled |
| functions | STG, bridge | functions 1 to 3 disabled, then both selects cleared |
| bridge | bridge | root port enabled, base address registers zero, class `0x0604`, latency tolerance reporting off, 64-bit prefetchable |
| link | SYS pin controller, STG | 100 ms, `PERST#` high, 100 ms, then up to 100 reads 1 ms apart |
| windows | bridge | outbound entries 0, 1 and 2, then inbound entry 0 |

A link that never comes up is not a failure. `bring_up` reports it in `BroughtUp::link_up` and
still programs the windows, as OpenBSD's driver carries on past it. The root port still answers at
`00:00.0`, which tells an empty slot from a dead controller. `bring_up` refuses only a reset that
does not release, or a window that no translation entry can express.

`PortNumber::mainline` gives each port's windows and `PERST#` pin as the upstream device tree and
StarFive's U-Boot tree give them. A caller that reads a board's tree fills a `Port` itself.

## EXAMPLES

```rust
use jh7110_pci_express::{Block, PortNumber, Registers, bring_up, root_port};
use std::collections::HashMap;

// Port 1, the VisionFive 2's M.2 slot, at the addresses the upstream device tree gives.
let port = PortNumber::One.mainline();

// Memory stands in for the five register windows. A real caller maps each window and reads and
// writes it with volatile accesses.
#[derive(Default)]
struct Memory(HashMap<(Block, u32), u32>);
impl Registers for Memory {
    fn read(&mut self, block: Block, offset: u32) -> u32 {
        self.0.get(&(block, offset)).copied().unwrap_or(0)
    }
    fn write(&mut self, block: Block, offset: u32, value: u32) {
        self.0.insert((block, offset), value);
    }
    fn wait_milliseconds(&mut self, _milliseconds: u32) {}
    fn enable_clocks_and_resets(&mut self, _port: PortNumber) -> bool {
        true // a real caller turns the port's clocks on and releases its resets here
    }
}

let mut registers = Memory::default();
let brought_up = bring_up(&mut registers, &port).expect("every reset released");
// Memory never trains a link, so the bring-up reports the link down and still programs the
// three outbound windows: configuration, 32-bit memory and prefetchable memory.
assert!(!brought_up.link_up);
assert_eq!(brought_up.windows, 3);

// The words `root_port::configure` writes: buses 0, 1 and 1, and the 32-bit range forwarded.
assert_eq!(root_port::bus_numbers(0), 0x0001_0100);
assert_eq!(root_port::memory_base_and_limit(port.memory_32_bit), Some(0x3ff0_3800));
```

## What is proven

Kani harnesses (`cargo kani`, stock Kani) prove, each with a falsification patch under
`falsifications/` that makes it fail at its own assertion, that:

- every outbound window the encoder accepts is an enabled entry whose size field decodes back to
  the size, whose source address keeps its 4 KiB granule, and whose words stay inside the entry;
- the encoder accepts every power of two from 4 KiB up as a window size at every entry;
- the bus numbers word always reads primary 0, secondary 1 and subordinate 1, and keeps the
  latency byte the port reported;
- every memory base and limit word the crate accepts forwards exactly its window.

The host tests run the whole bring-up against a model of the five windows. Its link trains only
when the physical layer is in PCI Express mode, the glue says root port with clock source 2, and
the clocks are on. The bridge must also be a root port, and the bring-up must have held `PERST#`
low for 100 ms and released it. Its configuration window decodes only once entry 0 maps it, and its
device on bus 1 answers only once the root port forwards bus 1. The model encodes what the sequence
implies the silicon needs. It cannot show that the silicon needs nothing more.

## Sources

Three BSDs drive this controller, and every offset and bit here that they cover agrees with them:
OpenBSD's `stfpcie.c`, `stfpciephy.c` and `stfpinctrl.c`; NetBSD's `jh7110_pcie.c` and
`jh7110_pciephy.c`; and FreeBSD's `jh7110_pcie.c`. The order of the bring-up is NetBSD's.
Microchip's PolarFire bare-metal library drives the same XpressRICH bridge and names what the
drivers leave unnamed. The JH7110 technical reference manual gives the memory map. The crate
documentation names each file's revision or commit.

Each spelled-out constant carries a source's spelling as a `doc(alias)`, so searching the
documentation for `GEN_SETTINGS` finds `bridge::GENERAL_SETTINGS`. Where the sources differ, the
crate documentation says which one the code follows.

## Build, test and prove

You need `git` and a Rust toolchain installed with [rustup](https://rustup.rs), at or above the
minimum version at the foot of this page. Get the source and build from its top directory:

```sh
git clone https://github.com/partsfoundry/jh7110_pci_express
cd jh7110_pci_express
cargo build
cargo test
rustup target add riscv64imac-unknown-none-elf aarch64-unknown-none-softfloat x86_64-unknown-none
cargo build --lib --target riscv64imac-unknown-none-elf
cargo build --lib --target aarch64-unknown-none-softfloat
cargo build --lib --target x86_64-unknown-none
```

The crate has no features, so a plain `cargo test` runs every test. CI runs the three bare-metal
builds.

### Running the proofs

The proofs need Kani, which `rustup` does not install. Run `cargo install --locked kani-verifier
--version 0.68.0`, then `cargo kani setup`. Setup downloads a model checker and the nightly
toolchain Kani builds with, so both need network access. CI uses version 0.68.0. Then run every
harness:

```sh
cargo kani
```

The four harnesses take about five seconds and peak under 200 megabytes of memory, as
`/usr/bin/time -v cargo kani` measured on an x86_64 Linux host. To run one harness, give its full
path, because `--exact` refuses a bare name:

```sh
cargo kani --harness verification::bus_numbers_forward_bus_one_only --exact
```

A passing run prints lines that look alarming and mean nothing. Two are warnings: `use of an
unstable feature` and `Found the following unsupported constructs`. Some checks read
`Status: UNREACHABLE`, and some lines read `aborting path on assume(false)`, paths Kani discards on
purpose. The answer is the last line, `Complete - 4 successfully verified harnesses, 0 failures, 4
total.`, and `cargo kani` exits 0.

### Running one falsification patch

Each file in `falsifications/` applies a small defect that turns its harness red. Apply one from
the top directory of a git checkout and confirm the proof fails. Then revert it:

```sh
git apply -p1 falsifications/verification.bus_numbers_forward_bus_one_only.patch
cargo kani --harness verification::bus_numbers_forward_bus_one_only --exact
git checkout -- src
```

The failing run prints `VERIFICATION:- FAILED` and ends with `Complete - 0 successfully verified
harnesses, 1 failures, 1 total.`, and `cargo kani` exits 1.

## Hardware evidence

A bring-up built on this crate's sequence has run on one VisionFive 2, port 1, with one
Non-Volatile Memory Express (NVMe) drive in the M.2 slot, over several cold boots. The link was up
at its first status read each time, and a walk found the drive at `01:00.0`. Inbound entry 0's word
read `0x3b` before the bring-up and `0x4b` after it, the field replaced and not merged with the old
value. Nothing has run on port 0, on another drive or on another board.

## BUGS

- The `PERST#` pad's input enable, Schmitt trigger and bias stay as reset leaves them. OpenBSD's
  `stfpinctrl_jh7110_config_pin` clears them when it makes the pin an output.
- Inbound entry 0's enable bit is never set, so a device's DMA relies on reset or earlier firmware
  leaving the entry enabled, as NetBSD's and FreeBSD's drivers also do.
- The root port forwards one bus. A PCI Express switch behind it would need a subordinate bus
  number above 1.
- The bridge forwards every device number on bus 1, so one device answers at all 32. A walker reads
  device 0 alone behind a PCI Express downstream port, and finds it once.
- No interrupts: `bridge` names the bridge's interrupt registers, and nothing programs them.
- Nothing drives a `vpcie3v3` regulator, because the VisionFive 2's tree names none.
- Nobody has measured whether an unsupported request reads as all ones or raises a bus error, or
  what the bus addresses above 2^38 decode to.
- The bridge and configuration windows of `PortNumber::mainline` are 1 MiB and 16 MiB, as the
  upstream tree gives them. The manual and StarFive's U-Boot tree give 16 MiB and 256 MiB, and no
  board has run the larger windows.

## Minimum Rust version

Rust 1.88. To check it:

```sh
rustup toolchain install 1.88 --profile minimal
rustup target add --toolchain 1.88 riscv64imac-unknown-none-elf
cargo +1.88 test
cargo +1.88 build --lib --target riscv64imac-unknown-none-elf
```

The proofs use Kani's own toolchain, not this one.

## License

MIT OR Apache-2.0, at your option: see `LICENSE-MIT` and `LICENSE-APACHE`.
