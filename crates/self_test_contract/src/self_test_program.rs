//! **How the progenitor endows `boot_self_test`, and what the program says back** the capability slots, the pair-page
//! addresses, the image table and the two messages the progenitor and the program agree on. A user
//! of an address wraps it in `moho_abi::layout::pair_page`, so an address off the map stops that
//! build.
//!
//! Name: provisional, minted 2026-11-10 (UTC) by lane
//! `milestone/1063-the-boot-self-test-spawns-from-userspace`, for the program it describes.

/// **The program's capability slots.** The budget and the report endpoint are always there; the
/// rest are empty when the machine has nothing for them, and the program probes them before it
/// retypes anything, since a retype lands in the first free slot.
///
/// Name: provisional (milestone 1063's lane, 2026-11-10 UTC).
pub mod slot {
    /// The budget the program builds every child from: `SPLIT`, `DESTROY` and `GRANT`.
    ///
    /// Name: provisional.
    pub const BUDGET: u64 = 0;
    /// `WRITE` on the progenitor's endpoint, for [`super::message`]. The same endpoint is the
    /// program's supervision endpoint, so its death reaches the progenitor there too.
    ///
    /// Name: provisional.
    pub const REPORT: u64 = 1;
    /// `WRITE` on the boot's entropy service, when it has one.
    ///
    /// Name: provisional.
    pub const ENTROPY: u64 = 2;
    /// `WRITE` on the service of the JH7110 true random number generator (TRNG) the kernel wired, on
    /// a JH7110 whose service answered.
    ///
    /// Name: ratified 2026-11-14 (UTC), block 1078.
    pub const TRUE_RANDOM_NUMBER_GENERATOR: u64 = 3;
    /// Disk 0's `VirtualIo` transport, when this machine has a virtio disk; on a disk granted
    /// direct, the `DeviceFrame` run over its register window instead.
    ///
    /// Name: provisional.
    pub const DISK_TRANSPORT: u64 = 4;
    /// Disk 0's interrupt.
    ///
    /// Name: provisional.
    pub const DISK_INTERRUPT: u64 = 5;
    /// Disk 0's direct memory access (DMA) page, which records its own physical base in its last
    /// word; on a disk granted direct, its one-page DMA run, whose base the device handoff record
    /// carries instead.
    ///
    /// Name: provisional.
    pub const DISK_DIRECT_MEMORY_ACCESS: u64 = 6;
    /// `WRITE` on the program's own thread, which a bound notification needs, so a receive here
    /// can end at a timer's deadline.
    ///
    /// Name: provisional.
    pub const OWN_THREAD: u64 = 7;
    /// Disk 0's device handoff record, on a disk granted direct ([`super::header::DISK_REGISTER_PAGES`]).
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/self-test-disk-direct.
    pub const DISK_HAND_OFF_RECORD: u64 = 8;
}

/// Where the kernel-half page (`crate::kernel_half`) is mapped, read-only.
///
/// Name: provisional.
pub const KERNEL_HALF_VIRTUAL_ADDRESS: u64 = 0x0060_0000;

/// **Where the transcript page is mapped, read/write**: the program appends each line's bytes here
/// and never rewrites them, and the progenitor, which maps the same frame read-only, prints from
/// its last offset up to the one a [`message::LINE`] names.
///
/// Name: provisional.
pub const TRANSCRIPT_VIRTUAL_ADDRESS: u64 = 0x0061_0000;

/// The transcript's size: one page.
///
/// Name: provisional.
pub const TRANSCRIPT_BYTES: usize = 4096;

/// Where the program maps disk 0's direct memory access page, read-only, to learn the physical
/// base the page records.
///
/// Name: provisional.
pub const DIRECT_MEMORY_ACCESS_PEEK_VIRTUAL_ADDRESS: u64 = 0x0062_0000;

/// Where `block_driver` expects its direct memory access page, the address the `virtio` crate
/// names `DMA_VA`; the program maps disk 0's page there in the driver it builds.
///
/// Name: provisional.
pub const BLOCK_DRIVER_DIRECT_MEMORY_ACCESS_VIRTUAL_ADDRESS: u64 = 0x0090_0000;

/// Where the program maps disk 0's register run in the driver it builds, on a disk granted
/// direct; the driver reads it off its startup page.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/self-test-disk-direct.
pub const BLOCK_DRIVER_REGISTERS_VIRTUAL_ADDRESS: u64 = 0x0100_0000;

/// Where the program maps disk 0's device handoff record in that driver, read-only.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/self-test-disk-direct.
pub const BLOCK_DRIVER_HAND_OFF_VIRTUAL_ADDRESS: u64 = 0x0300_0000;

/// An address nothing maps in `kernel_test_subject`, for the `supervised` check to fault on.
///
/// Name: provisional.
pub const ABSENT_PAGE_VIRTUAL_ADDRESS: u64 = 0x00A5_0000;

/// **Where the image table starts**: one page of [`header`] words, then each image in
/// [`image`] order, each starting on a fresh page.
///
/// Name: provisional.
pub const IMAGES_VIRTUAL_ADDRESS: u64 = 0x0100_0000;

/// The most bytes the images may take together, so they stay inside the pair pages.
///
/// Name: provisional.
pub const IMAGES_MAXIMUM_BYTES: u64 = 0x0700_0000;

/// **The programs the progenitor hands over as bytes**, by index into the image table. The program
/// cannot read the archive; the progenitor measured each before copying it.
///
/// Name: provisional (milestone 1063's lane, 2026-11-10 UTC).
pub mod image {
    /// `kernel_test_subject`: reads an address it is given and dies.
    ///
    /// Name: provisional.
    pub const KERNEL_TEST_SUBJECT: usize = 0;
    /// `memory_region_depleter`: maps from its budget until the budget is spent.
    ///
    /// Name: provisional.
    pub const BUDGET_SPENDER: usize = 1;
    /// `block_driver`: reads `motd` off a virtio disk.
    ///
    /// Name: provisional.
    pub const BLOCK_DRIVER: usize = 2;
    /// How many there are.
    ///
    /// Name: provisional.
    pub const COUNT: usize = 3;
    /// Their archive names, in index order.
    ///
    /// Name: provisional.
    pub const NAMES: [&str; COUNT] = [
        "kernel_test_subject",
        "memory_region_depleter",
        "block_driver",
    ];
}

/// **The header page's words.**
///
/// Name: provisional (milestone 1063's lane, 2026-11-10 UTC).
pub mod header {
    /// Which [`super::entropy_source`] [`super::slot::ENTROPY`] serves.
    ///
    /// Name: provisional.
    pub const ENTROPY_SOURCE: usize = 0;
    /// How many pages disk 0's register run spans when the disk is granted direct, and 0 when it
    /// is granted mediated or absent: the word that says which.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/self-test-disk-direct.
    pub const DISK_REGISTER_PAGES: usize = 1;
    /// Each image's length in bytes, in [`super::image`] order; 0 for one the archive lacked or
    /// the measurement refused.
    ///
    /// Name: provisional.
    pub const IMAGE_BYTE_COUNTS: usize = 2;
    /// The number of words in use.
    ///
    /// Name: provisional.
    pub const COUNT: usize = IMAGE_BYTE_COUNTS + super::image::COUNT;
}

// The header holds the entropy source, disk 0's register page count and then one length per
// image, and nothing past them.
const _: () = assert!(header::COUNT - header::IMAGE_BYTE_COUNTS == image::COUNT);
const _: () = assert!(header::ENTROPY_SOURCE < header::DISK_REGISTER_PAGES);
const _: () = assert!(header::DISK_REGISTER_PAGES + 1 == header::IMAGE_BYTE_COUNTS);

/// **What the boot's entropy service draws from**, so the `entropy` check can say.
///
/// Name: provisional (milestone 1063's lane, 2026-11-10 UTC).
pub mod entropy_source {
    /// No entropy service.
    ///
    /// Name: provisional.
    pub const NONE: u64 = 0;
    /// The CPU's seed instruction, a service the kernel built.
    ///
    /// Name: provisional.
    pub const INSTRUCTION: u64 = 1;
    /// A virtio-rng device, a service the progenitor built.
    ///
    /// Name: provisional.
    pub const DEVICE: u64 = 2;
}

/// The page size the table rounds to.
const PAGE: u64 = 4096;

/// **Where image `index` starts**, given every image's length: after the header page and every
/// earlier image, each rounded up to a page.
///
/// Name: provisional.
pub const fn image_virtual_address(lengths: &[u64; image::COUNT], index: usize) -> u64 {
    let mut virtual_address = IMAGES_VIRTUAL_ADDRESS + PAGE;
    let mut i = 0;
    while i < index {
        virtual_address += lengths[i].div_ceil(PAGE) * PAGE;
        i += 1;
    }
    virtual_address
}

/// Whether the images with these lengths fit [`IMAGES_MAXIMUM_BYTES`], header included.
///
/// Name: provisional.
pub const fn images_fit(lengths: &[u64; image::COUNT]) -> bool {
    image_virtual_address(lengths, image::COUNT) - IMAGES_VIRTUAL_ADDRESS <= IMAGES_MAXIMUM_BYTES
}

/// **The program's two messages on [`slot::REPORT`]**: three words, the code first and the
/// transcript's new end second. Neither is `moho_abi::fault::EVENT_FAULT` or `EVENT_EXIT`, which arrive
/// on the same endpoint when the program dies.
///
/// Name: provisional (milestone 1063's lane, 2026-11-10 UTC).
pub mod message {
    /// The transcript grew; print it up to the second word.
    ///
    /// Name: provisional.
    pub const LINE: u64 = 0x5e1f_7e57_0000_0001;
    /// The verdict is in the transcript, up to the second word, and the third is the tally in
    /// `boot_ladder::verdict::Tally::to_packed`'s form; the program exits next.
    ///
    /// Name: provisional.
    pub const DONE: u64 = 0x5e1f_7e57_0000_0002;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each image starts on its own page after the header, and the table's end is checked.
    #[test]
    fn images_follow_the_header_page_by_page() {
        let lengths = [1, 4096, 4097];
        assert_eq!(
            image_virtual_address(&lengths, 0),
            IMAGES_VIRTUAL_ADDRESS + PAGE
        );
        assert_eq!(
            image_virtual_address(&lengths, 1),
            IMAGES_VIRTUAL_ADDRESS + 2 * PAGE
        );
        assert_eq!(
            image_virtual_address(&lengths, 2),
            IMAGES_VIRTUAL_ADDRESS + 3 * PAGE
        );
        assert_eq!(
            image_virtual_address(&lengths, 3),
            IMAGES_VIRTUAL_ADDRESS + 5 * PAGE
        );
        assert!(images_fit(&lengths));
        assert!(!images_fit(&[IMAGES_MAXIMUM_BYTES, 0, 0]));
        assert!(images_fit(&[IMAGES_MAXIMUM_BYTES - PAGE, 0, 0]));
    }
}
