//! The TRNG's register window: volatile 32-bit accesses at the base the device tree names, or the
//! software model in [`crate::model`] when the `model` feature is on.
//!
//! Every offset comes from `jh7110_entropy::registers`, so the checks touch only what the crate under
//! test names. [`Trng::snapshot`] reads `STAT`, `ISTAT` and `STAT` again, in that order, because a
//! single `(STAT, ISTAT)` pair is two reads and a bit can change between them.
//!
//! [`ResetLine`] is the TRNG's one reset line in the STG clock and reset window, which the reset
//! cycle (check 2) asserts and releases. On the board its two words are read and written
//! physically; under the model they are the model's own, and asserting the line returns the modeled
//! block to its reset state.
//!
//! Name: provisional.

use jh7110_entropy::registers::{
    CONTROL_REGISTER, INTERRUPT_STATUS_REGISTER, RANDOM_NUMBER_0_REGISTER, STATUS_REGISTER,
};

/// The register window under test.
pub(crate) struct Trng {
    #[cfg_attr(feature = "model", allow(dead_code))]
    base: u64,
    #[cfg(feature = "model")]
    model: crate::model::Model,
}

/// Two reads of `STAT` with one of `ISTAT` between them.
#[derive(Clone, Copy)]
pub(crate) struct Snapshot {
    pub(crate) status_before: u32,
    pub(crate) interrupt_status: u32,
    pub(crate) status_after: u32,
}

impl Trng {
    /// The window at physical address `base`, which the hart reaches with paging off.
    pub(crate) fn new(base: u64) -> Self {
        Trng {
            base,
            #[cfg(feature = "model")]
            model: crate::model::Model::new(),
        }
    }

    /// Reads the 32-bit register at `offset`.
    pub(crate) fn read(&mut self, offset: u32) -> u32 {
        #[cfg(feature = "model")]
        {
            self.model.read(offset)
        }
        #[cfg(not(feature = "model"))]
        {
            // SAFETY: `base` is the TRNG window from the device tree (or the binding's address),
            // reached physically, and `offset` is one of the crate's register offsets, inside the
            // window's 0x4000 bytes.
            unsafe { core::ptr::read_volatile((self.base + u64::from(offset)) as *const u32) }
        }
    }

    /// Writes `value` to the 32-bit register at `offset`.
    pub(crate) fn write(&mut self, offset: u32, value: u32) {
        #[cfg(feature = "model")]
        {
            self.model.write(offset, value);
        }
        #[cfg(not(feature = "model"))]
        {
            // SAFETY: as in `read`.
            unsafe { core::ptr::write_volatile((self.base + u64::from(offset)) as *mut u32, value) }
        }
    }

    /// Reads the assert word of `line` (`status` false) or its status word (`status` true).
    pub(crate) fn line_read(&mut self, line: &ResetLine, status: bool) -> u32 {
        #[cfg(feature = "model")]
        {
            self.model.line_read(line.mask, status)
        }
        #[cfg(not(feature = "model"))]
        {
            let address = if status {
                line.status_physical_address
            } else {
                line.assert_physical_address
            };
            // SAFETY: `ResetLine::entropy` took both addresses from
            // `reset_bit_physical_addresses`, which answers only for words wholly inside the STG
            // window, reached physically with paging off.
            unsafe { core::ptr::read_volatile(address as *const u32) }
        }
    }

    /// Writes `value` to the assert word of `line`. The word holds 32 resets, so a caller writes
    /// back what it read with only `line.mask` changed.
    pub(crate) fn line_write(&mut self, line: &ResetLine, value: u32) {
        #[cfg(feature = "model")]
        {
            self.model.line_write(line.mask, value);
        }
        #[cfg(not(feature = "model"))]
        {
            // SAFETY: as in `line_read`.
            unsafe { core::ptr::write_volatile(line.assert_physical_address as *mut u32, value) }
        }
    }

    /// `STAT`, then `ISTAT`, then `STAT`.
    pub(crate) fn snapshot(&mut self) -> Snapshot {
        let status_before = self.read(STATUS_REGISTER);
        let interrupt_status = self.read(INTERRUPT_STATUS_REGISTER);
        let status_after = self.read(STATUS_REGISTER);
        Snapshot {
            status_before,
            interrupt_status,
            status_after,
        }
    }

    /// The eight `RAND` words, word 0 first.
    pub(crate) fn random_numbers(&mut self) -> [u32; 8] {
        let mut words = [0u32; 8];
        for (i, word) in words.iter_mut().enumerate() {
            *word = self.read(RANDOM_NUMBER_0_REGISTER + 4 * i as u32);
        }
        words
    }

    /// Writes `bits` to `ISTAT`, which is write-1-to-clear: it clears exactly those bits.
    pub(crate) fn acknowledge(&mut self, bits: u32) {
        self.write(INTERRUPT_STATUS_REGISTER, bits);
    }

    /// Writes `command` to `CTRL`.
    pub(crate) fn command(&mut self, command: u32) {
        self.write(CONTROL_REGISTER, command);
    }
}

/// The TRNG's reset line: the one `DeassertReset` step of `ENTROPY_BRING_UP`, located in the STG
/// window the plan's own clock steps use.
pub(crate) struct ResetLine {
    pub(crate) id: u32,
    pub(crate) assert_physical_address: u64,
    pub(crate) status_physical_address: u64,
    pub(crate) mask: u32,
}

impl ResetLine {
    /// The line the bring-up plan releases, or `None` if the plan names no reset or the crate
    /// cannot place it in the window.
    pub(crate) fn entropy() -> Option<Self> {
        use jh7110_clock_and_reset::{
            ENTROPY_BRING_UP, SYSTEM_TOP_GROUP, SYSTEM_TOP_GROUP_WINDOW, Step,
        };
        let location = SYSTEM_TOP_GROUP_WINDOW.fallback();
        ENTROPY_BRING_UP
            .steps()
            .iter()
            .find_map(|step| match *step {
                Step::DeassertReset(reset) => SYSTEM_TOP_GROUP
                    .reset_bit_physical_addresses(&location, reset)
                    .map(|line| ResetLine {
                        id: reset.index(),
                        assert_physical_address: line.assert_physical_address,
                        status_physical_address: line.status_physical_address,
                        mask: line.mask,
                    }),
                _ => None,
            })
    }
}
