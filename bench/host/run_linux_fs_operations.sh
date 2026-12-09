#!/bin/sh
# The Linux side of milestone 1133 (filesystem operations on one ext4 volume, through nife and
# through Linux): boot a Linux guest under QEMU on a fresh copy of the volume image nife used, run
# `linux_fs_operations.rs` as its PID 1, and print what it measured.
#
#     sh bench/host/run_linux_fs_operations.sh <aarch64|x86_64|riscv64> <volume image> [runs]
#
# The image is the file disk nife's own bench boot attaches, saved as built before any boot writes
# to it (`NIFE_FILE_DISK_COPY=<path> script/bench --real --smp --release`). Each run starts from a
# byte-for-byte copy of it.
#
# **The guest matches nife's own QEMU line** for the architecture: the machine, the CPU model, the
# memory, the hart count (aarch64 four, x86_64 and riscv64 two) and a virtio-blk disk on a raw image
# file. One difference stays: nife's x86_64 runner puts its virtio devices behind an emulated IOMMU,
# and the Linux guest has none. The accelerator is whatever
# `ACCEL` says (default `tcg`, plain TCG on the wall clock); set it to `kvm` where the host runs the
# guest's own instruction set. A comparison is fair only when `ACCEL` is the accelerator the nife
# run used.
#
# **The kernel** is Alpine's `virt` netboot kernel (aarch64, x86_64) and Debian's stable riscv64
# kernel (Alpine has none), neither of which builds in ext4 or virtio-blk; the script lifts those modules out of `modloop-virt` and the guest loads
# them (`module_order.py`). Environment: WORK (scratch, default `target/fsops-linux`), CACHE
# (downloads, default `$HOME/.cache/nife-fsops`), KERNEL and MODLOOP to override the download.
# Needs: rustup targets `<arch>-unknown-linux-musl`, qemu-system-<arch>, curl, unsquashfs, cpio, gzip,
# python3. Machine-specific raw logs belong off-tree; this prints to stdout and writes them under
# `$WORK/<arch>-run-<n>.log`.
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
ARCH=${1:?architecture: aarch64, x86_64 or riscv64}
VOLUME=${2:?the pristine volume image}
RUNS=${3:-1}
WORK=${WORK:-$ROOT/target/fsops-linux}
CACHE=${CACHE:-$HOME/.cache/nife-fsops}
ACCEL=${ACCEL:-tcg}
ALPINE=${ALPINE:-v3.22}
. "$ROOT/helpers/qemu-path.sh"
mkdir -p "$WORK/$ARCH" "$CACHE/$ARCH"

case "$ARCH" in
aarch64)
    TARGET=aarch64-unknown-linux-musl
    QEMU=qemu-system-aarch64
    CONSOLE=ttyAMA0
    MODULES="virtio_mmio virtio_blk crc32c_generic ext4"
    # nife's TCG runner: gic-version=2, cortex-a72, 256M, 4 harts, virtio-blk-device (mmio).
    CPU=${CPU:-cortex-a72}
    MACHINE="virt,gic-version=2"
    DEVICE="-device virtio-blk-device,drive=hd0 -global virtio-mmio.force-legacy=false"
    [ "$ACCEL" = tcg ] || { MACHINE="virt,accel=$ACCEL,gic-version=3"; CPU=host; }
    SMP=${SMP:-4}
    ;;
x86_64)
    TARGET=x86_64-unknown-linux-musl
    QEMU=qemu-system-x86_64
    CONSOLE=ttyS0
    MODULES="virtio_pci virtio_blk crc32c_generic ext4"
    CPU=${CPU:-max}
    MACHINE="q35,accel=$ACCEL"
    DEVICE="-device virtio-blk-pci,drive=hd0,disable-legacy=on"
    SMP=${SMP:-2}
    ;;
riscv64)
    TARGET=riscv64gc-unknown-linux-musl
    QEMU=qemu-system-riscv64
    CONSOLE=ttyS0
    MODULES="virtio_mmio virtio_blk crc32c_generic ext4"
    CPU=${CPU:-rv64}
    MACHINE="virt"
    DEVICE="-device virtio-blk-device,drive=hd0 -global virtio-mmio.force-legacy=false -bios default"
    SMP=${SMP:-2}
    ;;
*) echo "unknown architecture $ARCH" >&2; exit 2 ;;
esac

rm -rf "$WORK/$ARCH/squash" "$WORK/$ARCH/iroot" && mkdir -p "$WORK/$ARCH/iroot/mods"
if [ "$ARCH" = riscv64 ]; then
    # Alpine has no riscv64 netboot kernel, so Debian's stable kernel stands in: its `linux-image`
    # package holds the kernel as an `Image` and its modules as `.ko.xz`, without the dependency
    # index, which `depmod` writes here.
    DEB=${DEB:-$CACHE/riscv64/linux-image.deb}
    [ -f "$DEB" ] || curl -sSL -o "$DEB" "${DEBIAN_KERNEL_URL:-https://deb.debian.org/debian/pool/main/l/linux/linux-image-6.12.117+deb13-riscv64_6.12.117-1_riscv64.deb}"
    rm -rf "$WORK/$ARCH/deb" && mkdir -p "$WORK/$ARCH/deb"
    dpkg-deb -x "$DEB" "$WORK/$ARCH/deb"
    ln -sfn usr/lib "$WORK/$ARCH/deb/lib"
    VERSION=$(ls "$WORK/$ARCH/deb/usr/lib/modules")
    /usr/sbin/depmod -b "$WORK/$ARCH/deb" "$VERSION"
    KERNEL=${KERNEL:-$(ls "$WORK/$ARCH"/deb/boot/vmlinux-*)}
    MODDIR="$WORK/$ARCH/deb/usr/lib/modules/$VERSION/"
else
    KERNEL=${KERNEL:-$CACHE/$ARCH/vmlinuz-virt}
    MODLOOP=${MODLOOP:-$CACHE/$ARCH/modloop-virt}
    BASE=https://dl-cdn.alpinelinux.org/alpine/$ALPINE/releases/$ARCH/netboot
    for f in "$KERNEL" "$MODLOOP"; do
        [ -f "$f" ] || curl -sSL -o "$f" "$BASE/$(basename "$f")"
    done
    unsquashfs -q -d "$WORK/$ARCH/squash" -f "$MODLOOP" >/dev/null
    MODDIR=$(dirname "$(ls "$WORK/$ARCH"/squash/modules/*/modules.dep)")/
fi

# The modules, decompressed, with the order they load in.
# shellcheck disable=SC2086
python3 -I "$HERE/module_order.py" "${MODDIR%/}" $MODULES | while read -r path; do
    out=$(basename "$path"); out=${out%.gz}; out=${out%.zst}; out=${out%.xz}
    case "$path" in
    *.gz) gzip -dc "${MODDIR}${path}" > "$WORK/$ARCH/iroot/mods/$out" ;;
    *.xz) xz -dc "${MODDIR}${path}" > "$WORK/$ARCH/iroot/mods/$out" ;;
    *.zst) zstd -dc "${MODDIR}${path}" > "$WORK/$ARCH/iroot/mods/$out" ;;
    *) cp "${MODDIR}${path}" "$WORK/$ARCH/iroot/mods/$out" ;;
    esac
    echo "$out" >> "$WORK/$ARCH/iroot/mods/order"
done

rustc -O --edition 2021 --target "$TARGET" -C target-feature=+crt-static \
    -C linker=rust-lld -C link-self-contained=yes "$HERE/linux_fs_operations.rs" \
    -o "$WORK/$ARCH/iroot/init"
( cd "$WORK/$ARCH/iroot" && find . | cpio -o -H newc 2>/dev/null ) > "$WORK/$ARCH/initramfs.cpio"

run=1
while [ "$run" -le "$RUNS" ]; do
    IMG="$WORK/$ARCH/volume-$run.img"
    cp "$VOLUME" "$IMG"
    echo "--- linux $ARCH run $run of $RUNS: $QEMU $MACHINE cpu $CPU smp $SMP ---"
    # shellcheck disable=SC2086
    "$ROOT/helpers/qemu-bounded.sh" "${BOUND:-900}" \
        "$QEMU" -machine "$MACHINE" -cpu "$CPU" -smp "$SMP" -m 256M \
        -kernel "$KERNEL" -initrd "$WORK/$ARCH/initramfs.cpio" \
        -append "console=$CONSOLE rdinit=/init panic=1 quiet loglevel=0" \
        -drive file="$IMG",if=none,format=raw,id=hd0 $DEVICE \
        -display none -serial stdio -no-reboot 2>&1 | tee "$WORK/$ARCH-run-$run.log" | grep '^linuxfs'
    rm -f "$IMG"
    run=$((run + 1))
done
