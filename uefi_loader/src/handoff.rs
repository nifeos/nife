//! **Building the handoff the kernel already knows how to read.**
//!
//! The kernel's `x86_64` boot handoff is PVH's `hvm_start_info`: one physical pointer to a
//! structure carrying the memory map, the ACPI root pointer and any loaded modules, decoded by
//! `machine_discovery::x86_64` and consumed by `arch::x86_64::machine`. So this loader synthesises
//! an `hvm_start_info` rather than inventing a UEFI handoff, and the kernel cannot tell which
//! loader started it: one structure, one decoder, one set of tests, and no second boot path to
//! diverge on hardware nobody can attach a debugger to (milestone 87 (the x86_64 bare-metal
//! machine); nifeos/record:notes/x86-uefi-boot.md).

//! # This module is the *writer* for `machine_discovery::x86_64`'s *reader*
//!
//! And the tests below say so literally: every encoder here is checked by decoding its output with
//! that crate. Neither side carries its own copy of the layout, which is the same rule
//! `moho_abi::byte_sink`, `grant_plan` and `moho_abi::clock` are held to.

//! # BUGS
//!
//! - **`EfiLoaderData` is reported as reserved and stays that way** (milestone 195 (finish the UEFI
//!   boot path) did not reclaim it): it holds the `hvm_start_info`, its memory map, the module
//!   list, the archive and the kernel image, so reclaiming it would let the allocator hand out the
//!   map it is reading. The cost is each one's page padding, measured at two memory sizes in
//!   nifeos/record:notes/x86-uefi-boot.md.
//! - **The map is passed through in firmware order, neither sorted nor coalesced.** UEFI promises
//!   neither, and `machine_discovery::x86_64`'s own `BUGS` records that its consumer is where such
//!   a check belongs.
//! - **The settle token reaches only the `x86_64` kernel.** [`cmdline`] writes
//!   `usb_settle_microseconds=<microseconds>` when the boot volume carried the settle file
//!   `\EFI\BOOT\usb_settle_microseconds.txt`, and the PVH handoff is the only UEFI handoff with a
//!   command line: aarch64 and riscv64 hand the kernel a device tree, whose `/chosen/bootargs`
//!   carries the loader digests and no settle word. A bench that needs a rung on those
//!   architectures waits on the device-tree path gaining the word (a scope gap under §19
//!   (architectural parity is a tenet)). A version 2 slot boot reads the settle file from the EFI
//!   system partition through the chooser, and a version 1 slot image started by the chooser reads
//!   none. Each gap fails toward the kernel default, never toward a wrong rung.

/// `hvm_start_info`, version 1: the size this loader always writes.
pub const START_INFO_LEN: usize = 56;

/// One `hvm_memmap_table_entry`.
pub const MEMMAP_ENTRY_LEN: usize = 24;

/// One `hvm_modlist_entry`.
pub const MODULE_ENTRY_LEN: usize = 32;

/// The magic at offset 0, and the value the kernel is handed in `eax`. "xEn3" little-endian.
pub const MAGIC: u32 = 0x336e_c578;

/// The structure version this loader writes. **1, not 0**, because version 0 stops before the
/// memory-map fields and a version-0 handoff means "this kernel cannot find its RAM here".
pub const VERSION: u32 = 1;

/// E820 type 1: ordinary RAM, the only kind a frame allocator may hand out.
pub(crate) const E820_RAM: u32 = 1;
/// E820 type 2: somebody else owns it.
pub(crate) const E820_RESERVED: u32 = 2;
/// E820 type 3: ACPI tables, reclaimable after they have been read.
pub(crate) const E820_ACPI_RECLAIMABLE: u32 = 3;
/// E820 type 4: ACPI non-volatile storage.
pub(crate) const E820_ACPI_NVS: u32 = 4;
/// E820 type 5: RAM the firmware found faulty.
pub(crate) const E820_UNUSABLE: u32 = 5;
/// E820 type 7: byte-addressable persistent memory.
pub(crate) const E820_PERSISTENT: u32 = 7;

/// **Translate one UEFI memory type into the E820 type PVH's map carries.**
///
/// The direction of every judgement call here is the same one
/// `machine_discovery::x86_64::MemoryKind::from_raw` documents for unknown types: **claiming less
/// RAM than exists costs a few megabytes, and claiming more corrupts something.** A UEFI type this
/// function has never heard of is reserved, not RAM.
pub const fn e820_kind(efi_type: u32) -> u32 {
    use r_efi::efi as t;
    match efi_type {
        t::CONVENTIONAL_MEMORY => E820_RAM,
        // **Boot-services memory is free RAM the moment `ExitBootServices` returns**, and the UEFI
        // specification says so rather than leaving it to be inferred: those two types describe the
        // firmware's own code and data for the boot phase, and the boot phase is over. Linux
        // reclaims them and so does every other UEFI loader; milestone 195 measured 26 MiB of a
        // 2 GiB machine here, and the same firmware wants nearly as much of a 256 MiB one.
        //
        // **The one thing that makes this safe is that nothing of ours is in them.** Every
        // allocation this loader makes asks for `LOADER_CODE` or `LOADER_DATA`, deliberately, and
        // those stay reserved below. A loader that had taken `AllocatePages` defaults would be
        // freeing its own handoff here.
        t::BOOT_SERVICES_CODE | t::BOOT_SERVICES_DATA => E820_RAM,
        // **And this loader's own code, dead by the time the kernel reads this map**: the PE image
        // the firmware loaded, whose embedded kernel and archive were copied OUT of it before
        // `ExitBootServices` (9 MiB for the tour build, 19 MiB for the test build, which a 256 MiB
        // machine cannot spare), and the one-shot mode-switch trampoline. `LOADER_DATA` is NOT
        // here, and the asymmetry is the mechanism: everything the kernel reads later asks for
        // `LOADER_DATA`, and only the trampoline asks for `LOADER_CODE`, because firmware sets the
        // execute-disable bit on data.
        t::LOADER_CODE => E820_RAM,
        t::ACPI_RECLAIM_MEMORY => E820_ACPI_RECLAIMABLE,
        t::ACPI_MEMORY_NVS => E820_ACPI_NVS,
        t::UNUSABLE_MEMORY => E820_UNUSABLE,
        t::PERSISTENT_MEMORY => E820_PERSISTENT,
        // Everything else, this loader's own allocations included. See this module's BUGS section
        // for what that still costs and why the rest of it is not a type question.
        _ => E820_RESERVED,
    }
}

/// The fields of `hvm_start_info` this loader fills in. Everything else is zero.
#[derive(Clone, Copy, Default)]
pub struct StartInfo {
    /// **The ACPI RSDP**, taken from the UEFI configuration table.
    ///
    /// This is the field that makes a UEFI boot different from a PVH one in a way the kernel can
    /// see. QEMU's PVH loader leaves it zero, so `arch::x86_64::machine::find_rsdp` falls back to
    /// scanning the BIOS area for `"RSD PTR "`; real firmware hands it over, so the non-zero path
    /// runs. Milestone 87's brief called that path out by name: it had never executed.
    pub rsdp: u64,
    /// Where the module list is, or 0 when there is no initial ramdisk.
    pub modules: u64,
    /// How many modules. 0 or 1 here.
    pub module_count: u32,
    /// Where the memory map is.
    pub memmap: u64,
    /// How many entries it has.
    pub memmap_entries: u32,
    /// **Where the NUL-terminated boot command line is**, or 0 when there is nothing to say. It
    /// carries `machine_discovery::framebuffer`'s description of the screen the firmware was
    /// drawing on (milestone 243 (a machine with no serial port)), so such a machine is not
    /// silent, and the other words [`cmdline`] lists. A command line rather than a new structure
    /// field, deliberately: `hvm_start_info` is Xen's format, versioned by Xen, and an appended
    /// field is a fork of somebody else's layout that looks exactly like the real thing to whoever
    /// reads it next.
    pub cmdline: u64,
}

impl StartInfo {
    /// Lay the structure out, little-endian, exactly as Xen's `start_info.h` specifies it.
    pub fn encode(&self) -> [u8; START_INFO_LEN] {
        let mut out = [0u8; START_INFO_LEN];
        put_u32(&mut out, 0, MAGIC);
        put_u32(&mut out, 4, VERSION);
        // offset 8: flags. Xen defines SecureBoot (bit 0) and SecureBootEnabled (bit 1); this
        // loader does not report them, because it does not verify anything and a flag claiming
        // otherwise would be a lie the kernel has no way to check.
        put_u32(&mut out, 12, self.module_count);
        put_u64(&mut out, 16, self.modules);
        put_u64(&mut out, 24, self.cmdline);
        put_u64(&mut out, 32, self.rsdp);
        put_u64(&mut out, 40, self.memmap);
        put_u32(&mut out, 48, self.memmap_entries);
        out
    }
}

/// Lay out one `hvm_memmap_table_entry`.
pub fn encode_memmap_entry(addr: u64, size: u64, kind: u32) -> [u8; MEMMAP_ENTRY_LEN] {
    let mut out = [0u8; MEMMAP_ENTRY_LEN];
    put_u64(&mut out, 0, addr);
    put_u64(&mut out, 8, size);
    put_u32(&mut out, 16, kind);
    out
}

/// Lay out one `hvm_modlist_entry`.
pub fn encode_module(addr: u64, size: u64) -> [u8; MODULE_ENTRY_LEN] {
    let mut out = [0u8; MODULE_ENTRY_LEN];
    put_u64(&mut out, 0, addr);
    put_u64(&mut out, 8, size);
    // offset 16: this module's own command line, and offset 24 is reserved. Neither is used.
    out
}

/// **How many bytes the kernel's boot command line may occupy**, NUL included: the one place the
/// line's vocabulary is added up, though its tokens belong to two crates.
///
/// `Framebuffer::MAXIMUM_BYTES` is the screen token; then a space and
/// `machine_discovery::framebuffer::SCREEN_HOLD`, which the `screen_hold` feature adds for
/// milestone 445 (the screen check stops sampling and starts asking), counted whether or not that
/// feature is on so a caller's buffer has one length rather than two; then
/// `boot_slot::cmdline::MAXIMUM_BYTES`, the slot token an installed machine's chooser writes and
/// every other boot leaves off; then [`SETTLE_MAXIMUM_BYTES`], the USB probe settle token a boot
/// volume file can ask for and every other boot leaves off; then the loader's two digests,
/// `measured_boot::loader_digests::MAXIMUM_BYTES`, which every boot with an archive carries.
pub const CMDLINE_LEN: usize = machine_discovery::framebuffer::Framebuffer::MAXIMUM_BYTES
    + 1
    + machine_discovery::framebuffer::SCREEN_HOLD.len()
    + 1
    + boot_slot::cmdline::MAXIMUM_BYTES
    + 1
    + boot_slot::medium::MAXIMUM_BYTES
    + 1
    + SETTLE_MAXIMUM_BYTES
    + 1
    + measured_boot::loader_digests::MAXIMUM_BYTES
    + 1;

/// The kernel command line token that names the USB host probe settle wait in microseconds, e.g.
/// `usb_settle_microseconds=2000`. The spelling must match the kernel reader's token, because the kernel
/// parses this token from the command line this module writes, and a second spelling here would
/// name a wait nothing reads.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/ultra-settle-ladder for the token the
/// kernel parses. Respelt to `usb_settle_microseconds=` under the architect ruling on
/// nifeos/nife#4943, 2026-12-14 (UTC), because `_us` does not follow the Units rule in
/// `design/naming.md` (the unit is spelled out). Considered `SETTLE_KEY` after
/// `boot_slot::cmdline::KEY`, and refused because the whole `usb_settle_microseconds=` is the
/// token the kernel reader scans the command line for.
pub const SETTLE_TOKEN: &str = "usb_settle_microseconds=";

/// The longest the settle token can be: [`SETTLE_TOKEN`] and ten digits, the width of a `u32` at
/// its largest.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/uefi-settle-token-forwarding.
pub const SETTLE_MAXIMUM_BYTES: usize = SETTLE_TOKEN.len() + 10;

/// **Parse the settle wait in microseconds from the boot volume file's contents**, or `None` when
/// the contents name no wait the loader may forward.
///
/// The file holds a plain value: ASCII whitespace at either end (the newline an editor adds, the
/// carriage return a FAT text edit leaves) is trimmed, and what remains must be non-empty, ASCII
/// digits only, at most ten of them, and no value past `u32::MAX`. Leading zeros name the same
/// wait as the value without them. Anything else, an empty file, a sign, a second number, or a
/// number past `u32::MAX`, is `None`, and the caller forwards no token, which leaves the kernel
/// at its default. The digits only rule is the injection boundary: no file content can put a
/// second word on the command line, because [`encode_settle_microseconds`] writes the parsed
/// number back in decimal rather than copying the file.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/uefi-settle-token-forwarding.
pub fn parse_settle_microseconds(contents: &[u8]) -> Option<u32> {
    let digits = contents.trim_ascii();
    if digits.is_empty() || digits.len() > 10 {
        return None;
    }
    let mut value: u32 = 0;
    for &byte in digits {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
    }
    Some(value)
}

/// **Write the settle token for `value` microseconds into `out`**, returning its length, or 0
/// when `out` is shorter than [`SETTLE_MAXIMUM_BYTES`]. Zero rather than a panic, for
/// `boot_slot::cmdline::encode`'s reason: the caller is a bootloader, and a line without the
/// token leaves the kernel at its default wait. The value is written in decimal from the number,
/// never copied from the file it was parsed from, so the output holds digits and nothing else
/// after the `=`.
///
/// Name: provisional, minted 2026-12-14 (UTC) by lane/uefi-settle-token-forwarding.
pub fn encode_settle_microseconds(value: u32, out: &mut [u8]) -> usize {
    if out.len() < SETTLE_MAXIMUM_BYTES {
        return 0;
    }
    out[..SETTLE_TOKEN.len()].copy_from_slice(SETTLE_TOKEN.as_bytes());
    let mut digits = [0u8; 10];
    let mut n = 0usize;
    let mut left = value;
    loop {
        digits[n] = b'0' + (left % 10) as u8;
        left /= 10;
        n += 1;
        if left == 0 {
            break;
        }
    }
    for i in 0..n {
        out[SETTLE_TOKEN.len() + i] = digits[n - 1 - i];
    }
    SETTLE_TOKEN.len() + n
}

/// **Write the kernel's boot command line**, NUL-terminated; returns its length without the NUL,
/// or 0 when there is nothing to say (no screen, no chooser, no archive) and the caller writes
/// none. Up to six words, in order: the screen (milestone 243; `None` with no graphics output);
/// the slot key `boot_slot::cmdline::KEY` and a digit, **only** when a chooser started this image;
/// `boot_slot::medium::NVME` when this boot came from the NVMe disk; `SCREEN_HOLD` under the
/// `screen_hold` feature; [`SETTLE_TOKEN`] and a decimal number, **only** when the boot volume
/// carried a settle file naming one (`settle_microseconds`, parsed by
/// [`parse_settle_microseconds`]); and `loader_digests`, the two digest words from
/// `embedded::LOADER_DIGESTS` on an embedded boot and from the version 2 header on a slot boot
/// (`measured_boot::loader_digests`, milestone 695 (the kernel trusts two digests handed to it by
/// the loader)), empty with no archive. Written here so a host test reads it back with the
/// kernel's own parsers; nifeos/record:notes/x86-uefi-boot/loader-design.md has each word's
/// contract.
///
/// # Panics
/// If `out` is shorter than [`CMDLINE_LEN`], or `loader_digests` is longer than the two words.
#[must_use]
pub fn cmdline(
    screen: Option<&machine_discovery::framebuffer::Framebuffer>,
    from_slot: Option<u8>,
    on_nvme: bool,
    settle_microseconds: Option<u32>,
    loader_digests: &str,
    out: &mut [u8],
) -> usize {
    assert!(out.len() >= CMDLINE_LEN, "cmdline needs CMDLINE_LEN bytes");
    assert!(
        loader_digests.len() <= measured_boot::loader_digests::MAXIMUM_BYTES,
        "the digest words are longer than the two words"
    );
    #[allow(unused_mut)]
    let mut n = 0usize;

    if let Some(screen) = screen {
        n += screen.encode(out);
    }

    if let Some(slot) = from_slot {
        let at = if n == 0 {
            n
        } else {
            out[n] = b' ';
            n + 1
        };
        let written = boot_slot::cmdline::encode(slot, &mut out[at..]);
        // Zero means the number did not fit a digit, which no two-slot disk produces. Leaving the
        // separator off rather than writing a dangling space keeps the line exactly what the
        // parsers see.
        if written > 0 {
            n = at + written;
        }
    }

    if on_nvme {
        n = separate(out, n);
        n += boot_slot::medium::encode_nvme(&mut out[n..]);
    }

    #[cfg(feature = "screen_hold")]
    {
        n = separate(out, n);
        let word = machine_discovery::framebuffer::SCREEN_HOLD.as_bytes();
        out[n..n + word.len()].copy_from_slice(word);
        n += word.len();
    }

    if let Some(value) = settle_microseconds {
        let at = separate(out, n);
        let written = encode_settle_microseconds(value, &mut out[at..]);
        // Zero only when the buffer could not hold the token, which a `CMDLINE_LEN` buffer
        // always can; advancing only on a write keeps a short buffer's line to the words before
        // this one, with no dangling separator inside the returned length.
        if written > 0 {
            n = at + written;
        }
    }

    if !loader_digests.is_empty() {
        n = separate(out, n);
        out[n..n + loader_digests.len()].copy_from_slice(loader_digests.as_bytes());
        n += loader_digests.len();
    }

    if n == 0 {
        return 0;
    }
    out[n] = 0;
    n
}

/// **The two digest words for a version 2 slot's header**, encoded into `out`: the progenitor
/// digest and the base digest the chooser copies to the command line. Returns 0 when `out` is
/// shorter than `measured_boot::loader_digests::MAXIMUM_BYTES`. It computes no digest.
///
/// # Examples
///
/// ```
/// use boot_slot::members::{Member, MemberHeader, MemberTag};
/// use uefi_loader::handoff::slot_digest_words;
///
/// let header = MemberHeader {
///     members: MemberTag::ALL.map(|tag| Member {
///         tag,
///         offset: 4096,
///         length: 1,
///         digest: [0; 32],
///     }),
///     progenitor: [1; 32],
///     base: [2; 32],
/// };
/// let mut out = [0u8; measured_boot::loader_digests::MAXIMUM_BYTES];
/// let n = slot_digest_words(&header, &mut out);
/// let words = core::str::from_utf8(&out[..n]).unwrap();
/// let parsed = measured_boot::loader_digests::parse(words).unwrap();
/// assert_eq!(parsed.progenitor, [1; 32]);
/// assert_eq!(parsed.base, [2; 32]);
/// ```
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5442-chooser-version-2-slot.
pub fn slot_digest_words(header: &boot_slot::members::MemberHeader, out: &mut [u8]) -> usize {
    let digests = measured_boot::loader_digests::LoaderDigests {
        progenitor: header.progenitor,
        base: header.base,
    };
    measured_boot::loader_digests::encode(&digests, out)
}

/// **Do `bytes` hash to the member's digest?** True only when `measured_boot::sha256(bytes)`
/// equals `member.digest`.
///
/// # Examples
///
/// ```
/// use boot_slot::members::{Member, MemberTag};
/// use uefi_loader::handoff::slot_member_matches;
///
/// let bytes = b"a member";
/// let member = Member {
///     tag: MemberTag::Kernel,
///     offset: 4096,
///     length: bytes.len() as u64,
///     digest: measured_boot::sha256(bytes),
/// };
/// assert!(slot_member_matches(&member, bytes));
/// assert!(!slot_member_matches(&member, b"a membeR"));
/// ```
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5442-chooser-version-2-slot.
pub fn slot_member_matches(member: &boot_slot::members::Member, bytes: &[u8]) -> bool {
    measured_boot::sha256(bytes) == member.digest
}

/// The space between two words of the command line: written at `n` when a word precedes it, and
/// never before the first word, since the kernel's parsers read the line as written. Returns where
/// the next word starts.
fn separate(out: &mut [u8], n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    out[n] = b' ';
    n + 1
}

fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use machine_discovery::x86_64 as pvh;

    use super::*;

    /// **The command line the kernel reads back is the one this wrote**, whichever build produced
    /// it, which is this module's rule applied to the one field that is not a fixed-width number.
    ///
    /// The package turns `screen_hold` on for its own tests (a dev-dependency on itself, see
    /// `Cargo.toml`), so the assertion below covers the gate's build; the screen token is asserted
    /// either way, because it is the half no build may lose.
    #[test]
    fn the_kernel_reads_back_the_command_line_this_writes() {
        use machine_discovery::framebuffer::{Framebuffer, PixelOrder, has_screen_hold};

        let screen = Framebuffer {
            base: 0x8000_0000,
            width: 1280,
            height: 800,
            stride: 5120,
            order: PixelOrder::Bgrx,
        };
        let mut out = [0u8; CMDLINE_LEN];
        let n = cmdline(Some(&screen), None, false, None, "", &mut out);
        assert_eq!(
            out[n], 0,
            "the line is NUL-terminated at the length returned"
        );
        let line = core::str::from_utf8(&out[..n]).expect("the writer emits ASCII");
        assert_eq!(
            Framebuffer::parse(line),
            Some(screen),
            "the kernel's own parser reads the screen back"
        );
        assert_eq!(
            has_screen_hold(line),
            cfg!(feature = "screen_hold"),
            "the hold token is present exactly when the feature that writes it is on"
        );
    }

    /// The point of every test in this file: what this loader **writes** is decoded by the crate
    /// the kernel **reads** with, so the two cannot drift apart without a host test failing in
    /// milliseconds.
    #[test]
    fn what_the_loader_writes_is_what_the_kernel_reads() {
        let info = StartInfo {
            rsdp: 0x7fee_0014,
            modules: 0x0100_0000,
            module_count: 1,
            memmap: 0x0100_1000,
            memmap_entries: 42,
            cmdline: 0x0100_2000,
        };
        let decoded =
            pvh::BootInfo::parse(&info.encode()).expect("the kernel's decoder accepts it");

        assert_eq!(
            decoded.version, 1,
            "version 0 has no memory-map fields at all"
        );
        assert_eq!(decoded.rsdp, 0x7fee_0014);
        assert_eq!(decoded.modules, 0x0100_0000);
        assert_eq!(decoded.module_count, 1);
        assert_eq!(decoded.memmap, 0x0100_1000);
        assert_eq!(decoded.memmap_entries, 42);
        assert_eq!(
            decoded.cmdline, 0x0100_2000,
            "the field milestone 243 started writing, and offset 24 is the only place it can be"
        );
    }

    /// **The whole of milestone 243's handoff, end to end, in one host test.** The loader describes
    /// a screen, encodes it into the command line, writes the command line's address into the
    /// structure, and the kernel's own decoder gets the pointer back out. Everything except the
    /// physical memory the pointer names is exercised here, in milliseconds, on a machine with no
    /// framebuffer at all.
    #[test]
    fn a_screen_survives_the_whole_handoff() {
        use machine_discovery::framebuffer::{Framebuffer, PixelOrder};

        let screen = Framebuffer {
            base: 0x8000_0000,
            width: 800,
            height: 600,
            stride: 3200,
            order: PixelOrder::Bgrx,
        };
        // The loader's own buffer, at the address it would have allocated for it.
        let mut line = [0u8; Framebuffer::MAXIMUM_BYTES];
        let written = screen.encode(&mut line);

        let info = StartInfo {
            cmdline: 0x0200_0000,
            ..StartInfo::default()
        };
        let decoded = pvh::BootInfo::parse(&info.encode()).expect("a valid structure");
        assert_eq!(decoded.cmdline, 0x0200_0000);

        // What the kernel does once it has followed that pointer.
        let text = core::str::from_utf8(&line[..written]).expect("ASCII");
        assert_eq!(Framebuffer::parse(text), Some(screen));
    }

    /// **The slot number survives the handoff on a machine with no screen**, which is the shape
    /// this line could not carry before: the caller used to write no command line at all when
    /// there was no framebuffer, so a serial-only installed machine would have reached its kernel
    /// with nothing to confirm and reverted every upgrade.
    #[test]
    fn a_slot_number_reaches_the_kernel_with_or_without_a_screen() {
        use machine_discovery::framebuffer::{Framebuffer, PixelOrder};

        let screen = Framebuffer {
            base: 0x8000_0000,
            width: 800,
            height: 600,
            stride: 3200,
            order: PixelOrder::Bgrx,
        };

        for with_screen in [None, Some(&screen)] {
            for slot in [0u8, 1] {
                let mut out = [0u8; CMDLINE_LEN];
                let n = cmdline(with_screen, Some(slot), true, None, "", &mut out);
                assert_eq!(out[n], 0, "NUL-terminated at the length returned");
                let line = core::str::from_utf8(&out[..n]).expect("ASCII");
                assert_eq!(
                    boot_slot::cmdline::parse(line),
                    Some(slot),
                    "the kernel's own parser reads the slot back from {line:?}"
                );
                assert_eq!(
                    Framebuffer::parse(line),
                    with_screen.copied(),
                    "and the screen token is untouched by the one beside it"
                );
            }
        }
    }

    /// **Every word on the line is separated by exactly one space, and none leads or trails.**
    /// Milestone 326 (turn a mutation score upward), 2026-09-24: a slot the token cannot spell (past one digit) and a build whose
    /// only word is the hold token were the two ways to a stray space, and neither was asserted.
    #[test]
    fn no_word_is_written_with_a_stray_space() {
        use machine_discovery::framebuffer::{Framebuffer, PixelOrder, SCREEN_HOLD};

        let screen = Framebuffer {
            base: 0x8000_0000,
            width: 800,
            height: 600,
            stride: 3200,
            order: PixelOrder::Bgrx,
        };
        let line = |screen: Option<&Framebuffer>, slot: Option<u8>| {
            let mut out = [0u8; CMDLINE_LEN];
            let n = cmdline(screen, slot, false, None, "", &mut out);
            String::from_utf8(out[..n].to_vec()).unwrap()
        };
        let hold = if cfg!(feature = "screen_hold") {
            format!(" {SCREEN_HOLD}")
        } else {
            String::new()
        };
        assert_eq!(
            line(Some(&screen), Some(10)),
            format!("screen=0x80000000,800,600,3200,bgrx{hold}"),
            "slot 10 has no token, and leaves no space behind"
        );
        if cfg!(feature = "screen_hold") {
            assert_eq!(
                line(None, None),
                SCREEN_HOLD,
                "the hold token alone, unindented"
            );
        }
    }

    /// **A boot with nothing to say writes no command line**, so an ordinary `-kernel` boot and a
    /// stick are byte-for-byte what they were before the slot token existed.
    ///
    /// Skipped under `screen_hold`, which is a build that always has a word to write; the feature
    /// is one gate's and never a machine's.
    #[test]
    #[cfg(not(feature = "screen_hold"))]
    fn no_screen_and_no_chooser_is_an_empty_line_rather_than_a_blank_one() {
        let mut out = [0xAAu8; CMDLINE_LEN];
        assert_eq!(cmdline(None, None, false, None, "", &mut out), 0);
        assert_eq!(out[0], 0xAA, "nothing was written, not even a terminator");
    }

    /// The boot medium reaches the kernel's own parser, and a stick's line does not carry it: the
    /// second half is G2 of the live stick proposal, since without the token the kernel leaves the
    /// internal disk alone.
    #[test]
    fn the_boot_medium_is_on_the_line_only_for_a_boot_from_the_nvme_disk() {
        for (slot, on_nvme) in [(None, true), (Some(0), true), (None, false)] {
            let mut out = [0u8; CMDLINE_LEN];
            let n = cmdline(None, slot, on_nvme, None, "", &mut out);
            let line = core::str::from_utf8(&out[..n]).expect("ASCII");
            assert_eq!(boot_slot::medium::is_nvme(line), on_nvme, "{line:?}");
            assert_eq!(boot_slot::cmdline::parse(line), slot, "{line:?}");
            // No separator before the first token or after the last.
            assert_eq!(line.trim(), line, "{line:?}");
        }
    }

    /// The two digest words for an archive, as the build embeds them.
    fn the_two_words() -> std::string::String {
        let digests = measured_boot::loader_digests::LoaderDigests {
            progenitor: measured_boot::sha256(b"progenitor"),
            base: measured_boot::sha256(b"program_measurements"),
        };
        let mut out = [0u8; measured_boot::loader_digests::MAXIMUM_BYTES];
        let n = measured_boot::loader_digests::encode(&digests, &mut out);
        std::string::String::from_utf8(out[..n].to_vec()).expect("ASCII")
    }

    /// **The kernel reads the loader's two digests back out of the line this writes**, alone and
    /// beside every other word, with the kernel's own parsers, and the other words still read.
    #[test]
    fn the_kernel_reads_back_the_two_digests_this_writes() {
        use machine_discovery::framebuffer::{Framebuffer, PixelOrder};

        let words = the_two_words();
        let want = measured_boot::loader_digests::parse(&words).expect("the words parse");
        let screen = Framebuffer {
            base: 0x8000_0000,
            width: 800,
            height: 600,
            stride: 3200,
            order: PixelOrder::Bgrx,
        };
        for (with_screen, slot, on_nvme) in [
            (None, None, false),
            (Some(&screen), None, false),
            (Some(&screen), Some(1), true),
            (None, Some(0), true),
        ] {
            let mut out = [0u8; CMDLINE_LEN];
            let n = cmdline(with_screen, slot, on_nvme, None, &words, &mut out);
            assert!(n > 0);
            let line = core::str::from_utf8(&out[..n]).expect("ASCII");
            assert_eq!(
                measured_boot::loader_digests::parse(line),
                Ok(want),
                "{line:?}"
            );
            assert_eq!(boot_slot::cmdline::parse(line), slot, "{line:?}");
            assert_eq!(boot_slot::medium::is_nvme(line), on_nvme, "{line:?}");
            assert_eq!(line.trim(), line, "{line:?}");
        }
    }

    /// **The settle file holds a plain digits value**, the ladder included: 0 is a wait of
    /// nothing, and the line ending an editor leaves at the end of the file is not part of the
    /// value.
    #[test]
    fn the_settle_file_parses_every_rung_and_an_editor_line_ending() {
        assert_eq!(parse_settle_microseconds(b"0"), Some(0));
        assert_eq!(parse_settle_microseconds(b"500"), Some(500));
        assert_eq!(parse_settle_microseconds(b"1000"), Some(1000));
        assert_eq!(parse_settle_microseconds(b"2000"), Some(2000));
        assert_eq!(parse_settle_microseconds(b"500\n"), Some(500));
        assert_eq!(parse_settle_microseconds(b"500\r\n"), Some(500));
        assert_eq!(parse_settle_microseconds(b" 500 \t"), Some(500));
        assert_eq!(parse_settle_microseconds(b"000500"), Some(500));
        assert_eq!(parse_settle_microseconds(b"4294967295"), Some(u32::MAX));
    }

    /// **A settle file that is not digits only names no wait**, so the caller forwards no token
    /// and the kernel keeps its default. The last cases are the injection shape: a second word
    /// in the file, or the token itself written out in the file, parses to nothing because a
    /// value is carried as a number and written back as a number.
    #[test]
    fn a_settle_file_that_is_not_digits_only_parses_to_nothing() {
        let cases: &[&[u8]] = &[
            b"",
            b"   \n",
            b"abc",
            b"12x",
            b"x12",
            b"-500",
            b"+500",
            b"500 600",
            b"500\n600",
            b"5.0",
            b"0x500",
            b"4294967296",
            b"9999999999",
            b"usb_settle_microseconds=500",
            b"500\0",
            // Arabic-Indic digits for 500 are bytes, not ASCII digits.
            "٥٠٠".as_bytes(),
        ];
        for contents in cases {
            assert_eq!(parse_settle_microseconds(contents), None, "{contents:?}");
        }
    }

    /// The token is the key, an `=`, and the number in decimal, and a buffer too short for the
    /// longest token holds nothing rather than a cut token.
    #[test]
    fn the_settle_token_is_the_number_in_decimal_and_nothing_else() {
        for (value, want) in [
            (0u32, "usb_settle_microseconds=0"),
            (500, "usb_settle_microseconds=500"),
            (2000, "usb_settle_microseconds=2000"),
            (u32::MAX, "usb_settle_microseconds=4294967295"),
        ] {
            let mut out = [0u8; SETTLE_MAXIMUM_BYTES];
            let n = encode_settle_microseconds(value, &mut out);
            assert_eq!(&out[..n], want.as_bytes());
        }
        let mut short = [0u8; SETTLE_MAXIMUM_BYTES - 1];
        assert_eq!(encode_settle_microseconds(0, &mut short), 0);
    }

    /// **Every rung reaches the line as exactly one word**, parsed from the file form an
    /// operator edits, beside the screen, slot, medium and digest words, and every other
    /// parser still reads its word back. A settle of 0 is a word carrying 0, not a missing
    /// word: `Some(0)` and `None` differ on this line as they differ in the kernel, where 0
    /// means no wait and absent means the default wait.
    #[test]
    fn every_settle_rung_is_one_word_on_the_line_and_the_other_words_still_read() {
        use machine_discovery::framebuffer::{Framebuffer, PixelOrder};

        let words = the_two_words();
        let want = measured_boot::loader_digests::parse(&words).expect("the words parse");
        let screen = Framebuffer {
            base: 0x8000_0000,
            width: 800,
            height: 600,
            stride: 3200,
            order: PixelOrder::Bgrx,
        };
        for value in [0u32, 500, 1000, 2000] {
            let parsed = parse_settle_microseconds(format!("{value}\r\n").as_bytes())
                .expect("the file form parses");
            let mut out = [0u8; CMDLINE_LEN];
            let n = cmdline(Some(&screen), Some(1), true, Some(parsed), &words, &mut out);
            assert_eq!(out[n], 0, "NUL-terminated at the length returned");
            let line = core::str::from_utf8(&out[..n]).expect("ASCII");
            let token = format!("usb_settle_microseconds={value}");
            assert!(
                line.split_ascii_whitespace().any(|w| w == token),
                "{line:?} carries {token:?}"
            );
            assert_eq!(line.matches(SETTLE_TOKEN).count(), 1, "{line:?}");
            assert_eq!(
                measured_boot::loader_digests::parse(line),
                Ok(want),
                "{line:?}"
            );
            assert_eq!(boot_slot::cmdline::parse(line), Some(1), "{line:?}");
            assert!(boot_slot::medium::is_nvme(line), "{line:?}");
            assert_eq!(Framebuffer::parse(line), Some(screen), "{line:?}");
            assert_eq!(line.trim(), line, "{line:?}");
            assert!(!line.contains("  "), "{line:?}");
        }
        // Absent is no settle word at all, and the rest of the line is unchanged.
        let mut out = [0u8; CMDLINE_LEN];
        let n = cmdline(Some(&screen), Some(1), true, None, &words, &mut out);
        let line = core::str::from_utf8(&out[..n]).expect("ASCII");
        assert!(!line.contains(SETTLE_TOKEN), "{line:?}");
    }

    /// **A settle word alone is the whole line** on a boot with no screen, no chooser and no
    /// archive: the word does not wait for a framebuffer to exist before it can reach the
    /// kernel. Skipped under `screen_hold`, which always has a word of its own, as the empty
    /// line test above is.
    #[test]
    #[cfg(not(feature = "screen_hold"))]
    fn a_settle_word_alone_is_the_whole_line() {
        let mut out = [0u8; CMDLINE_LEN];
        let n = cmdline(None, None, false, Some(0), "", &mut out);
        assert_eq!(&out[..n], b"usb_settle_microseconds=0");
        assert_eq!(out[n], 0);
    }

    /// **The kernel reads the whole of the longest line**: its bound, `MAXIMUM_CMDLINE` in
    /// `kernel/src/arch/x86_64/machine.rs`, is 512 bytes, and a line cut short there would lose the
    /// digests, which come last.
    #[test]
    fn the_longest_line_fits_what_the_kernel_reads() {
        const { assert!(CMDLINE_LEN <= 512) }
    }

    /// **Every token this writer can emit fits [`CMDLINE_LEN`]**, asserted rather than added up by
    /// a reader, because the constant is the one place the line's vocabulary is summed and the
    /// tokens belong to two different crates.
    #[test]
    fn the_longest_line_this_writer_can_produce_fits_its_own_buffer() {
        use machine_discovery::framebuffer::{Framebuffer, PixelOrder};

        // The widest screen token this encoder can produce, by the fields that are printed in
        // full: the assertion is against `MAXIMUM_BYTES`, which is that crate's own claim.
        let screen = Framebuffer {
            base: u64::MAX,
            width: u32::MAX,
            height: u32::MAX,
            stride: u32::MAX,
            order: PixelOrder::Bgrx,
        };
        let mut out = [0u8; CMDLINE_LEN];
        let n = cmdline(
            Some(&screen),
            Some(9),
            true,
            Some(u32::MAX),
            &the_two_words(),
            &mut out,
        );
        assert!(
            n < CMDLINE_LEN,
            "{n} bytes and a NUL must fit {CMDLINE_LEN}"
        );
        assert_eq!(out[n], 0);
        // Nothing is left over that nobody accounted for: every token but the screen's counts at
        // its exact length, the screen's at that crate's own rounded-up `MAXIMUM_BYTES`, and the NUL
        // once. The line above carries `screen-hold`, because Cargo.toml's self-dependency builds
        // this package's tests with that feature on.
        let screen_len = screen.encode(&mut [0u8; Framebuffer::MAXIMUM_BYTES]);
        assert_eq!(
            CMDLINE_LEN,
            n + (Framebuffer::MAXIMUM_BYTES - screen_len) + 1,
            "CMDLINE_LEN is the sum of its tokens and the NUL"
        );
    }

    /// The two crates agree on the structure's length, which is the fact that would silently break
    /// if either side gained a field.
    #[test]
    fn the_two_sides_agree_on_the_entry_sizes() {
        assert_eq!(MEMMAP_ENTRY_LEN, pvh::MEMMAP_ENTRY_LEN);
        assert_eq!(MODULE_ENTRY_LEN, pvh::MODULE_ENTRY_LEN);
        assert_eq!(MAGIC, pvh::MAGIC);
    }

    #[test]
    fn a_memory_map_entry_round_trips_through_the_kernels_decoder() {
        let bytes = encode_memmap_entry(0x10_0000, 0x0fe0_0000, E820_RAM);
        let entry = pvh::memory_entry(&bytes, 0).expect("one entry, in bounds");
        assert_eq!(entry.addr, 0x10_0000);
        assert_eq!(entry.size, 0x0fe0_0000);
        assert_eq!(entry.kind, pvh::MemoryKind::Ram);
        assert!(entry.is_usable_ram());
    }

    /// Indexing works across a *pair* of entries, which is what catches a stride mistake that a
    /// one-entry map cannot: the same trap `machine_discovery`'s own module tests call out.
    #[test]
    fn a_two_entry_map_strides_correctly() {
        let mut bytes = [0u8; MEMMAP_ENTRY_LEN * 2];
        bytes[..MEMMAP_ENTRY_LEN].copy_from_slice(&encode_memmap_entry(0, 0x1000, E820_RESERVED));
        bytes[MEMMAP_ENTRY_LEN..]
            .copy_from_slice(&encode_memmap_entry(0x10_0000, 0x2000, E820_RAM));

        assert_eq!(pvh::memory_entry(&bytes, 0).unwrap().addr, 0);
        assert_eq!(pvh::memory_entry(&bytes, 1).unwrap().addr, 0x10_0000);
        assert!(!pvh::memory_entry(&bytes, 0).unwrap().is_usable_ram());
        assert!(pvh::memory_entry(&bytes, 1).unwrap().is_usable_ram());
        assert!(
            pvh::memory_entry(&bytes, 2).is_none(),
            "past the end is None"
        );
    }

    #[test]
    fn a_module_entry_round_trips_through_the_kernels_decoder() {
        let bytes = encode_module(0x0200_0000, 4_400_000);
        let module = pvh::module(&bytes, 0).expect("one module, in bounds");
        assert_eq!(module.addr, 0x0200_0000);
        assert_eq!(module.size, 4_400_000);
    }

    /// The classification, stated as a table so a reader can check it against the UEFI
    /// specification without reading the `match`.
    #[test]
    fn every_uefi_memory_type_lands_where_it_should() {
        use r_efi::efi as t;
        assert_eq!(e820_kind(t::CONVENTIONAL_MEMORY), E820_RAM);
        assert_eq!(e820_kind(t::ACPI_RECLAIM_MEMORY), E820_ACPI_RECLAIMABLE);
        assert_eq!(e820_kind(t::ACPI_MEMORY_NVS), E820_ACPI_NVS);
        assert_eq!(e820_kind(t::UNUSABLE_MEMORY), E820_UNUSABLE);
        assert_eq!(e820_kind(t::PERSISTENT_MEMORY), E820_PERSISTENT);

        // Free the moment `ExitBootServices` returns (milestone 195), and asserted beside the
        // loader's own types below so the pair reads as the one decision it is.
        assert_eq!(e820_kind(t::BOOT_SERVICES_CODE), E820_RAM);
        assert_eq!(e820_kind(t::BOOT_SERVICES_DATA), E820_RAM);
        assert_eq!(e820_kind(t::LOADER_CODE), E820_RAM);

        for reserved in [
            t::RESERVED_MEMORY_TYPE,
            t::LOADER_DATA,
            t::RUNTIME_SERVICES_CODE,
            t::RUNTIME_SERVICES_DATA,
            t::MEMORY_MAPPED_IO,
            t::MEMORY_MAPPED_IO_PORT_SPACE,
            t::PAL_CODE,
        ] {
            assert_eq!(e820_kind(reserved), E820_RESERVED, "type {reserved}");
        }
    }

    /// The direction of the unknown-type default, asserted rather than left to the reader: a type
    /// UEFI adds after this was written must not become RAM by accident.
    #[test]
    fn a_memory_type_this_loader_has_never_heard_of_is_not_ram() {
        assert_eq!(e820_kind(0xdead_beef), E820_RESERVED);
        assert_eq!(e820_kind(u32::MAX), E820_RESERVED);
    }

    #[test]
    fn slot_digest_words_round_trip_through_the_kernels_parser() {
        let header = boot_slot::members::MemberHeader {
            members: boot_slot::members::MemberTag::ALL.map(|tag| boot_slot::members::Member {
                tag,
                offset: 4096,
                length: 1,
                digest: [0; 32],
            }),
            progenitor: measured_boot::sha256(b"progenitor"),
            base: measured_boot::sha256(b"program_measurements"),
        };
        let mut out = [0u8; measured_boot::loader_digests::MAXIMUM_BYTES];
        let n = slot_digest_words(&header, &mut out);
        assert_eq!(n, measured_boot::loader_digests::MAXIMUM_BYTES);
        let words = core::str::from_utf8(&out[..n]).expect("ASCII");
        let parsed = measured_boot::loader_digests::parse(words).expect("the words parse");
        assert_eq!(parsed.progenitor, header.progenitor);
        assert_eq!(parsed.base, header.base);

        let mut short = [0xAAu8; measured_boot::loader_digests::MAXIMUM_BYTES - 1];
        assert_eq!(slot_digest_words(&header, &mut short), 0);
        assert!(
            short.iter().all(|b| *b == 0xAA),
            "a short buffer is untouched"
        );
    }

    #[test]
    fn a_member_matches_only_its_own_bytes() {
        let bytes = b"the kernel's bytes";
        let member = boot_slot::members::Member {
            tag: boot_slot::members::MemberTag::Kernel,
            offset: 4096,
            length: bytes.len() as u64,
            digest: measured_boot::sha256(bytes),
        };
        assert!(slot_member_matches(&member, bytes));
        let mut flipped = bytes.to_vec();
        flipped[0] ^= 0x01;
        assert!(!slot_member_matches(&member, &flipped));
        let mut other = member;
        other.digest = measured_boot::sha256(b"another file");
        assert!(!slot_member_matches(&other, bytes));
    }
}
