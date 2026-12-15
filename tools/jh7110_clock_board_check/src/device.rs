//! The JH7110's register windows: volatile 32-bit accesses at the fallback bases the crate gives,
//! or the software model in [`crate::model`] when the `model` feature is on.
//!
//! One struct stands for every window and answers the crate's [`RegisterAccess`] for each domain,
//! since a `gmac0` walk takes both its SYS and its always-on windows through one registrar. While
//! a walk runs (`log_writes` set), each write the walk makes is printed as one `access` record, so
//! the log holds every word the walk touched; reads are not logged (a reset poll can read many
//! times), and the checks print the read-back of every word a plan names after the walk instead.
//!
//! [`RegisterAccess`]: jh7110_clock_and_reset::RegisterAccess
//! Name: provisional.

use jh7110_clock_and_reset::{
    ALWAYS_ON_WINDOW, AlwaysOn, IMAGE_SIGNAL_PROCESSOR_WINDOW, ImageSignalProcessor,
    RegisterAccess, SYSTEM_CONTROLLER_BASE_PHYSICAL_ADDRESS, SYSTEM_TOP_GROUP_WINDOW,
    SYSTEM_WINDOW, System, SystemTopGroup, VIDEO_OUTPUT_WINDOW, VideoOutput,
};

use crate::console::record;

/// Which window an access belongs to, for the access record and the model dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowId {
    System,
    AlwaysOn,
    SystemTopGroup,
    ImageSignalProcessor,
    VideoOutput,
    PowerManagement,
    SystemController,
    CameraReceiver,
    DisplayController,
}

impl WindowId {
    /// The record spelling of the window.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            WindowId::System => "sys",
            WindowId::AlwaysOn => "aon",
            WindowId::SystemTopGroup => "stg",
            WindowId::ImageSignalProcessor => "isp",
            WindowId::VideoOutput => "vout",
            WindowId::PowerManagement => "pmu",
            WindowId::SystemController => "syscon",
            WindowId::CameraReceiver => "csi2rx",
            WindowId::DisplayController => "dc8200",
        }
    }
}

/// The power management unit's base (`starfive,jh7110-pmu`), from the crate's `IMAGE_SIGNAL_PROCESSOR`
/// documentation: the crate makes no step of the power controller, so the payload addresses the
/// window itself.
pub(crate) const POWER_MANAGEMENT_BASE: u64 = 0x1703_0000;
/// The MIPI CSI-2 receiver's base, from the crate's camera plan documentation.
pub(crate) const CAMERA_RECEIVER_BASE: u64 = 0x1980_0000;
/// The DC8200 display controller's base, from the crate's display plan documentation.
pub(crate) const DISPLAY_CONTROLLER_BASE: u64 = 0x2940_0000;

/// The windows, their bases, and whether a walk's writes are being logged.
pub(crate) struct Windows {
    system: u64,
    always_on: u64,
    system_top_group: u64,
    isp: u64,
    vout: u64,
    #[cfg(feature = "model")]
    model: crate::model::Model,
    /// The plan whose walk is running, named on each `access` record; empty outside a walk.
    plan: &'static str,
    log_writes: bool,
}

impl Windows {
    /// The windows at the bases both published trees give, reached physically.
    pub(crate) fn new() -> Self {
        Windows {
            system: SYSTEM_WINDOW.fallback().base_physical_address(),
            always_on: ALWAYS_ON_WINDOW.fallback().base_physical_address(),
            system_top_group: SYSTEM_TOP_GROUP_WINDOW.fallback().base_physical_address(),
            isp: IMAGE_SIGNAL_PROCESSOR_WINDOW
                .fallback()
                .base_physical_address(),
            vout: VIDEO_OUTPUT_WINDOW.fallback().base_physical_address(),
            #[cfg(feature = "model")]
            model: crate::model::Model::new(),
            plan: "",
            log_writes: false,
        }
    }

    /// The `name base size source` fields of one window record, for the run's window lines.
    pub(crate) fn describe(&self, id: WindowId) -> (&'static str, u64, u64, &'static str) {
        let (base, size) = match id {
            WindowId::System => (self.system, SYSTEM_WINDOW.fallback().size_bytes()),
            WindowId::AlwaysOn => (self.always_on, ALWAYS_ON_WINDOW.fallback().size_bytes()),
            WindowId::SystemTopGroup => (
                self.system_top_group,
                SYSTEM_TOP_GROUP_WINDOW.fallback().size_bytes(),
            ),
            WindowId::ImageSignalProcessor => (
                self.isp,
                IMAGE_SIGNAL_PROCESSOR_WINDOW.fallback().size_bytes(),
            ),
            WindowId::VideoOutput => (self.vout, VIDEO_OUTPUT_WINDOW.fallback().size_bytes()),
            WindowId::PowerManagement => (POWER_MANAGEMENT_BASE, 0x1_0000),
            WindowId::SystemController => (SYSTEM_CONTROLLER_BASE_PHYSICAL_ADDRESS, 0x1_0000),
            WindowId::CameraReceiver => (CAMERA_RECEIVER_BASE, 0x1_0000),
            WindowId::DisplayController => (DISPLAY_CONTROLLER_BASE, 0x1_0000),
        };
        (id.name(), base, size, "fallback")
    }

    #[cfg_attr(feature = "model", allow(dead_code))]
    fn base(&self, id: WindowId) -> u64 {
        match id {
            WindowId::System => self.system,
            WindowId::AlwaysOn => self.always_on,
            WindowId::SystemTopGroup => self.system_top_group,
            WindowId::ImageSignalProcessor => self.isp,
            WindowId::VideoOutput => self.vout,
            WindowId::PowerManagement => POWER_MANAGEMENT_BASE,
            WindowId::SystemController => SYSTEM_CONTROLLER_BASE_PHYSICAL_ADDRESS,
            WindowId::CameraReceiver => CAMERA_RECEIVER_BASE,
            WindowId::DisplayController => DISPLAY_CONTROLLER_BASE,
        }
    }

    /// Reads the 32-bit word at `offset` in window `id`.
    pub(crate) fn read(&mut self, id: WindowId, offset: u32) -> u32 {
        #[cfg(feature = "model")]
        {
            self.model.read(id, offset)
        }
        #[cfg(not(feature = "model"))]
        {
            // SAFETY: the window's fallback base both published trees give, reached physically
            // with paging off, and `offset` comes from the crate's domain arithmetic or the
            // documented PMU, syscon and device layouts, inside the window.
            unsafe { core::ptr::read_volatile((self.base(id) + u64::from(offset)) as *const u32) }
        }
    }

    /// Writes `value` to the word at `offset` in window `id`, logging the write while a walk runs.
    pub(crate) fn write(&mut self, id: WindowId, offset: u32, value: u32) {
        if self.log_writes {
            record(format_args!(
                "access plan={} window={} op=write offset={offset:#x} value={value:#010x}",
                self.plan,
                id.name()
            ));
        }
        #[cfg(feature = "model")]
        {
            self.model.write(id, offset, value);
        }
        #[cfg(not(feature = "model"))]
        {
            // SAFETY: as in `read`.
            unsafe {
                core::ptr::write_volatile((self.base(id) + u64::from(offset)) as *mut u32, value)
            }
        }
    }

    /// Names the walk that follows, so its writes carry its name.
    pub(crate) fn begin_plan(&mut self, plan: &'static str) {
        self.plan = plan;
        self.log_writes = true;
    }

    /// Stops the write logging a walk turned on.
    pub(crate) fn end_plan(&mut self) {
        self.plan = "";
        self.log_writes = false;
    }
}

macro_rules! register_access {
    ($domain:ty, $id:expr) => {
        impl RegisterAccess<$domain> for Windows {
            fn read(&mut self, offset: u32) -> u32 {
                Windows::read(self, $id, offset)
            }
            fn write(&mut self, offset: u32, value: u32) {
                Windows::write(self, $id, offset, value)
            }
        }
    };
}

register_access!(System, WindowId::System);
register_access!(AlwaysOn, WindowId::AlwaysOn);
register_access!(SystemTopGroup, WindowId::SystemTopGroup);
register_access!(ImageSignalProcessor, WindowId::ImageSignalProcessor);
register_access!(VideoOutput, WindowId::VideoOutput);
