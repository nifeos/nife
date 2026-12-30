#!/bin/sh
#
# The RISC-V QEMU runner (milestone 20). Cargo invokes this for `cargo run` and `cargo test` on the
# riscv64 target, appending the path to the ELF it just built.
#
# Simpler than the aarch64 runner: QEMU's `virt` machine boots a RISC-V ELF directly with `-kernel`,
# and `-bios default` runs OpenSBI, which initializes the machine in M-mode and hands our payload
# control in S-mode (hart id in a0, device-tree pointer in a1). There is no flat-Image / objcopy
# step, because RISC-V has no equivalent of the arm64 Image header that the aarch64 path needs.
#
# The kernel halts with `wfi` (arch::halt), so QEMU does not exit on its own. Bound any interactive
# run with helpers/qemu-bounded.sh, exactly as on aarch64 (see CLAUDE.md, "Never leave QEMU
# running"). See nifeos/record:notes/riscv-port.md.

set -e

ELF="$1"
shift

# Four harts by default, matching aarch64's runner (parity workstream A); NIFE_SMP moves it, up
# to cpu::MAXIMUM_CPUS. OpenSBI boots hart 0; the others sit
# in SBI HSM STOPPED state until the kernel starts them with sbi_hart_start (arch::psci_cpu_on). The
# NS16550 console is on the `virt` machine at 0x1000_0000; `-serial stdio` wires it to this terminal.
SMP="${NIFE_SMP:-4}"

# Guest memory: 256 MiB unless NIFE_MEMORY names another QEMU size. `script/swish-check` gives one
# boot 1 GiB, the one that runs an image above 4 MiB (the image-bound ruling of 2026-12-09 UTC).
MEMORY="${NIFE_MEMORY:-256M}"

# The userspace program rides in as an initial ramdisk, exactly as on aarch64: QEMU loads the file
# into RAM and writes its address into /chosen/linux,initrd-start in the device tree, where
# memory::initialize reads it. Set NIFE_INITIAL_RAMDISK to a riscv64 user ELF (or a nifefs archive) to
# hand it to the kernel; the milestone-20 boot loads and runs it at U-mode. Unset, the kernel prints
# "no -initrd" and moves on.
INITIAL_RAMDISK=""
if [ -n "$NIFE_INITIAL_RAMDISK" ]; then
    INITIAL_RAMDISK="-initrd $NIFE_INITIAL_RAMDISK"
fi

# **The loader's two digests** (`measured_boot::loader_digests`, milestone 695 (the kernel trusts
# two digests handed to it by the loader)): the progenitor's and the `program_measurements` table's,
# which `cargo xtask` writes beside every archive it packs as `<archive>.loader-digests`. QEMU's
# direct boot is the loader here, so this runner copies them into `-append`, which QEMU puts in
# /chosen/bootargs. The kernel refuses to enter a progenitor without them, so an archive with no
# such file boots to `MEASURED BOOT REFUSED`, which names the missing word.
LOADER_DIGESTS=""
if [ -n "$NIFE_INITIAL_RAMDISK" ] && [ -f "$NIFE_INITIAL_RAMDISK.loader-digests" ]; then
    LOADER_DIGESTS=$(cat "$NIFE_INITIAL_RAMDISK.loader-digests")
fi

# Attach the nifefs image as a virtio-mmio block device (parity C), exactly as the aarch64 runner
# does: `if=none` + `-device virtio-blk-device` puts a block device in one of the `virt` machine's
# virtio-mmio slots (0x1000_1000..), which virtual_io::find_block_device probes. force-legacy=false picks
# modern virtio (version 2). Without a disk the kernel simply finds no block device and says so.
#
# A SET NIFE_DISK naming a missing file is an error, not a silent no-op; see the same check in
# qemu-runner-aarch64.sh for why (it very likely manufactured the false parity-C blocker).
DISK=""
if [ -n "$NIFE_DISK" ] && [ ! -f "$NIFE_DISK" ]; then
    echo "qemu-runner-riscv64: NIFE_DISK=$NIFE_DISK does not exist (run mkdisk first)" >&2
    exit 1
fi
if [ -n "$NIFE_DISK" ]; then
    # Two transports, two image files: virtio-mmio (hd0, the parity-C transport) and
    # virtio-blk-pci (hd1, the PCIe transport). Both are WRITABLE (milestone 32: the
    # write-capable block path), and QEMU's image locking refuses to open one file for two
    # devices once either can write, so mkdisk writes an identical sibling image for the PCI
    # side. A missing sibling is a stale build; fail loud, same rule as the main image.
    # disable-legacy=on makes the PCI function MODERN (device id 0x1042): without it QEMU offers a
    # transitional device (0x1001), whose legacy register layout we deliberately do not drive.
    #
    # iommu_platform=on puts the PCI disk BEHIND the RISC-V IOMMU (milestone 16b, the twin of the
    # aarch64 SMMU): the device emits IOVAs the IOMMU translates through the domain the kernel built,
    # and offers VIRTIO_F_ACCESS_PLATFORM so the driver negotiates it. Without it QEMU's virtio
    # device bypasses the IOMMU silently, and the confinement test fails loudly. The mmio disk has no
    # IOMMU in front of it and takes no such flag.
    #
    # addr=0x10.0 puts the PCI disk at requester id 128, past the first leaf of the IOMMU's
    # two-level device directory (ids 0 to 63 in the extended format), so the confinement test
    # proves a device the kernel reaches through a second leaf: milestone 1066 (the IOMMU device
    # tables on aarch64 and riscv64 grow past 64 devices). The test asserts the id, so moving the
    # disk back below 64 fails it rather than quietly proving less.
    PCI_DISK="${NIFE_DISK%.img}-pci.img"
    if [ ! -f "$PCI_DISK" ]; then
        echo "qemu-runner-riscv64: $PCI_DISK does not exist (run mkdisk first; it writes both images)" >&2
        exit 1
    fi
    # The file disk, an ext4 volume (milestone 1131 (ext4 becomes the launch store, and Linux reads
    # the image)), the SECOND mmio block device. Placed BEFORE the nifefs disk on the command line
    # on purpose: QEMU's virt assigns virtio-mmio devices to slots in REVERSE command-line order,
    # and the kernel finds block devices by ascending slot, so the nifefs disk must be the LAST
    # mmio device to keep slot 0 (find_block_device -> nifefs, the phase-1 tests), leaving the file
    # disk at slot 1 (find_block_device_n(1), the file server's). Soft: present only when the test
    # flow built it. Created host-side by `ext4_from_tree` (ext4/rsext4_volume in nifeos/ext4).
    FILE_DISK="${NIFE_DISK%.img}-file.img"
    FILE_MMIO=""
    if [ -f "$FILE_DISK" ]; then
        FILE_MMIO="-drive file=$FILE_DISK,if=none,format=raw,id=hd2 -device virtio-blk-device,drive=hd2"
    fi
    # NIFE_FILE_DISK_PCI=1 makes it a PCI function behind the IOMMU instead, so the kernel grants it
    # direct (milestone 1202 (direct transports for the other four virtio drivers)). No other mmio
    # disk is attached, and 0xe.0 sorts before the PCI disk's 0x10.0, so it is still the second
    # block device, and slot 14's line, line 2, is neither the display's nor the keyboard's
    # (see their slots).
    # Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
    if [ -n "$NIFE_FILE_DISK_PCI" ] && [ -f "$FILE_DISK" ]; then
        FILE_MMIO="-drive file=$FILE_DISK,if=none,format=raw,id=hd2 -device virtio-blk-pci,drive=hd2,disable-legacy=on,iommu_platform=on,addr=0xe.0"
    fi
    # The crash test's own RedoxFS image (milestone 37), the third mmio block device, at slot 2, and
    # FIRST on the command line because slots are assigned in reverse of it. The twin of the aarch64
    # runner's block; see it for why the crash test gets a disk of its own.
    CRASH_DISK="${NIFE_DISK%.img}-redoxfs-crash.img"
    CRASH_MMIO=""
    if [ -f "$CRASH_DISK" ]; then
        CRASH_MMIO="-drive file=$CRASH_DISK,if=none,format=raw,id=hd3 -device virtio-blk-device,drive=hd3"
    fi
    # The GPT-partitioned image (milestone 57), the fourth mmio block device, at slot 3, and first on
    # the command line for the same reversal reason. The twin of the aarch64 runner's block; see it
    # for why the bytes come from the `sgdisk` fixture rather than from our own writer. `virt` here
    # has eight mmio transports and this run uses SEVEN of them (five disks, a NIC, an RNG), and the
    # ext4 leg's disk below is the eighth, which is worth knowing before adding a ninth: QEMU
    # silently drops a virtio-mmio device past the last transport, and the symptom is a test
    # skipping because `find_block_device_n` came back empty rather than an error from the emulator.
    GPT_DISK_IMG="${NIFE_DISK%.img}-gpt.img"
    GPT_MMIO=""
    if [ -f "$GPT_DISK_IMG" ]; then
        GPT_MMIO="-drive file=$GPT_DISK_IMG,if=none,format=raw,id=hd4 -device virtio-blk-device,drive=hd4"
    fi
    # The blank image (milestone 57's write half), the FIFTH mmio block device, at slot 4. It goes
    # FIRST on the command line for the same reason as the others: slot assignment is the reverse of
    # command-line order, so the five land at nifefs=0, file=1, crash=2, gpt=3, blank=4, which
    # is what `find_block_device_n` counts and what `disk_service::BLANK_DISK` asks for. This one
    # arrives as 64 MiB of ZEROS: the guest writes the partition table and then the filesystem
    # inside it, and the post-run host check reads both back. Its own disk, regenerated every run,
    # because a test that partitions a disk must not touch an image another test reads. Soft, like
    # the others: present only when the test flow built it.
    BLANK_DISK_IMG="${NIFE_DISK%.img}-blank.img"
    BLANK_MMIO=""
    if [ -f "$BLANK_DISK_IMG" ]; then
        BLANK_MMIO="-drive file=$BLANK_DISK_IMG,if=none,format=raw,id=hd5 -device virtio-blk-device,drive=hd5"
    fi
    # The ext4 disk (milestone 190 (ext4, read and write)), the SIXTH mmio block device, at slot 5,
    # FIRST on the command line for the reversal reason above. Unlike the five fixtures it is not
    # derived from NIFE_DISK: it is attached only when NIFE_EXT4_DISK names it, which only the
    # ext4 leg (`tools/ext4_oracle/qemu_round_trip.py`) sets, since Linux's `mkfs.ext4` made it and
    # Linux's tools judge it after the run. A named file that is missing is an error. Name
    # provisional, minted 2026-12-01 (UTC) by lane/190-ext4-server-qemu.
    EXT4_MMIO=""
    if [ -n "$NIFE_EXT4_DISK" ]; then
        if [ ! -f "$NIFE_EXT4_DISK" ]; then
            echo "qemu-runner-riscv64: NIFE_EXT4_DISK=$NIFE_EXT4_DISK does not exist" >&2
            exit 1
        fi
        EXT4_MMIO="-drive file=$NIFE_EXT4_DISK,if=none,format=raw,id=hd6 -device virtio-blk-device,drive=hd6"
    fi
    if [ -n "$NIFE_FILE_DISK_PCI" ]; then
        CRASH_MMIO="" GPT_MMIO="" BLANK_MMIO="" EXT4_MMIO=""
    fi
    DISK="$EXT4_MMIO $BLANK_MMIO $GPT_MMIO $CRASH_MMIO $FILE_MMIO -drive file=$NIFE_DISK,if=none,format=raw,id=hd0 -device virtio-blk-device,drive=hd0 -drive file=$PCI_DISK,if=none,format=raw,id=hd1 -device virtio-blk-pci,drive=hd1,disable-legacy=on,iommu_platform=on,addr=0x10.0"
fi

# **Modern virtio-mmio is a property of the BUS, not of the disks, so the switch that selects it
# has to outlive the disk block** (found 2026-09-10, timing the `hw entropy` step).
#
# `virtio-mmio.force-legacy` defaults to TRUE in QEMU, and a legacy slot reports VERSION 1 where
# this kernel requires 2 (`virtual_io.rs`'s `find_by_device_id`). The `-global` that turns it off used
# to live inside `$DISK`, so **every mmio device on this command line was modern only when a disk
# happened to be attached**. That held for the whole test suite, which always builds disks, and it
# is why nothing caught it: the two other mmio devices here (`virtio-rng-device` under `NIFE_RNG`,
# `virtio-net-device` under `NIFE_NET`) are only ever attached by the same flow.
#
# `NIFE_RNG=1` with no `NIFE_DISK` is what found it: the riscv64 boot tour scanned the mmio bus,
# met a legacy RNG, and the kernel panicked on the version assertion at a point in the boot where
# nothing named virtio at all. Hoisting the global fixes that case and the identical latent one on
# the NIC.
#
# Set only when an mmio device will actually be attached, because QEMU warns about a `-global`
# that matches nothing instantiated, and a warning on every device-free boot is noise nobody would
# read twice.
MMIO_MODERN=""
if [ -n "$NIFE_DISK" ] || [ -n "$NIFE_RNG" ] || [ -n "$NIFE_NET" ]; then
    MMIO_MODERN="-global virtio-mmio.force-legacy=false"
fi

# **The owner's word for virtio-mmio** (§23 (multi-queue DMA confinement)): no IOMMU fronts the
# virtio-mmio bus, so the kernel registers a device on it only when the kernel command line names
# `virtual_io_mmio` in `nife.unconfined=` (`unconfined_device`). This runner stands in for the
# machine's owner, and opts in whenever it attaches an mmio device. `KERNEL_WORDS` is what
# `-append` carries: the loader's digests and this word.
OWNER_WORDS=""
if [ -n "$MMIO_MODERN" ]; then
    OWNER_WORDS="nife.unconfined=virtual_io_mmio"
fi
KERNEL_WORDS="$LOADER_DIGESTS${LOADER_DIGESTS:+${OWNER_WORDS:+ }}$OWNER_WORDS"

# A virtio-net NIC on QEMU user-mode (slirp) networking when NIFE_NET is set (milestone 30), the
# twin of the aarch64 runner's block. slirp NATs the guest with a built-in DHCP server (10.0.2.0/24)
# and DNS resolver (10.0.2.3), and needs no host setup. Two NICs mirror the two disks: the mmio NIC
# (net0) has no IOMMU in front of it, the PCI NIC (net1) sits behind the RISC-V IOMMU
# (iommu_platform=on). guestfwd adds a deterministic TCP echo peer at 10.0.2.9:7777 (piped to
# /bin/cat) for the TCP round-trip gate; nothing outlives QEMU. See the aarch64 runner for detail.
GUESTFWD="guestfwd=tcp:10.0.2.9:7777-cmd:/bin/cat"
# The package source (milestone 198 (a package manager) rung 3a) at 10.0.2.9:8080, the parity twin of the aarch64
# runner's line. See the aarch64 runner for why the path is absolute and must hold no space.
PACKAGE_PEER="$(cd "$(dirname "$0")" && pwd)/package-http-peer"
GUESTFWD="$GUESTFWD,guestfwd=tcp:10.0.2.9:8080-cmd:$PACKAGE_PEER"

# The name server (milestone 384 (in a capability system the resolver is a grant)), the aarch64
# runner's twin; that runner says why it is DNS over TCP.
NAME_SERVER_PEER="$(cd "$(dirname "$0")" && pwd)/name-server-peer"
GUESTFWD="$GUESTFWD,guestfwd=tcp:10.0.2.9:53-cmd:$NAME_SERVER_PEER"

# The TLS peer (milestone 501 (a TLS client that speaks to one pinned peer)), the aarch64 runner's
# twin; that runner says what it serves.
TLS_PEER="$(cd "$(dirname "$0")" && pwd)/tls-peer"
GUESTFWD="$GUESTFWD,guestfwd=tcp:10.0.2.9:8443-cmd:$TLS_PEER"

# slirp's own TFTP server (10.0.2.2:69), which makes the gating UDP test deterministic and offline
# instead of NAT'ing a DNS query to the host's resolver. The parity twin of the aarch64 runner's
# block; the fixture must match components/src/socket_test_client.rs. See the aarch64 runner for the full reasoning.
TFTPDIR="$(dirname "$0")/../target/tftp"
# **The boot's tag** (milestone 871 (a sixth outsider pass attacks the confinement claim)): a fresh
# value per emulator start, exported so the per-connection guestfwd peers (which slirp spawns
# through a shell, with no arguments and no stable parent to key on) can tell one boot from the
# next. helpers/name-server-peer's rebinding answer is the user: a boot's first query for
# rebind.basalt.test must say public where every later one says the private peer.
NIFE_BOOT_TAG="$$-$(date +%s)"
export NIFE_BOOT_TAG

mkdir -p "$TFTPDIR"
printf 'nife-tftp!' > "$TFTPDIR/nife"

# hostfwd, the inbound gate's mechanism (milestone 107) and the parity twin of the aarch64 runner's
# block: QEMU listens on a host port and forwards into the guest's 10.0.2.15:7778, so a host process
# can connect TO the guest. mmio NIC only, and only when xtask names a port; it binds a port on the
# developer's machine, so it stays off every boot that is not the test suite. See the aarch64 runner.
HOSTFWD=""
if [ -n "$NIFE_HOSTFWD_PORT" ]; then
    HOSTFWD=",hostfwd=tcp:127.0.0.1:$NIFE_HOSTFWD_PORT-10.0.2.15:7778"
fi

# **The `e1000e` alone** under NIFE_NET_E1000E_ONLY (milestone 1180 (the boot takes its DHCP lease
# when it comes)): with no virtio-net the kernel builds the boot's stack on the `e1000e`, the route
# a board's own NIC takes, so the lease gate runs that route here. Name: provisional.
NET=""
if [ -n "$NIFE_NET" ] && [ -z "$NIFE_NET_E1000E_ONLY" ]; then
    NET="-netdev user,id=net0,$GUESTFWD,tftp=$TFTPDIR$HOSTFWD -device virtio-net-device,netdev=net0 -netdev user,id=net1,$GUESTFWD,tftp=$TFTPDIR -device virtio-net-pci,netdev=net1,disable-legacy=on,iommu_platform=on"
fi

# **An `e1000e` NIC beside the two virtio ones** (milestone 494 (a driver for the network card a PC
# actually has)): QEMU's 82574L, the family xenon's I219 belongs to, on its own slirp network with
# the same echo peer, package peer and TFTP root, so the same gates run over it. A real PCI device
# model, so its DMA goes through the IOMMU with no `iommu_platform` knob to forget (see the x86_64
# runner's note on that flag). Attached on every `NIFE_NET` boot because the kernel touches it only
# when a test asks `e1000e_service` for it. `mac=` is the address `e1000e_tests` asserts reached
# `net_stack` through the kernel; `romfile=` skips an option ROM nothing here boots.
#
# **A slot of its own, 00:14.0, requester id 160**, which the two-level device directory in
# `arch/riscv64/iommu.rs` reaches (milestone 1066): its leaves hold 64 ids each, so the NIC sits in
# the third leaf and the e1000e gates confine a second device past the old one-frame ceiling.
# Its INTA swizzles onto the PCI disk's line: slot 0x10 + 4, and a root-bus function's INTx is
# `(slot + pin - 1) % 4`. The system test of two functions on one line (milestone 1065) reads the
# two lines back and fails if they differ.
if [ -n "$NIFE_NET" ]; then
    NET="$NET -netdev user,id=net2,$GUESTFWD,tftp=$TFTPDIR -device e1000e,netdev=net2,mac=52:54:00:e1:00:0e,romfile=,addr=0x14.0"
fi

# **The boot NIC's frames held** under NIFE_NET_HOLD, the id of its `-netdev` (milestone 1180): a
# `filter-buffer` whose interval is longer than any boot, so no DHCP answer arrives until the lease
# gate turns it off over the monitor (`qom-set /objects/lease-hold status off`), which releases
# what it held. Name: provisional.
if [ -n "$NIFE_NET_HOLD" ]; then
    NET="$NET -object filter-buffer,id=lease-hold,netdev=$NIFE_NET_HOLD,interval=4000000000"
fi

# A virtio-gpu when NIFE_GPU is set (milestone 29), the twin of the aarch64 runner's block. PCIe
# only (there is no mmio GPU on this machine either), modern (disable-legacy=on, device id 0x1050),
# and behind the RISC-V IOMMU (iommu_platform=on). That last flag matters more for the GPU than for
# the disk: a virtio-gpu's backing addresses ride in a device-level command payload rather than in a
# descriptor, so the transport's shadow-ring validator never sees them and the IOMMU is the only thing
# that bounds them. See nifeos/record:notes/framebuffer-contract.md and the aarch64 runner.
#
# **Slot 0x11, so line 1**: a root-bus function's INTx is `(slot + pin - 1) % 4`, and a device
# granted direct holds its line alone. Of the placed functions, line 0 is the PCI disk's and the
# e1000e's, line 2 the file disk's under NIFE_FILE_DISK_PCI, and line 3 the keyboard's. The
# functions QEMU places itself (virtio-net-pci, virtio-rng-pci and, when attached, the NVMe drive)
# take slots 1 to 3 in that order, so they share lines 1 to 3 with the display, the file disk and
# the keyboard. That is harmless: in swish-check their drivers poll on a shared line or bind none.
# Left to QEMU, the display's slot moves whenever another device's does, and it can land on a line a
# direct grant holds.
GPU=""
if [ -n "$NIFE_GPU" ]; then
    GPU="-device virtio-gpu-pci,disable-legacy=on,iommu_platform=on,addr=0x11.0"
fi

# A virtio keyboard when NIFE_KEYBOARD is set (milestone 29's input), the twin of the aarch64 runner's
# block. PCIe by choice rather than by necessity here (this machine does have a virtio-keyboard-device
# on the mmio bus), so the keyboard lands in the same IOMMU domain the GPU does. The keys come from
# the host over the monitor below, because nothing in the guest can press one.
#
# Slot 0x13, so line 3, a line no other device that may be granted direct is placed on (see the
# display's slot).
KBD=""
if [ -n "$NIFE_KEYBOARD" ]; then
    KBD="-device virtio-keyboard-pci,disable-legacy=on,iommu_platform=on,addr=0x13.0"
fi

# Attach a USB keyboard on an xHCI controller when NIFE_USB_KEYBOARD is set (milestone 242 (USB host
# and HID)). No iommu_platform flag, NVMe's reason: that knob is virtio's opt-in, and a real PCI
# device model's DMA always goes through the PCI address space, so the controller sits behind
# this machine's IOMMU with nothing to forget. The keys come from the host over the monitor
# (`sendkey`), which delivers to the most recently activated keyboard; with no virtio keyboard
# attached, that is this one. script/swish-check's USB keyboard boot is the one user.
# NIFE_USB_KEYBOARD_OPTS is appended to the usb-kbd device (`,usb_version=1` makes it full speed),
# NIFE_USB_CONTROLLER_OPTS to the controller (`,msix=off,msi=on` leaves it MSI only, as an Intel PCH is).
# NIFE_USB_HUBS=<n> chains n of QEMU's usb-hub (a full-speed USB 1.1 hub) from root port 1, each
# on port 1 of the one before, and puts the keyboard on port 1 of the last: `1.1` for one hub.
USBKBD=""
if [ -n "$NIFE_USB_KEYBOARD" ]; then
    USBKBD="-device qemu-xhci,id=xhci${NIFE_USB_CONTROLLER_OPTS:-}"
    USBKBD_PORT=""
    if [ -n "${NIFE_USB_HUBS:-}" ]; then
        USBKBD_PORT="1"
        i=0
        while [ "$i" -lt "$NIFE_USB_HUBS" ]; do
            USBKBD="$USBKBD -device usb-hub,bus=xhci.0,port=$USBKBD_PORT"
            USBKBD_PORT="$USBKBD_PORT.1"
            i=$((i + 1))
        done
        USBKBD_PORT=",port=$USBKBD_PORT"
    fi
    USBKBD="$USBKBD -device usb-kbd,bus=xhci.0$USBKBD_PORT${NIFE_USB_KEYBOARD_OPTS:-}"
fi


# Two virtio-rng devices when NIFE_RNG is set (milestone 56), the twin of the aarch64 runner's
# block and for the same reasons: both transports because the entropy service is one binary on
# either bus (DECISIONS §18), the mmio one on a slot the block scan skips (it matches DeviceID, and
# an RNG reports 4), and the PCI one behind the RISC-V IOMMU because the buffer this device writes
# is where the machine's key material comes from. QEMU backs virtio-rng with the host's
# /dev/urandom, which is what makes these bytes real; see nifeos/record:notes/entropy.md for what that does and
# does not promise on hardware.
RNG=""
if [ -n "$NIFE_RNG" ]; then
    RNG="-device virtio-rng-device -device virtio-rng-pci,disable-legacy=on,iommu_platform=on"
fi

# An NVMe controller when NIFE_NVME names an image (milestone 53's storage half), the twin of
# the aarch64 runner's block. No iommu_platform flag because that knob is virtio's opt-in: a real
# PCI device model's DMA always goes through the PCI address space, so the controller sits behind
# the riscv-iommu-pci function below with no flag to forget, and the kernel must confine its
# requester id before it can fetch a command. serial= is mandatory (QEMU refuses the device
# without one). A set variable naming a missing file fails loud, the NIFE_DISK lesson; the
# kernel test asserts the controller is present rather than skipping.
NVME=""
if [ -n "$NIFE_NVME" ]; then
    if [ ! -f "$NIFE_NVME" ]; then
        echo "qemu-runner-riscv64: NIFE_NVME=$NIFE_NVME does not exist (xtask's mknvmedisk writes it)" >&2
        exit 1
    fi
    NVME="-drive file=$NIFE_NVME,if=none,format=raw,id=nvme0 -device nvme,serial=nife-nvme,drive=nvme0"
fi

# **A `ramfb` when NIFE_SCREEN is set**, milestone 243 (a machine with no serial port). The one
# thing this `virt` board can present that looks like a screen the firmware left running: the guest
# allocates the pixels and tells QEMU where they are over `fw_cfg`, and QEMU scans them out.
# `kernel/src/screen.rs` is the guest half.
#
# Off by default, and a test-leg/gate device only, for the two reasons the GPU line above gives and
# one of its own: `ramfb` adds a QEMU **console**, and `screendump` with no device argument writes
# console 0, so a boot carrying both a virtio-gpu and a ramfb is a boot whose screendump means
# whichever QEMU ordered first. `cargo xtask screen-boot` therefore attaches this one alone.
SCREEN=""
if [ -n "$NIFE_SCREEN" ]; then
    SCREEN="-device ramfb"
fi

# A QEMU monitor on a unix socket when NIFE_GPU_MON names one (milestone 29), the twin of the
# aarch64 runner's block: `screendump` over it writes a PPM of the scanout even with -display none,
# which is how the scanout gets proven rather than only the framebuffer. The path must stay under the
# OS's 104-byte unix-socket limit, which is why xtask puts it in /tmp. See gpu_shot in xtask.

# NIFE_SCREEN_MON is the same socket for the `ramfb` gate (milestone 243), named apart so that the
# two gates cannot both think they own console 0. Exactly one of the two is ever set; if both were,
# the GPU's wins, because two `-monitor` options is a QEMU error and a silent preference is easier
# to diagnose than a machine that will not start.
MON=""
if [ -n "$NIFE_GPU_MON" ]; then
    MON="-monitor unix:$NIFE_GPU_MON,server,nowait"
elif [ -n "$NIFE_SCREEN_MON" ]; then
    MON="-monitor unix:$NIFE_SCREEN_MON,server,nowait"
fi

# The RISC-V IOMMU (milestone 16b): the ratified v1.0.1 IOMMU as a PCI function (riscv-iommu-pci,
# Red Hat 1b36:0014) in front of the PCIe bus. Present on every boot for parity with the aarch64
# SMMU that is always on the machine; the kernel enumerates it, places its BAR, and brings it up
# (pci::initialize_iommu). Idle when no PCI disk is attached. Placed on the command line before the disk
# so it fronts the bus the virtio-blk-pci device joins.
#
# `g-stage=on` offers the Sv39x4 second stage and `intremap=on` the MSI page table, which the kernel
# uses together to give each device only its own interrupt identities (milestone 1068 (the kernel
# turns interrupt remapping on where an IOMMU offers it)). Both are QEMU's defaults today; they are
# spelled out so a change of default cannot quietly turn the remapping off and leave the
# forged-interrupt test skipping.
IOMMU="-device riscv-iommu-pci,intremap=on,g-stage=on"

# The CPU model (milestone 59). `rv64` is QEMU's MAXIMALIST riscv64 model: it turns on essentially
# every ratified extension QEMU implements, so a kernel that only ever ran here has never been told
# no by the emulator. The VisionFive 2's JH7110 is a SiFive U74, which is RV64GC, a much smaller
# machine than `rv64`, and every RISC-V result this project has was taken on the permissive one.
#
# Set NIFE_CPU to any model `qemu-system-riscv64 -cpu help` lists to narrow it: `sifive-u54` is
# the U74's family and the closest thing to the board, `rva22s64` and `rva23s64` are the RVA profile
# models, and `thead-c906` is a real shipped chip with real divergences (a hostile case on purpose).
#
# The default stays `rv64` so nothing that existed before this flag changes its meaning. See
# nifeos/record:notes/cpu-models.md, which records what each model did with the suite and the one divergence we
# found. **A narrower QEMU model is still QEMU**: it catches the ISA-and-CSR class of bug and says
# nothing about the JH7110's caches, memory map, or errata.
CPU="${NIFE_CPU:-rv64}"

# **NIFE_AIA=1 swaps the PLIC for the AIA** (milestone 1065 (MSI replaces the interrupt lines on
# aarch64 and riscv64)): `aia=aplic-imsic` gives every hart an IMSIC interrupt file and puts an
# APLIC in MSI delivery mode in front of the wired sources, so a PCI function gets an MSI vector of
# its own. The kernel reads which from the device tree
# (`machine_discovery::advanced_interrupt_architecture`). The default stays the PLIC, which every
# recorded measurement and the JH7110 have. Unset or 0 keeps it.
# Name: provisional.
case "${NIFE_AIA:-0}" in
    0) MACHINE="virt" ;;
    1) MACHINE="virt,aia=aplic-imsic" ;;
    *)
        echo "qemu-runner-riscv64: NIFE_AIA=$NIFE_AIA is not 0 or 1" >&2
        exit 1
        ;;
esac

# **EL0 semihosting only under coverage** (milestone 781 (measure kernel and service coverage under QEMU), part 3). Without it riscv64 gets no
# semihosting flag, so OpenSBI's generic platform does not take semihosting as its console on an
# ordinary boot. A coverage boot also lets an EL0 program open host files and run host commands
# with QEMU's privileges, so `userspace=on` is limited to `NIFE_COVERAGE_PROFILE`.
SEMIHOSTING=""
if [ -n "${NIFE_COVERAGE_PROFILE:-}" ]; then
    SEMIHOSTING="-semihosting-config enable=on,target=native,userspace=on"
fi

# shellcheck disable=SC2086  # $SEMIHOSTING, $IOMMU, $INITIAL_RAMDISK, $MMIO_MODERN, $DISK, $NET, $GPU, $SCREEN, $KBD, $USBKBD, $RNG, $NVME and $MON are deliberately word-split or empty
exec qemu-system-riscv64 \
    -machine "$MACHINE" \
    -cpu "$CPU" \
    -smp "$SMP" \
    -m "$MEMORY" \
    -bios default \
    -display none \
    -serial stdio \
    $SEMIHOSTING \
    -kernel "$ELF" \
    $IOMMU \
    $INITIAL_RAMDISK \
    ${KERNEL_WORDS:+-append "$KERNEL_WORDS"} \
    $MMIO_MODERN \
    $DISK \
    $NET \
    $GPU \
    $SCREEN \
    $KBD \
    $USBKBD \
    $RNG \
    $NVME \
    $MON \
    "$@"
