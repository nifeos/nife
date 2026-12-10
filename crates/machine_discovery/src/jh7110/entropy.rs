//! Where the JH7110's TRNG is, for `jh7110_entropy`.
//!
//! The driver this serves is milestone 159 (a real hardware entropy source: the JH7110's TRNG).
//!
//! Name: provisional, minted 2026-10-25 (UTC) by lane crates-stand-alone, after the crate it
//! serves. calef has not named it.

use device_tree_blob::{DeviceTreeBlob, Error, Region};
use jh7110_entropy::COMPATIBLES;

use crate::root_register_regions;

/// **Where the tree puts the TRNG**: its register window, its interrupt line if the tree gives
/// one, which spelling matched, and what `status` says. [`discover`] fills it in, reading every
/// property from the one node whose `compatible` matched.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane pin-jh7110-entropy-pre-3, after the
/// `Discovered` of `designware_ethernet` here and of the `jh7110_watchdog` crate. calef has not
/// named it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Discovered {
    /// Physical base address of the register window (`reg`'s address cell).
    #[doc(alias = "reg")]
    pub registers_physical_address: u64,
    /// Size of the register window in bytes (`reg`'s size cell). The binding's example claims
    /// `0x4000`; `jh7110_entropy::registers` uses only the low `0x68` of it.
    #[doc(alias = "reg")]
    pub registers_size_bytes: u64,
    /// The PLIC interrupt line, if the tree names one. `None` is not an error: a tree with `reg`
    /// but no `interrupts` still names a real device, one a poll-only driver can still use.
    #[doc(alias = "interrupts")]
    pub interrupt_line: Option<u32>,
    /// Which `compatible` string matched, one of [`COMPATIBLES`]. The two spellings say which
    /// firmware's tree is in hand: the vendor U-Boot's control tree, or something fuller.
    pub compatible: &'static [u8],
    /// What the node's `status` property says, decoded by `jh7110_entropy::is_status_okay`: may
    /// this device be used?
    ///
    /// **A caller reports this and need not act on it.** The vendor control tree marks the TRNG
    /// disabled because U-Boot has no driver for it, so the caller decides. A node the firmware
    /// calls disabled is the first suspect when the window reads all zeros.
    pub status_okay: bool,
}

/// Find the JH7110 TRNG in `tree`, if it is there at all.
///
/// `Ok(None)` is not a parse failure: it is the answer on QEMU's riscv64 `virt`, which every CI
/// boot uses, and a test pins it. The spellings are tried in [`COMPATIBLES`]' order, mainline's
/// first, and every property is read from the node that matched, so a tree carrying an unrelated
/// node under the other spelling can never contribute a `reg` or an `interrupts` to the answer.
///
/// # Errors
///
/// Propagates [`Error`] if the blob is malformed.
///
/// Name: recorded (milestone 159), which wrote it as `jh7110_entropy::discover`, a real hardware
/// entropy source for the JH7110. The module path carries the chip and the device, so the verb
/// alone is left. calef has not ruled on it.
pub fn discover(tree: &DeviceTreeBlob<'_>) -> Result<Option<Discovered>, Error> {
    for compatible in COMPATIBLES {
        let mut regions = [Region::new(0, 0); 1];
        let Some((node, 1..)) =
            root_register_regions::of_compatible(tree, compatible, &mut regions)?
        else {
            continue;
        };
        let interrupt = node
            .property(b"interrupts")
            .and_then(jh7110_entropy::interrupt_line);
        let status = node.property(b"status");
        return Ok(Some(Discovered {
            registers_physical_address: regions[0].start(),
            registers_size_bytes: regions[0].size_bytes(),
            interrupt_line: interrupt,
            compatible,
            status_okay: jh7110_entropy::is_status_okay(status),
        }));
    }
    Ok(None)
}
