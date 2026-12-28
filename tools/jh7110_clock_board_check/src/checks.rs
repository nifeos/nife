//! The checks, in the order the runbook numbers them, and the records each one prints.
//!
//! One boot runs them all. The run starts with `gmac0`, the SD/MMC and PCIe SYS plans and the SYS
//! and `clock_rate_probe` rates. The PMU then powers the ISP and VOUT domains on, since neither
//! window answers until its domain is on. Each bring-up plan runs from a gated, reset-held start
//! the payload drives itself, except that the two network-on-chip clock and reset steps in the SYS
//! window (`NETWORK_ON_CHIP_CLOCKS`, `NETWORK_ON_CHIP_RESETS`) are skipped so those ports stay as
//! found; `was_already_up=0` therefore states the walk did the work for the steps it did not skip.
//! `gmac0` and each of the ISP and VOUT pipelines answer a bring-up, a teardown and a second
//! bring-up. After each walk the payload reads back every clock word and reset status word the
//! plan names. The last section reads the SYS, STG, always-on, ISP and VOUT clock words as firmware
//! left them and computes clocks in every domain with `clock_hertz` (issue 36). `results.py` lists
//! every record and the pass criterion it applies.
//!
//! Name: provisional.

use device_tree_blob::DeviceTreeBlob;
use jh7110_clock_and_reset::{
    CLOCK_ENABLE, ClockId, ClockSourceRates, ClockWord, ClockWords, DISPLAY_CONTROLLER_BRING_UP,
    DISPLAY_CONTROLLER_TEAR_DOWN, Domain, Error, GMAC0_BRING_UP, GMAC0_TEAR_DOWN, Gmac0Step,
    IMAGE_SIGNAL_PROCESSOR, IMAGE_SIGNAL_PROCESSOR_SYSTEM_BRING_UP,
    IMAGE_SIGNAL_PROCESSOR_SYSTEM_TEAR_DOWN, InterIntegratedCircuitClockWords,
    MIPI_CAMERA_SERIAL_INTERFACE_RECEIVER_BRING_UP,
    MIPI_CAMERA_SERIAL_INTERFACE_RECEIVER_TEAR_DOWN, PCI_EXPRESS_SYSTEM_BRING_UP, Plan, RateClock,
    RateError, RegisterAccess, ResetId, SD_IO_BRING_UP, SYSTEM,
    SYSTEM_CLOCK_NETWORK_ON_CHIP_BUS_DISPLAY_ADVANCED_EXTENSIBLE_INTERFACE,
    SYSTEM_CLOCK_NETWORK_ON_CHIP_BUS_IMAGE_SIGNAL_PROCESSOR_ADVANCED_EXTENSIBLE_INTERFACE,
    SYSTEM_CONTROLLER_BASE_PHYSICAL_ADDRESS,
    SYSTEM_RESET_NETWORK_ON_CHIP_BUS_DISPLAY_ADVANCED_EXTENSIBLE_INTERFACE,
    SYSTEM_RESET_NETWORK_ON_CHIP_BUS_IMAGE_SIGNAL_PROCESSOR_ADVANCED_EXTENSIBLE_INTERFACE, Step,
    TearDownPlan, TearDownStep, VIDEO_OUTPUT, VIDEO_OUTPUT_SYSTEM_BRING_UP,
    VIDEO_OUTPUT_SYSTEM_TEAR_DOWN, advanced_extensible_interface_configuration_0_hertz, bring_up,
    bring_up_gmac0, clock_hertz, is_deasserted, tear_down, tear_down_gmac0,
};

use crate::console::record;
use crate::device::{WindowId, Windows};
use crate::machine::ticks;

/// The record format's version, printed on `begin`; `results.py` refuses another.
const FORMAT: u32 = 1;
/// The crate commit the payload was built against, which `build.sh` passes in.
const CRATE_COMMIT: &str = match option_env!("BOARD_CHECK_CRATE_COMMIT") {
    Some(commit) => commit,
    None => "unknown",
};
/// This tree's commit, which `build.sh` passes in.
const GIT_COMMIT: &str = match option_env!("BOARD_CHECK_GIT_COMMIT") {
    Some(commit) => commit,
    None => "unknown",
};
/// How many times a walk may read a reset status word before it stops. A released reset reads
/// released within microseconds on the hardware; the bound only ends a walk on a wedged line.
const MAX_STATUS_READS: u32 = 100_000;
/// The board oscillator's rate, 24 megahertz on a VisionFive 2 (the crate's `ClockSourceRates`
/// documentation).
pub(crate) const OSCILLATOR_HERTZ: u64 = 24_000_000;
/// The PMU power domains the run turns on: `JH7110_PD_ISP` (5) and `JH7110_PD_VOUT` (4).
const PD_ISP_MASK: u32 = 1 << 5;
const PD_VOUT_MASK: u32 = 1 << 4;
/// SYS, STG and always-on clock counts, from the crate's domain constants.
const SYSTEM_CLOCKS: usize = 190;
const SYSTEM_TOP_GROUP_CLOCKS: usize = 29;
const ALWAYS_ON_CLOCKS: usize = 14;
/// ISP and VOUT clock counts, from the crate's rate tables.
const IMAGE_SIGNAL_PROCESSOR_CLOCKS: usize = 14;
const VIDEO_OUTPUT_CLOCKS: usize = 18;

/// Runs every check, from hart `hart`, on the board the device tree at `device_tree` describes.
pub(crate) fn run(hart: u64, device_tree: u64) {
    // SAFETY: `booti` hands the payload the device tree's physical address in `a1`, and the hart
    // runs with paging off, so the pointer is the blob. `from_pointer` checks its magic before
    // trusting its length.
    let tree = unsafe { DeviceTreeBlob::from_pointer(device_tree as *const u8) }.ok();
    let mut hertz_from_tree = 0;
    let mut hertz = 4_000_000;
    if let Some(tree) = &tree {
        let mut regions = tree.node_register_regions(b"serial@10000000");
        if let (Some(Ok(region)), None) = (regions.next(), regions.next()) {
            let shift = match tree.node_property(b"serial@10000000", b"reg-shift") {
                Ok(Some(&[a, b, c, d])) => u32::from_be_bytes([a, b, c, d]),
                _ => 0,
            };
            crate::console::configure(region.start().untranslated(), shift);
        }
        match tree.node_property(b"cpus", b"timebase-frequency") {
            Ok(Some(&[a, b, c, d])) => {
                hertz = u64::from(u32::from_be_bytes([a, b, c, d]));
                hertz_from_tree = 1;
            }
            Ok(Some(&[a, b, c, d, e, f, g, h])) => {
                hertz = u64::from_be_bytes([a, b, c, d, e, f, g, h]);
                hertz_from_tree = 1;
            }
            _ => {}
        }
    }
    let model = u32::from(cfg!(feature = "model"));
    record(format_args!(
        "begin format={FORMAT} model={model} clock_rate_probe={} crate_commit={CRATE_COMMIT} git_commit={GIT_COMMIT} hart={hart} device_tree={device_tree:#x} tree_parsed={} timebase_hertz={hertz} timebase_from_tree={hertz_from_tree}",
        u32::from(cfg!(feature = "clock_rate_probe")),
        u32::from(tree.is_some()),
    ));

    board_records(&tree);

    let mut windows = Windows::new();
    for id in [
        WindowId::System,
        WindowId::AlwaysOn,
        WindowId::SystemTopGroup,
        WindowId::ImageSignalProcessor,
        WindowId::VideoOutput,
        WindowId::PowerManagement,
        WindowId::SystemController,
        WindowId::CameraReceiver,
        WindowId::DisplayController,
    ] {
        let (name, base, size, source) = windows.describe(id);
        record(format_args!(
            "window name={name} base={base:#x} size={size:#x} source={source}"
        ));
    }

    // Issues 32 and 33: gmac0 answers a bring-up, a teardown and a second bring-up.
    gmac0_cycle(&mut windows);
    // Issue 32: the SD/MMC slots and the PCIe system plan.
    sys_plan(&mut windows, "sd0", SD_IO_BRING_UP[0]);
    sys_plan(&mut windows, "sd1", SD_IO_BRING_UP[1]);
    sys_plan(&mut windows, "pcie", PCI_EXPRESS_SYSTEM_BRING_UP);
    // The SYS rates as firmware and the plans above left them, before anything can stall.
    rates(&mut windows, Rates::System);
    #[cfg(all(feature = "clock_rate_probe", not(feature = "model")))]
    crate::clock_rate_probe::rates(&mut windows, hertz);

    // Issue 49, last because a stall here costs everything after it: power the two domains on, and show each window then answers.
    pmu_power(&mut windows, "isp", PD_ISP_MASK, hertz);
    // Each window hangs the bus on a read until its SYS parents are up.
    sys_plan(
        &mut windows,
        "isp_system_1",
        IMAGE_SIGNAL_PROCESSOR_SYSTEM_BRING_UP,
    );
    window_probe(&mut windows, WindowId::ImageSignalProcessor, "isp", 14);
    pmu_power(&mut windows, "vout", PD_VOUT_MASK, hertz);
    sys_plan(&mut windows, "vout_system_1", VIDEO_OUTPUT_SYSTEM_BRING_UP);
    window_probe(&mut windows, WindowId::VideoOutput, "vout", 18);

    // Issues 49 and 33: the ISP and VOUT pipelines, up, down and up again.
    isp_vout_pipelines(&mut windows);

    ungated_readings(&mut windows);
    device_ids(&mut windows);
    #[cfg(all(feature = "clock_rate_probe", not(feature = "model")))]
    crate::clock_rate_probe::id_words(&mut windows);
    rates(&mut windows, Rates::IspVout);

    record(format_args!("end complete=1"));
}

/// The ISP and VOUT pipelines (issues 49 and 33): the SYS parents and the device halves up,
/// down and up again, device half first and SYS parents second in each direction.
fn isp_vout_pipelines(windows: &mut Windows) {
    // Issue 49: the camera receiver and the display controller. `run` brought their parents up.
    domain_plan(
        windows,
        WindowId::ImageSignalProcessor,
        &IMAGE_SIGNAL_PROCESSOR,
        "csi_receiver_1",
        MIPI_CAMERA_SERIAL_INTERFACE_RECEIVER_BRING_UP,
    );
    domain_plan(
        windows,
        WindowId::VideoOutput,
        &VIDEO_OUTPUT,
        "display_controller_1",
        DISPLAY_CONTROLLER_BRING_UP,
    );
    // Issues 33 and 49: each device half down first, then its SYS parents, and both pipelines
    // up again, as gmac0 answers a bring-up, a teardown and a second bring-up.
    domain_tear_down(
        windows,
        WindowId::ImageSignalProcessor,
        &IMAGE_SIGNAL_PROCESSOR,
        "csi_receiver",
        MIPI_CAMERA_SERIAL_INTERFACE_RECEIVER_TEAR_DOWN,
    );
    isp_system_tear_down(windows);
    domain_tear_down(
        windows,
        WindowId::VideoOutput,
        &VIDEO_OUTPUT,
        "display_controller",
        DISPLAY_CONTROLLER_TEAR_DOWN,
    );
    sys_tear_down(windows, "vout_system", VIDEO_OUTPUT_SYSTEM_TEAR_DOWN);
    sys_plan(
        windows,
        "isp_system_2",
        IMAGE_SIGNAL_PROCESSOR_SYSTEM_BRING_UP,
    );
    sys_plan(windows, "vout_system_2", VIDEO_OUTPUT_SYSTEM_BRING_UP);
    domain_plan(
        windows,
        WindowId::ImageSignalProcessor,
        &IMAGE_SIGNAL_PROCESSOR,
        "csi_receiver_2",
        MIPI_CAMERA_SERIAL_INTERFACE_RECEIVER_BRING_UP,
    );
    domain_plan(
        windows,
        WindowId::VideoOutput,
        &VIDEO_OUTPUT,
        "display_controller_2",
        DISPLAY_CONTROLLER_BRING_UP,
    );
}

/// The board and firmware lines (item c of the brief): the root model's and first compatible
/// strings, and a firmware version if the tree names one.
fn board_records(tree: &Option<DeviceTreeBlob>) {
    let (model, compatible) = match tree {
        Some(tree) => {
            let root = tree.root();
            (
                property_token(root.property(b"model")),
                first_string(root.property(b"compatible")),
            )
        }
        None => (property_token(None), property_token(None)),
    };
    record(format_args!(
        "board model={} compatible={}",
        token_text(&model),
        token_text(&compatible)
    ));
    let firmware = match tree {
        Some(tree) => match tree.node_property(b"chosen", b"firmware-version") {
            Ok(Some(bytes)) => property_token(Some(bytes)),
            _ => property_token(None),
        },
        None => property_token(None),
    };
    record(format_args!("firmware value={}", token_text(&firmware)));
}

/// A device-tree string property as one record-safe token: up to the first NUL, spaces as
/// underscores, in a fixed stack buffer. `unknown` when the property is absent or empty.
fn property_token(bytes: Option<&[u8]>) -> ([u8; 64], usize) {
    let mut out = [b'_'; 64];
    let mut length = 0usize;
    if let Some(bytes) = bytes {
        for &byte in bytes.iter().take_while(|&&b| b != 0) {
            if length == out.len() {
                break;
            }
            out[length] = if byte == b' ' { b'_' } else { byte };
            length += 1;
        }
    }
    if length == 0 {
        out[..7].copy_from_slice(b"unknown");
        length = 7;
    }
    (out, length)
}

/// The token as text, for one record.
fn token_text(token: &([u8; 64], usize)) -> &str {
    core::str::from_utf8(&token.0[..token.1]).unwrap_or("unknown")
}

/// The first string of a NUL-separated string list property, as a token.
fn first_string(bytes: Option<&[u8]>) -> ([u8; 64], usize) {
    property_token(bytes)
}

/// Powers one domain on through the PMU, following the five accesses the crate documents for
/// `IMAGE_SIGNAL_PROCESSOR`: write the mask to `0x0c`, write `0xff`, `0x05` and `0x50` to the
/// encourage word at `0x44`, then read the status word at `0x80` until the mask reads set. A
/// domain whose bit already reads set takes none of the five, as Linux takes none. The poll is
/// bounded by one second of the `time` CSR.
fn pmu_power(windows: &mut Windows, domain: &str, mask: u32, hertz: u64) {
    let before = windows.read(WindowId::PowerManagement, 0x80);
    let (sequence, polls, after) = if before & mask != 0 {
        ("already_on", 0u32, before)
    } else {
        windows.write(WindowId::PowerManagement, 0x0c, mask);
        windows.write(WindowId::PowerManagement, 0x44, 0xff);
        windows.write(WindowId::PowerManagement, 0x44, 0x05);
        windows.write(WindowId::PowerManagement, 0x44, 0x50);
        let start = ticks();
        let mut polls = 0u32;
        let mut status;
        loop {
            status = windows.read(WindowId::PowerManagement, 0x80);
            polls += 1;
            if status & mask != 0 || ticks() - start > hertz {
                break;
            }
        }
        ("ran", polls, status)
    };
    record(format_args!(
        "pmu_power domain={domain} mask={mask:#x} before={before:#010x} after={after:#010x} polls={polls} sequence={sequence} on={}",
        u32::from(after & mask != 0)
    ));
}

/// Reads one domain's clock words and counts those that are neither zero nor all ones: a powered
/// domain answers with register contents, an unpowered one with zeros or a fault (the trap handler
/// ends the run on a fault, which is the evidence).
fn window_probe(windows: &mut Windows, id: WindowId, domain: &str, clocks: u32) {
    let mut nonzero = 0u32;
    let mut first = 0u32;
    for index in 0..clocks {
        let word = windows.read(id, index * 4);
        if index == 0 {
            first = word;
        }
        if word != 0 && word != u32::MAX {
            nonzero += 1;
        }
    }
    record(format_args!(
        "window_probe domain={domain} words={clocks} nonzero={nonzero} first={first:#010x}"
    ));
}

/// The SYS clock and reset numbers of the ISP and display network-on-chip ports.
const NETWORK_ON_CHIP_CLOCKS: [u32; 2] = [
    SYSTEM_CLOCK_NETWORK_ON_CHIP_BUS_IMAGE_SIGNAL_PROCESSOR_ADVANCED_EXTENSIBLE_INTERFACE.index(),
    SYSTEM_CLOCK_NETWORK_ON_CHIP_BUS_DISPLAY_ADVANCED_EXTENSIBLE_INTERFACE.index(),
];
const NETWORK_ON_CHIP_RESETS: [u32; 2] = [
    SYSTEM_RESET_NETWORK_ON_CHIP_BUS_IMAGE_SIGNAL_PROCESSOR_ADVANCED_EXTENSIBLE_INTERFACE.index(),
    SYSTEM_RESET_NETWORK_ON_CHIP_BUS_DISPLAY_ADVANCED_EXTENSIBLE_INTERFACE.index(),
];

/// Drives one plan's clocks gated and its resets asserted, in window `id`, and prints the count.
fn gate_start<D>(
    windows: &mut Windows,
    id: WindowId,
    domain: &Domain<D>,
    plan: &str,
    steps: &[Step<D>],
) {
    let mut done = 0u32;
    let mut kept = 0u32;
    for step in steps {
        // Gating a network-on-chip port's clock and then asserting its reset stalls the bus.
        let network_on_chip = match step {
            Step::EnableClock(clock) => NETWORK_ON_CHIP_CLOCKS.contains(&clock.index()),
            Step::DeassertReset(reset) => NETWORK_ON_CHIP_RESETS.contains(&reset.index()),
            _ => false,
        };
        if network_on_chip && id == WindowId::System {
            record(format_args!(
                "gate_skip plan={plan} reason=network_on_chip_as_found"
            ));
            kept += 1;
            continue;
        }
        match step {
            Step::EnableClock(clock) | Step::SelectParent { clock, .. } => {
                if let Some(offset) = domain.clock_offset(*clock) {
                    let word = windows.read(id, offset);
                    record(format_args!(
                        "gate_step plan={plan} clock_offset={offset:#x} word={word:#010x}"
                    ));
                    windows.write(id, offset, word & !CLOCK_ENABLE);
                    done += 1;
                }
            }
            Step::DeassertReset(reset) => {
                if let Some(bit) = domain.reset_bit(*reset) {
                    let word = windows.read(id, bit.assert_offset);
                    record(format_args!(
                        "gate_step plan={plan} assert_offset={:#x} mask={:#010x} word={word:#010x}",
                        bit.assert_offset, bit.mask
                    ));
                    windows.write(id, bit.assert_offset, word | bit.mask);
                    done += 1;
                }
            }
            _ => {}
        }
    }
    record(format_args!(
        "gated_start plan={plan} window={} steps={} done={done}",
        id.name(),
        steps.len() as u32 - kept
    ));
}

/// One clock word read back, resolved through the domain so the record names the clock number.
fn readback_clock<D>(
    windows: &mut Windows,
    id: WindowId,
    domain: &Domain<D>,
    plan: &str,
    after: &str,
    clock: ClockId<D>,
) {
    match domain.clock_offset(clock) {
        Some(offset) => {
            let word = windows.read(id, offset);
            let word = ClockWord::from_bits(word);
            record(format_args!(
                "readback plan={plan} after={after} kind=clock index={} word={:#010x} enabled={} divider={} mux={}",
                clock.index(),
                word.to_bits(),
                u32::from(word.is_enabled()),
                word.divider(),
                (word.to_bits() >> 24) & 0x3f,
            ));
        }
        None => record(format_args!(
            "readback plan={plan} after={after} kind=clock index={} refused=1",
            clock.index()
        )),
    }
}

/// One reset line read back: the status word and the assert word as they stand.
fn readback_reset<D>(
    windows: &mut Windows,
    id: WindowId,
    domain: &Domain<D>,
    plan: &str,
    after: &str,
    reset: jh7110_clock_and_reset::ResetId<D>,
) {
    match domain.reset_bit(reset) {
        Some(bit) => {
            let status = windows.read(id, bit.status_offset);
            let assert = windows.read(id, bit.assert_offset);
            record(format_args!(
                "readback plan={plan} after={after} kind=reset_status index={} word={status:#010x} assert={assert:#010x} deasserted={}",
                reset.index(),
                u32::from(is_deasserted(status, bit.mask)),
            ));
        }
        None => record(format_args!(
            "readback plan={plan} after={after} kind=reset_status index={} refused=1",
            reset.index()
        )),
    }
}

/// Every word one bring-up plan names, read back after the walk.
fn readbacks_bring_up<D>(
    windows: &mut Windows,
    id: WindowId,
    domain: &Domain<D>,
    plan: &str,
    steps: &[Step<D>],
) {
    for step in steps {
        match step {
            Step::EnableClock(clock) | Step::SelectParent { clock, .. } => {
                readback_clock(windows, id, domain, plan, "bring_up", *clock)
            }
            Step::DeassertReset(reset) => {
                readback_reset(windows, id, domain, plan, "bring_up", *reset)
            }
            _ => {}
        }
    }
}

/// Every word one teardown plan names, read back after the walk.
fn readbacks_tear_down<D>(
    windows: &mut Windows,
    id: WindowId,
    domain: &Domain<D>,
    plan: &str,
    steps: &[TearDownStep<D>],
) {
    for step in steps {
        match step {
            TearDownStep::DisableClock(clock) => {
                readback_clock(windows, id, domain, plan, "tear_down", *clock)
            }
            TearDownStep::AssertReset(reset) => {
                readback_reset(windows, id, domain, plan, "tear_down", *reset)
            }
            _ => {}
        }
    }
}

/// The refusal kind of a walk error, as one token.
fn error_kind(error: &Error) -> &'static str {
    match error {
        Error::ClockNotEnabled { .. } => "clock_not_enabled",
        Error::ClockNotDisabled { .. } => "clock_not_disabled",
        Error::ResetNotDeasserted { .. } => "reset_not_deasserted",
        Error::ResetNotAsserted { .. } => "reset_not_asserted",
        Error::ClockOutsideDomain { .. } => "clock_outside_domain",
        Error::ResetOutsideDomain { .. } => "reset_outside_domain",
        _ => "other",
    }
}

/// Runs one SYS-domain bring-up plan from a gated start, logging the walk's writes, then reads
/// back every word the plan names.
fn sys_plan(
    windows: &mut Windows,
    stem: &str,
    plan: Plan<'static, jh7110_clock_and_reset::System>,
) {
    let name: &'static str = match stem {
        "sd0" => "sd0_bring_up",
        "sd1" => "sd1_bring_up",
        "pcie" => "pcie_bring_up",
        "isp_system_1" => "isp_system_bring_up_1",
        "isp_system_2" => "isp_system_bring_up_2",
        "vout_system_1" => "vout_system_bring_up_1",
        "vout_system_2" => "vout_system_bring_up_2",
        _ => "sys_bring_up",
    };
    gate_start(windows, WindowId::System, &SYSTEM, name, plan.steps());
    windows.begin_plan(name);
    let outcome = bring_up(&SYSTEM, plan, windows, MAX_STATUS_READS);
    windows.end_plan();
    match outcome {
        Ok(up) => record(format_args!(
            "bring_up plan={name} plan_steps={} steps_taken={} was_already_up={}",
            plan.steps().len(),
            up.steps_taken(),
            u32::from(up.was_already_up())
        )),
        Err(error) => record(format_args!(
            "plan_error plan={name} step_index={} error={}",
            error.step_index(),
            error_kind(error.error())
        )),
    }
    readbacks_bring_up(windows, WindowId::System, &SYSTEM, name, plan.steps());
}

/// Runs one SYS-domain teardown plan, logging the walk's writes, then reads back every word the
/// plan names.
fn sys_tear_down(
    windows: &mut Windows,
    stem: &str,
    plan: TearDownPlan<'_, jh7110_clock_and_reset::System>,
) {
    let name: &'static str = match stem {
        "isp_system" => "isp_system_tear_down",
        "vout_system" => "vout_system_tear_down",
        _ => "sys_tear_down",
    };
    windows.begin_plan(name);
    let outcome = tear_down(&SYSTEM, plan, windows, MAX_STATUS_READS);
    windows.end_plan();
    match outcome {
        Ok(down) => record(format_args!(
            "tear_down plan={name} plan_steps={} steps_taken={} was_already_down={}",
            plan.steps().len(),
            down.steps_taken(),
            u32::from(down.was_already_down())
        )),
        Err(error) => record(format_args!(
            "plan_error plan={name} step_index={} error={}",
            error.step_index(),
            error_kind(error.error())
        )),
    }
    readbacks_tear_down(windows, WindowId::System, &SYSTEM, name, plan.steps());
}

/// The ISP SYS teardown without its network-on-chip reset, which stays released: asserting it
/// stalled a VisionFive 2 (the write to SYS offset `0x2f8`). The port's clock is gated.
fn isp_system_tear_down(windows: &mut Windows) {
    let mut kept = [TearDownStep::AssertReset(ResetId::new(0)); 8];
    let mut count = 0;
    for &step in IMAGE_SIGNAL_PROCESSOR_SYSTEM_TEAR_DOWN.steps() {
        if matches!(step, TearDownStep::AssertReset(reset) if reset.index() == NETWORK_ON_CHIP_RESETS[0])
        {
            record(format_args!(
                "gate_skip plan=isp_system_tear_down reason=network_on_chip_reset_left_released"
            ));
        } else {
            kept[count] = step;
            count += 1;
        }
    }
    sys_tear_down(windows, "isp_system", TearDownPlan::new(&kept[..count]));
}

/// Runs one single-domain bring-up plan from a gated start, as `sys_plan` does for SYS.
fn domain_plan<D>(
    windows: &mut Windows,
    id: WindowId,
    domain: &Domain<D>,
    stem: &str,
    plan: Plan<'static, D>,
) where
    Windows: RegisterAccess<D>,
{
    let name: &'static str = match stem {
        "csi_receiver_1" => "csi_receiver_bring_up_1",
        "csi_receiver_2" => "csi_receiver_bring_up_2",
        "display_controller_1" => "display_controller_bring_up_1",
        "display_controller_2" => "display_controller_bring_up_2",
        _ => "domain_bring_up",
    };
    gate_start(windows, id, domain, name, plan.steps());
    windows.begin_plan(name);
    let outcome = bring_up(domain, plan, windows, MAX_STATUS_READS);
    windows.end_plan();
    match outcome {
        Ok(up) => record(format_args!(
            "bring_up plan={name} plan_steps={} steps_taken={} was_already_up={}",
            plan.steps().len(),
            up.steps_taken(),
            u32::from(up.was_already_up())
        )),
        Err(error) => record(format_args!(
            "plan_error plan={name} step_index={} error={}",
            error.step_index(),
            error_kind(error.error())
        )),
    }
    readbacks_bring_up(windows, id, domain, name, plan.steps());
}

/// Runs one single-domain teardown plan, as `sys_tear_down` does for SYS.
fn domain_tear_down<D>(
    windows: &mut Windows,
    id: WindowId,
    domain: &Domain<D>,
    stem: &str,
    plan: TearDownPlan<'static, D>,
) where
    Windows: RegisterAccess<D>,
{
    let name: &'static str = match stem {
        "csi_receiver" => "csi_receiver_tear_down",
        "display_controller" => "display_controller_tear_down",
        _ => "domain_tear_down",
    };
    windows.begin_plan(name);
    let outcome = tear_down(domain, plan, windows, MAX_STATUS_READS);
    windows.end_plan();
    match outcome {
        Ok(down) => record(format_args!(
            "tear_down plan={name} plan_steps={} steps_taken={} was_already_down={}",
            plan.steps().len(),
            down.steps_taken(),
            u32::from(down.was_already_down())
        )),
        Err(error) => record(format_args!(
            "plan_error plan={name} step_index={} error={}",
            error.step_index(),
            error_kind(error.error())
        )),
    }
    readbacks_tear_down(windows, id, domain, name, plan.steps());
}

/// The gmac0 cycle: a gated start and a bring-up, a teardown, and a second bring-up (issues 32
/// and 33). The plan carries no transmit parent, so it is 8 steps.
fn gmac0_cycle(windows: &mut Windows) {
    use jh7110_clock_and_reset::ALWAYS_ON;
    // Gated start, each step in its own domain's window.
    let mut done = 0u32;
    let mut total = 0u32;
    for step in GMAC0_BRING_UP.steps() {
        total += 1;
        match step {
            Gmac0Step::System(inner) => {
                gate_one(windows, WindowId::System, &SYSTEM, &inner);
                done += 1;
            }
            Gmac0Step::AlwaysOn(inner) => {
                gate_one(windows, WindowId::AlwaysOn, &ALWAYS_ON, &inner);
                done += 1;
            }
        }
    }
    record(format_args!(
        "gated_start plan=gmac0_bring_up_1 window=mixed steps={total} done={done}"
    ));

    for phase in ["gmac0_bring_up_1", "gmac0_bring_up_2"] {
        windows.begin_plan(phase);
        let outcome = bring_up_gmac0(&GMAC0_BRING_UP, windows, MAX_STATUS_READS);
        windows.end_plan();
        match outcome {
            Ok(up) => record(format_args!(
                "bring_up plan={phase} plan_steps={} steps_taken={} was_already_up={}",
                GMAC0_BRING_UP.steps().count(),
                up.steps_taken(),
                u32::from(up.was_already_up())
            )),
            Err(error) => record(format_args!(
                "plan_error plan={phase} step_index={} error={}",
                error.step_index(),
                error_kind(error.error())
            )),
        }
        for step in GMAC0_BRING_UP.steps() {
            match step {
                Gmac0Step::System(inner) => {
                    readback_step(windows, WindowId::System, &SYSTEM, phase, &inner)
                }
                Gmac0Step::AlwaysOn(inner) => {
                    readback_step(windows, WindowId::AlwaysOn, &ALWAYS_ON, phase, &inner)
                }
            }
        }
        if phase == "gmac0_bring_up_1" {
            windows.begin_plan("gmac0_tear_down");
            let outcome = tear_down_gmac0(&GMAC0_TEAR_DOWN, windows, MAX_STATUS_READS);
            windows.end_plan();
            let tear_steps =
                GMAC0_TEAR_DOWN.always_on().steps().len() + GMAC0_TEAR_DOWN.system().steps().len();
            match outcome {
                Ok(down) => record(format_args!(
                    "tear_down plan=gmac0_tear_down plan_steps={tear_steps} steps_taken={} was_already_down={}",
                    down.steps_taken(),
                    u32::from(down.was_already_down())
                )),
                Err(error) => record(format_args!(
                    "plan_error plan=gmac0_tear_down step_index={} error={}",
                    error.step_index(),
                    error_kind(error.error())
                )),
            }
            readbacks_tear_down(
                windows,
                WindowId::AlwaysOn,
                &ALWAYS_ON,
                "gmac0_tear_down",
                GMAC0_TEAR_DOWN.always_on().steps(),
            );
            readbacks_tear_down(
                windows,
                WindowId::System,
                &SYSTEM,
                "gmac0_tear_down",
                GMAC0_TEAR_DOWN.system().steps(),
            );
        }
    }
}

/// Gates or asserts one bring-up step, for the mixed-domain gated start.
fn gate_one<D>(windows: &mut Windows, id: WindowId, domain: &Domain<D>, step: &Step<D>) {
    match step {
        Step::EnableClock(clock) | Step::SelectParent { clock, .. } => {
            if let Some(offset) = domain.clock_offset(*clock) {
                let word = windows.read(id, offset);
                windows.write(id, offset, word & !CLOCK_ENABLE);
            }
        }
        Step::DeassertReset(reset) => {
            if let Some(bit) = domain.reset_bit(*reset) {
                let word = windows.read(id, bit.assert_offset);
                windows.write(id, bit.assert_offset, word | bit.mask);
            }
        }
        _ => {}
    }
}

/// Reads back one bring-up step's word, for the mixed-domain plan.
fn readback_step<D>(
    windows: &mut Windows,
    id: WindowId,
    domain: &Domain<D>,
    plan: &str,
    step: &Step<D>,
) {
    match step {
        Step::EnableClock(clock) | Step::SelectParent { clock, .. } => {
            readback_clock(windows, id, domain, plan, "bring_up", *clock)
        }
        Step::DeassertReset(reset) => readback_reset(windows, id, domain, plan, "bring_up", *reset),
        _ => {}
    }
}

/// The ungated divider words bit 31 readings: the ISP clocks the brief lists and the VOUT clocks
/// 0 to 3, whose words carry no enable bit. The crate documents three of them (ISP `DOM4_APB_FUNC`
/// 0, `MIPI_RX0_PXL` 1 and `VIN_SYS` 7, VOUT `DC8200_PIX` 1) as reading bit 31 clear; all are
/// printed so the log holds the silicon answer for each.
fn ungated_readings(windows: &mut Windows) {
    for index in [0u32, 1, 2, 3, 4, 5, 7, 12] {
        let Some(offset) = IMAGE_SIGNAL_PROCESSOR.clock_offset(ClockId::new(index)) else {
            continue;
        };
        let word = windows.read(WindowId::ImageSignalProcessor, offset);
        record(format_args!(
            "nogate domain=isp index={index} word={word:#010x} bit31={}",
            (word >> 31) & 1
        ));
    }
    for index in [0u32, 1, 2, 3] {
        let Some(offset) = VIDEO_OUTPUT.clock_offset(ClockId::new(index)) else {
            continue;
        };
        let word = windows.read(WindowId::VideoOutput, offset);
        record(format_args!(
            "nogate domain=vout index={index} word={word:#010x} bit31={}",
            (word >> 31) & 1
        ));
    }
}

/// One identity word from each device the powered domains wake: the first word of the camera
/// receiver at `0x1980_0000` and of the display controller at `0x2940_0000`, as issue 49 asks.
fn device_ids(windows: &mut Windows) {
    let camera = windows.read(WindowId::CameraReceiver, 0);
    record(format_args!(
        "device_id device=csi2rx offset=0x0 value={camera:#010x}"
    ));
    let display = windows.read(WindowId::DisplayController, 0);
    record(format_args!(
        "device_id device=dc8200 offset=0x0 value={display:#010x}"
    ));
}

/// Which half of [`rates`] to read: the ISP and VOUT words hang the bus before their domains are up.
#[derive(Clone, Copy, PartialEq)]
enum Rates {
    System,
    IspVout,
}

/// Issue 36's board half: the SYS, STG, always-on, ISP and VOUT clock words as firmware left
/// them, PLL2's rate from its syscon words, and `clock_hertz` for the oscillator and PLL2
/// rooted SYS chain (`bus_root`, `nocstg_bus`, `axi_cfg0`, `stg_axiahb`, `ahb0`, `apb_bus`)
/// and for ISP and VOUT clocks through their SYS parents. Each candidate prints its raw word,
/// divider and multiplexer beside the rate, or the refusal kind.
fn rates(windows: &mut Windows, which: Rates) {
    let mut system_words = [0u32; SYSTEM_CLOCKS];
    for (index, word) in system_words.iter_mut().enumerate() {
        *word = windows.read(WindowId::System, (index as u32) * 4);
    }
    let mut stg_words = [0u32; SYSTEM_TOP_GROUP_CLOCKS];
    for (index, word) in stg_words.iter_mut().enumerate() {
        *word = windows.read(WindowId::SystemTopGroup, (index as u32) * 4);
    }
    let mut aon_words = [0u32; ALWAYS_ON_CLOCKS];
    for (index, word) in aon_words.iter_mut().enumerate() {
        *word = windows.read(WindowId::AlwaysOn, (index as u32) * 4);
    }
    let mut isp_words = [0u32; IMAGE_SIGNAL_PROCESSOR_CLOCKS];
    if which == Rates::IspVout {
        for (index, word) in isp_words.iter_mut().enumerate() {
            *word = windows.read(WindowId::ImageSignalProcessor, (index as u32) * 4);
        }
    }
    let mut vout_words = [0u32; VIDEO_OUTPUT_CLOCKS];
    if which == Rates::IspVout {
        for (index, word) in vout_words.iter_mut().enumerate() {
            *word = windows.read(WindowId::VideoOutput, (index as u32) * 4);
        }
    }

    let syscon_2c = windows.read(WindowId::SystemController, 0x2c);
    let syscon_30 = windows.read(WindowId::SystemController, 0x30);
    let syscon_34 = windows.read(WindowId::SystemController, 0x34);
    // PLL2's rate through the crate's own arithmetic: `axi_cfg0`'s helper with `bus_root` forced
    // to its PLL2 input and a divider field of zero (a one-based divider of 1) answers the
    // loop's own rate.
    let pll_words = InterIntegratedCircuitClockWords {
        bus_root: 1 << 24,
        advanced_extensible_interface_configuration_0: 0,
        system_top_group_advanced_extensible_interface_advanced_high_performance_bus: 0,
        advanced_peripheral_bus_function: 0,
        phase_locked_loop_2_dacpd_dsmpd_and_feedback_divider_word: syscon_2c,
        phase_locked_loop_2_post_divider_1_word: syscon_30,
        phase_locked_loop_2_pre_divider_word: syscon_34,
    };
    let pll2_hertz = advanced_extensible_interface_configuration_0_hertz(&pll_words);
    record(format_args!(
        "pll2 word_2c={syscon_2c:#010x} word_30={syscon_30:#010x} word_34={syscon_34:#010x} hertz={pll2_hertz} base={SYSTEM_CONTROLLER_BASE_PHYSICAL_ADDRESS:#x}"
    ));

    let words = ClockWords::new()
        .with_system(&system_words)
        .with_system_top_group(&stg_words)
        .with_always_on(&aon_words)
        .with_image_signal_processor(&isp_words)
        .with_video_output(&vout_words);
    let mut source_rates = ClockSourceRates::new(OSCILLATOR_HERTZ);
    source_rates.phase_locked_loop_2_hertz = pll2_hertz;

    if which == Rates::System {
        for index in [5u32, 6, 7, 8, 9, 11] {
            price_clock(
                "sys",
                index,
                system_words[index as usize],
                RateClock::System(index),
                &words,
                &source_rates,
            );
        }
        // The two more that `clock_rate_probe` compares with a board measurement.
        #[cfg(feature = "clock_rate_probe")]
        for index in [
            jh7110_clock_and_reset::SYSTEM_CLOCK_PERIPHERAL_ROOT.index(),
            jh7110_clock_and_reset::SYSTEM_CLOCK_PULSE_WIDTH_MODULATION_ADVANCED_PERIPHERAL_BUS
                .index(),
        ] {
            price_clock(
                "sys",
                index,
                system_words[index as usize],
                RateClock::System(index),
                &words,
                &source_rates,
            );
        }
        return;
    }
    for index in [0u32, 1, 6, 8] {
        price_clock(
            "isp",
            index,
            isp_words[index as usize],
            RateClock::ImageSignalProcessor(index),
            &words,
            &source_rates,
        );
    }
    for index in [0u32, 1, 4, 5] {
        price_clock(
            "vout",
            index,
            vout_words[index as usize],
            RateClock::VideoOutput(index),
            &words,
            &source_rates,
        );
    }
}

/// Prices one clock with `clock_hertz`, printing its raw word, divider and multiplexer beside
/// the rate, or the refusal kind.
fn price_clock(
    tag: &str,
    index: u32,
    word_bits: u32,
    clock: RateClock,
    words: &ClockWords,
    source_rates: &ClockSourceRates,
) {
    let word = ClockWord::from_bits(word_bits);
    match clock_hertz(clock, words, source_rates) {
        Ok(hertz) => record(format_args!(
            "rate clock={tag}{index} index={index} word={word_bits:#010x} divider={} mux={} enabled={} hertz={hertz}",
            word.divider(),
            (word_bits >> 24) & 0x3f,
            u32::from(word.is_enabled()),
        )),
        Err(error) => record(format_args!(
            "rate_error clock={tag}{index} index={index} word={word_bits:#010x} divider={} mux={} error={}",
            word.divider(),
            (word_bits >> 24) & 0x3f,
            rate_error_kind(&error),
        )),
    }
}

/// The refusal kind of a `clock_hertz` refusal, as one token.
fn rate_error_kind(error: &RateError) -> &'static str {
    match error {
        RateError::UnknownClock { .. } => "unknown_clock",
        RateError::WordNotSupplied { .. } => "word_not_supplied",
        RateError::ParentNotAnInput { .. } => "parent_not_an_input",
        RateError::ZeroDivider { .. } => "zero_divider",
        RateError::DividerFormatUnsettled { .. } => "divider_format_unsettled",
        RateError::RateNotSupplied { .. } => "rate_not_supplied",
        RateError::ChainTooLong => "chain_too_long",
        _ => "other",
    }
}
