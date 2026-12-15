//! A software stand-in for the JH7110 clock, reset, power and syscon windows, for rehearsing the
//! run under QEMU `virt`.
//!
//! It exists to exercise the payload, the log and the checker end to end on a machine with no
//! JH7110, and it decides nothing about the silicon. Each window is a word array the payload reads
//! and writes as it would the hardware, seeded so the run's expectations hold: clock words read
//! enabled with a divider of 1, each domain's reset status word reads the complement of its assert
//! word (so a deassert the walk writes reads back deasserted, and an assert reads back asserted),
//! the PMU's status word gains a domain's bit when the payload writes the turn-on sequence the
//! crate documents, the syscon holds PLL2 in integer mode at 24 MHz * 99 / 2, and the two device
//! windows answer their first word with fixed nonzero patterns. The register contents are this
//! file's choice wherever the sources are silent. A run under the model prints `model=1` on its
//! `begin` record, and `results.py check` refuses such a log as a board result.
//!
//! Name: provisional.

/// One modeled window: the words, and where its reset assert and status words sit.
struct Window<const N: usize> {
    words: [u32; N],
    assert_at: u32,
    status_at: u32,
    reset_words: u32,
}

impl<const N: usize> Window<N> {
    const fn new(assert_at: u32, status_at: u32, reset_words: u32) -> Self {
        Window {
            words: [0; N],
            assert_at,
            status_at,
            reset_words,
        }
    }

    /// The seeding of one clock word: enabled, divider field 1.
    fn seed_enabled(&mut self, index: u32) {
        let at = (index as usize) * 4;
        if at / 4 < N {
            self.words[at / 4] = 0x8000_0001;
        }
    }

    /// The seeding of one ungated divider word: bit 31 clear, divider field 1.
    fn seed_ungated(&mut self, index: u32) {
        let at = (index as usize) * 4;
        if at / 4 < N {
            self.words[at / 4] = 0x0000_0001;
        }
    }

    /// A read of the word at byte `offset`. A reset status word reads the complement of the
    /// matching assert word, which is the whole of the reset behavior the walks poll for.
    fn read(&self, offset: u32) -> u32 {
        let index = (offset / 4) as usize;
        if index >= N {
            return 0;
        }
        let status = (self.status_at / 4) as usize;
        let assert = (self.assert_at / 4) as usize;
        if self.reset_words > 0 && index >= status && index < status + self.reset_words as usize {
            return !self.words[assert + (index - status)];
        }
        self.words[index]
    }

    /// A write of `value` to the word at byte `offset`.
    fn write(&mut self, offset: u32, value: u32) {
        let index = (offset / 4) as usize;
        if index < N {
            self.words[index] = value;
        }
    }
}

/// The modeled windows: five clock and reset domains, the PMU, the syscon, and the two device
/// windows the checks read an identity word from.
pub(crate) struct Model {
    system: Window<256>,
    always_on: Window<32>,
    system_top_group: Window<64>,
    isp: Window<32>,
    vout: Window<32>,
    pmu: Window<64>,
    syscon: Window<64>,
    camera_receiver: Window<4>,
    display_controller: Window<4>,
    /// The mask last written to the PMU's turn-on word, gained into the status word by the
    /// encourage sequence.
    pmu_mask: u32,
}

impl Model {
    /// The windows as seeded above.
    pub(crate) fn new() -> Self {
        let mut model = Model {
            system: Window::new(0x2f8, 0x308, 4),
            always_on: Window::new(0x38, 0x3c, 1),
            system_top_group: Window::new(0x74, 0x78, 1),
            isp: Window::new(0x38, 0x3c, 1),
            vout: Window::new(0x48, 0x4c, 1),
            pmu: Window::new(0, 0, 0),
            syscon: Window::new(0, 0, 0),
            camera_receiver: Window::new(0, 0, 0),
            display_controller: Window::new(0, 0, 0),
            pmu_mask: 0,
        };
        // SYS clock words enabled with divider 1, except `bus_root` (5), which selects PLL2
        // through its one-bit multiplexer, as a booted board's firmware leaves it.
        for index in 0..190 {
            model.system.seed_enabled(index);
        }
        model.system.words[5] = 0x0100_0001;
        for index in 0..14 {
            model.always_on.seed_enabled(index);
        }
        for index in 0..29 {
            model.system_top_group.seed_enabled(index);
        }
        // ISP ungated dividers (0, 1, 2, 3, 4, 5, 7, 12) seed with bit 31 clear; the gated
        // clocks the camera plan enables (6, 8, 9, 10, 11) and the rest seed enabled.
        for index in [0, 1, 2, 3, 4, 5, 7, 12] {
            model.isp.seed_ungated(index);
        }
        for index in [6, 8, 9, 10, 11, 13] {
            model.isp.seed_enabled(index);
        }
        // VOUT: the display controller's pixel parent (1) and its two neighbors seed with bit 31
        // clear; the gated clocks seed enabled.
        for index in [1, 2, 3] {
            model.vout.seed_ungated(index);
        }
        for index in [0, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17] {
            model.vout.seed_enabled(index);
        }
        // PLL2 in integer mode: DACPD and DSMPD set, feedback divider 99, pre-divider 2, post
        // divider 1, at syscon words 0x2c, 0x30 and 0x34.
        model.syscon.words[0x2c / 4] = (1 << 15) | (1 << 16) | (99 << 17);
        model.syscon.words[0x30 / 4] = 0;
        model.syscon.words[0x34 / 4] = 2;
        // The two device windows' first words: fixed nonzero patterns, the model's choice.
        model.camera_receiver.words[0] = 0x1980_0001;
        model.display_controller.words[0] = 0x2940_0001;
        model
    }

    /// Reads the word at `offset` in window `id`.
    pub(crate) fn read(&mut self, id: super::device::WindowId, offset: u32) -> u32 {
        use super::device::WindowId;
        match id {
            WindowId::System => self.system.read(offset),
            WindowId::AlwaysOn => self.always_on.read(offset),
            WindowId::SystemTopGroup => self.system_top_group.read(offset),
            WindowId::ImageSignalProcessor => self.isp.read(offset),
            WindowId::VideoOutput => self.vout.read(offset),
            WindowId::PowerManagement => self.pmu.read(offset),
            WindowId::SystemController => self.syscon.read(offset),
            WindowId::CameraReceiver => self.camera_receiver.read(offset),
            WindowId::DisplayController => self.display_controller.read(offset),
        }
    }

    /// Writes `value` to the word at `offset` in window `id`. A PMU write of 0x50 to the
    /// encourage word completes the turn-on sequence: the status word gains the mask last
    /// written to the turn-on word.
    pub(crate) fn write(&mut self, id: super::device::WindowId, offset: u32, value: u32) {
        use super::device::WindowId;
        match id {
            WindowId::System => self.system.write(offset, value),
            WindowId::AlwaysOn => self.always_on.write(offset, value),
            WindowId::SystemTopGroup => self.system_top_group.write(offset, value),
            WindowId::ImageSignalProcessor => self.isp.write(offset, value),
            WindowId::VideoOutput => self.vout.write(offset, value),
            WindowId::PowerManagement => {
                if offset == 0x0c {
                    self.pmu_mask = value;
                } else if offset == 0x44 && value == 0x50 {
                    let status = self.pmu.read(0x80) | self.pmu_mask;
                    self.pmu.write(0x80, status);
                }
                self.pmu.write(offset, value);
            }
            WindowId::SystemController => self.syscon.write(offset, value),
            WindowId::CameraReceiver => self.camera_receiver.write(offset, value),
            WindowId::DisplayController => self.display_controller.write(offset, value),
        }
    }
}
