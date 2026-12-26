# The kernel's real entry on RISC-V, and the higher-half transition.
#
# OpenSBI (the -bios, in M-mode) hands the S-mode payload control at its PHYSICAL load address
# (0x8020_0000) per the Linux RISC-V boot protocol, with a0 = hart id and a1 = the device-tree
# pointer. The kernel is linked HIGH (link-riscv64.ld), so every absolute symbol is a high-half VA, but
# we are executing at low physical addresses with paging off. So, exactly like aarch64's boot.s:
#
#   1. use PC-relative addressing (`lla`) while paging is off, which yields correct PHYSICAL addresses
#      (the relative offset is the same whether symbols are linked high or low),
#   2. point satp at a boot table that maps the kernel both at its physical address (so this code
#      keeps executing across the `csrw satp`) and at its high-half alias,
#   3. jump to the high-half alias of ourselves, and only then touch absolute (high) symbols.
#
# This is the single sketchiest moment in the RISC-V port: if the boot table is wrong, the `csrw
# satp` fetches the next instruction through a broken mapping and the machine vanishes with no
# output. See nifeos/record:notes/riscv-port.md and arch/riscv64/mmu.rs (BOOT_PAGE_TABLE).

# CFI (call-frame information): see nifeos/record:notes/cfi-unwind.md. No directives on `_start` itself below:
# like kernel/src/arch/aarch64/image_header.s, it is a data structure (the RISC-V Image header)
# with one instruction grafted onto its front so the entry point can also be byte 0 of it; function
# directives on it would claim it is a function, which it is not. `_start_kernel` (the real code)
# gets them instead.

.section ".text.boot", "ax"
.global _start
_start:
    # The RISC-V Linux Image header (milestone 16a (real hardware), nifeos/record:notes/visionfive2.md). U-Boot's `booti` refuses
    # a payload without it, and QEMU never reads it (`-kernel` takes the ELF), so these 64 bytes are
    # what makes one kernel binary loadable by both. Layout per Linux's
    # Documentation/arch/riscv/boot-image-header.rst (header version 0.2); U-Boot checks exactly one
    # field, the u32 magic 0x05435352 ("RSC\x05") at offset 0x38 (u-boot arch/riscv/lib/image.c).
    #
    # code0/code1 are "executable code": the entry point is the header itself, so code0 jumps over
    # it. `j` may assemble compressed (2 bytes) under the C extension; the `.balign 8` absorbs
    # either width, so every field lands at its required offset.
    j       _start_kernel           # code0: jump over the header
    .word   0                       # code1
    .balign 8
    # text_offset: U-Boot relocates the image to ram_base + text_offset before jumping (verified in
    # arch/riscv/lib/image.c, mainline and StarFive's JH7110_VisionFive2_devel fork). THIS VALUE IS
    # AN EXCEPTION AND A FOOT GUN: Linux uses 0x200000, "2 MiB into RAM". We deliberately encode
    # 0x40200000 so that on the VisionFive 2 (DRAM base 0x4000_0000) booti places the image at
    # 0x8020_0000, the PHYS_START this kernel is linked for (link-riscv64.ld), which on QEMU virt is
    # DRAM base + 2 MiB. One linked address, both machines, no board relink; the cost is that this
    # header is wrong for any board whose RAM does not put 0x8020_0000 inside it. Revisit if the
    # kernel ever learns to run at an arbitrary load address. See nifeos/record:notes/visionfive2.md.
    .dword  0x40200000              # text_offset: image load offset from start of RAM
    .dword  __image_size            # image_size: runtime footprint incl. .bss and stacks (link script)
    .dword  0                       # flags: bit 0 = 0, little-endian
    .word   2                       # version 0.2: (major 0) << 16 | (minor 2)
    .word   0                       # res1
    .dword  0                       # res2
    .ascii  "RISCV\0\0\0"           # magic (u64, deprecated but still emitted by Linux)
    .ascii  "RSC\x05"               # magic2 (u32): the field bootloaders actually check
    .word   0                       # res3

.type _start_kernel, @function
_start_kernel:
    .cfi_startproc
    # No caller: OpenSBI jumps here directly, paging off, no stack yet. Spans through
    # `_start_high` below (one continuous flow, no `call`/`jalr` in between); see the file
    # header's CFI note.
    .cfi_undefined ra
    # a0 = hart id, a1 = DTB: both must survive to the high half, so the code below writes only t0-t5.

    # --- map the device tree's gigapage, when BOOT_PAGE_TABLE does not ---
    # The kernel reads the tree before its first print, at an address the firmware chose. Firmware
    # leaves stvec at its own address, so a fault on that read hangs the machine in silence or runs
    # this entry again. Only the gigapages holding the tree, high alias only, read-only: a leaf with
    # nothing behind it would leave what a speculative read reaches to physical memory attributes
    # this kernel cannot see. Two at most, because the tree is taken to be at most 2 MiB.
    #
    # A tree at or above 255 GiB is left out: the boot table's next entry is the device window. This
    # bound is one gigabyte above DIRECT_MAP_LIMIT on purpose. The boot table maps no thread stacks,
    # so a tree in that gigabyte is still readable here, and boot can refuse its RAM with a message.
    # board_th1520's leaves carry a memory type these do not, and it already maps all its RAM.
    lla     t0, BOOT_PAGE_TABLE
    li      t1, 256 * 8
    add     t0, t0, t1              # the high half: KERNEL_VA_BASE adds 256 to the index
    srli    t1, a1, 30              # the gigapage of the tree's first byte
    li      t2, 0x1fffff
    add     t2, a1, t2
    srli    t2, t2, 30              # the gigapage of its last possible byte
    li      t3, 255
1:  bgeu    t1, t3, 3f
    slli    t4, t1, 3
    add     t4, t4, t0
    ld      t5, 0(t4)
    bnez    t5, 2f
    slli    t5, t1, 28              # (gigapage << 30) >> 12 << 10: the leaf's PPN
    ori     t5, t5, 0x43            # V R A
    sd      t5, 0(t4)
2:  addi    t1, t1, 1
    bgeu    t2, t1, 1b
3:
    # --- turn Sv39 on ---
    # satp = (mode=8 (Sv39) << 60) | (physical PPN of the boot table). `lla` gives the table's real
    # physical address because we are running physically.
    lla     t0, BOOT_PAGE_TABLE
    srli    t0, t0, 12              # t0 = PPN = phys >> 12
    li      t1, 8 << 60             # Sv39 mode in satp[63:60]
    or      t0, t0, t1

    sfence.vma                      # drop any stale entries before the switch
    csrw    satp, t0                # paging ON. The identity gigapage keeps this PC valid.
    sfence.vma                      # make the new mapping take effect

    # --- jump to the high-half alias of _start_high ---
    # `lla` still yields a physical address (PC is still low); add KERNEL_VA_BASE to get the high VA,
    # which now translates (via the kernel gigapage) back to this same physical code.
    lla     t0, _start_high
    li      t1, 0xffffffc000000000  # KERNEL_VA_BASE (must match link-riscv64.ld and mmu.rs)
    add     t0, t0, t1
    jr      t0

_start_high:
    # Now executing at a high VA. From here every absolute symbol resolves correctly.
    la      sp, __stack_top         # the high boot stack

    # Zero .bss by hand (it occupies no bytes in the ELF). Both bounds are 8-byte aligned.
    la      t0, __bss_start
    la      t1, __bss_end
1:  bgeu    t0, t1, 2f
    sd      zero, 0(t0)
    addi    t0, t0, 8
    j       1b
2:

    # Stash the boot hart id (still in a0 from OpenSBI) before a0 becomes the kernel_main argument.
    # .bss was just zeroed, so this survives; the kernel reads it to learn which physical hart it is.
    la      t0, BOOT_HARTID
    sd      a0, 0(t0)

    # kernel_main(dtb): move the DTB (still in a1 from OpenSBI) into the first argument.
    mv      a0, a1
    call    kernel_main

    # kernel_main is `-> !`. If it ever returns, stop rather than run off into whatever follows.
3:  wfi
    j       3b
    .cfi_endproc
.size _start_kernel, . - _start_kernel

# The secondary-hart entry (SMP). SBI HSM `sbi_hart_start` (arch::psci_cpu_on) starts a hart HERE, at
# this PHYSICAL address, with paging off, in S-mode, a0 = its hart id and a1 = the opaque word core 0
# passed (this hart's high-VA stack top). The page tables already exist (core 0 built BOOT_PAGE_TABLE
# and the fine map), so we only replay the satp/high-half transition, exactly like `_start`, then jump
# to `secondary_main`. It adopts the fine map, sets its own trap vector and per-CPU state, and idles.
.global secondary_boot
.type secondary_boot, @function
secondary_boot:
    .cfi_startproc
    # No caller: SBI HSM starts a hart here directly, same reasoning as `_start_kernel`.
    .cfi_undefined ra
    # Turn Sv39 on via the boot table (same three steps as _start). a0 (hart id) and a1 (stack top)
    # must survive, so touch only t0/t1.
    lla     t0, BOOT_PAGE_TABLE
    srli    t0, t0, 12
    li      t1, 8 << 60
    or      t0, t0, t1
    sfence.vma
    csrw    satp, t0
    sfence.vma

    # Jump to the high-half alias of secondary_high.
    lla     t0, secondary_high
    li      t1, 0xffffffc000000000  # KERNEL_VA_BASE (must match link-riscv64.ld and mmu.rs)
    add     t0, t0, t1
    jr      t0

secondary_high:
    mv      sp, a1                  # the high-VA stack top core 0 passed as the opaque word
    # a0 still holds this hart's id; secondary_main(cpu_id) reads it as its first argument.
    call    secondary_main
    # secondary_main is `-> !`. If it ever returns, park rather than run on.
1:  wfi
    j       1b
    .cfi_endproc
.size secondary_boot, . - secondary_boot
