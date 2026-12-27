//! Board measurements that need more than the crate's windows (feature `measure`): computed against
//! measured rates (partsfoundry/jh7110_clock_and_reset issue 36), the zero divider and the UART3
//! reset rate (issue 32), and the identification words issue 49 asks for.
//!
//! Name: provisional, minted 2026-12-27 (UTC) by lane/bench-payloads-self-reset.

use core::ptr::{read_volatile, write_volatile};

use crate::console::record;
use crate::device::{WindowId, Windows};
use crate::machine::ticks;

/// DW APB UART3, `reg-shift` 2, and the PWM's first channel (both from the upstream `jh7110.dtsi`).
const UART3: u64 = 0x1200_0000;
const PWM: u64 = 0x120d_0000;
const OSCILLATOR_HERTZ: u64 = 24_000_000;
const CHARACTERS: u64 = 2_000;

fn read(address: u64) -> u32 {
    // SAFETY: every address passed here is a device register reached physically with paging off.
    unsafe { read_volatile(address as *const u32) }
}

fn write(address: u64, value: u32) {
    // SAFETY: as `read`.
    unsafe { write_volatile(address as *mut u32, value) }
}

fn cycles() -> u64 {
    let c: u64;
    // SAFETY: reads a counter; OpenSBI delegates it to S-mode.
    unsafe { core::arch::asm!("rdcycle {}", out(reg) c) };
    c
}

/// PLL0 as Linux's `clk-starfive-jh7110-pll.c` reads it from the syscon.
fn pll0(windows: &mut Windows, timebase: u64) {
    let pd = windows.read(WindowId::SystemController, 0x18);
    let fb = windows.read(WindowId::SystemController, 0x1c);
    let frac = windows.read(WindowId::SystemController, 0x20);
    let pre = windows.read(WindowId::SystemController, 0x24);
    let feedback = u64::from(fb & 0xfff);
    let pre_divider = u64::from(pre & 0x3f);
    let post = (frac >> 28) & 3;
    let integer_mode = (pd >> 24) & 3 == 3;
    let fraction = if integer_mode {
        0
    } else {
        u64::from(frac & 0x00ff_ffff)
    };
    let pll_hertz = if pre_divider == 0 {
        0
    } else {
        ((OSCILLATOR_HERTZ * feedback + ((OSCILLATOR_HERTZ * fraction) >> 24)) / pre_divider)
            >> post
    };
    let root = windows.read(WindowId::System, 0x0);
    let core = windows.read(WindowId::System, 0x4);
    let root_from_pll0 = (root >> 24) & 0x3f == 1;
    let divider = u64::from(core & 0x00ff_ffff).max(1);
    record(format_args!(
        "pll0 word_18={pd:#010x} word_1c={fb:#010x} word_20={frac:#010x} word_24={pre:#010x} integer={} hertz={pll_hertz}",
        u32::from(integer_mode)
    ));
    let (start_cycles, start) = (cycles(), ticks());
    while ticks() - start < timebase {}
    let (end_cycles, end) = (cycles(), ticks());
    let measured = (end_cycles - start_cycles) * timebase / (end - start);
    record(format_args!(
        "measured clock=cpu_core cpu_root_word={root:#010x} cpu_core_word={core:#010x} root_is_pll0={} computed_hertz={} measured_hertz={measured}",
        u32::from(root_from_pll0),
        pll_hertz / divider
    ));
}

/// The PWM's counter runs on `pwm_apb` (SYS clock 121, reset 108).
fn pwm(windows: &mut Windows, timebase: u64) {
    let clock = windows.read(WindowId::System, 121 * 4);
    let reset = windows.read(WindowId::System, 0x304);
    windows.write(WindowId::System, 121 * 4, clock | 0x8000_0000);
    windows.write(WindowId::System, 0x304, reset & !(1 << 12));
    write(PWM + 0xc, 0);
    write(PWM, 0);
    write(PWM + 0x8, 0xffff_ffff);
    write(PWM + 0x4, 0x7fff_ffff);
    write(PWM + 0xc, 1);
    let (a, start) = (read(PWM), ticks());
    while ticks() - start < timebase / 10 {}
    let (b, end) = (read(PWM), ticks());
    let measured = u64::from(b.wrapping_sub(a)) * timebase / (end - start);
    record(format_args!(
        "measured clock=pwm_apb first={a} second={b} measured_hertz={measured}"
    ));
    write(PWM + 0xc, 0);
    windows.write(WindowId::System, 0x304, reset);
    windows.write(WindowId::System, 121 * 4, clock);
}

/// Waits for `mask` in UART3's line status, at most two seconds.
fn line_status(mask: u32, timebase: u64) -> bool {
    let start = ticks();
    while read(UART3 + 0x14) & mask == 0 {
        if ticks() - start > 2 * timebase {
            return false;
        }
    }
    true
}

/// UART3's core rate with its clock word set to `word`, timed by sending characters at divisor 1
/// (16 core cycles a bit, 10 bits a character). The pins are not muxed, so nothing leaves the chip.
fn uart3_at(windows: &mut Windows, label: &str, word: u32, timebase: u64) {
    windows.write(WindowId::System, 152 * 4, word);
    let read_back = windows.read(WindowId::System, 152 * 4);
    write(UART3 + 0x0c, 0x80);
    write(UART3, 1);
    write(UART3 + 0x04, 0);
    write(UART3 + 0x0c, 0x03);
    write(UART3 + 0x08, 0);
    let mut sent = 0;
    let mut ok = line_status(0x40, timebase);
    let start = ticks();
    while ok && sent < CHARACTERS && ticks() - start < 5 * timebase {
        ok = line_status(0x20, timebase);
        if ok {
            write(UART3, 0x55);
            sent += 1;
        }
    }
    ok = ok && line_status(0x40, timebase);
    let elapsed = ticks() - start;
    let measured = if ok && elapsed != 0 {
        sent * 160 * timebase / elapsed
    } else {
        0
    };
    record(format_args!(
        "uart3 label={label} wrote={word:#010x} read={read_back:#010x} characters={sent} ticks={elapsed} completed={} core_hertz={measured}",
        u32::from(ok)
    ));
}

fn uart3(windows: &mut Windows, timebase: u64) {
    let apb = windows.read(WindowId::System, 151 * 4);
    let core = windows.read(WindowId::System, 152 * 4);
    let reset = windows.read(WindowId::System, 0x300);
    let root = windows.read(WindowId::System, 4 * 4);
    record(format_args!(
        "uart3_found apb_word={apb:#010x} core_word={core:#010x} reset_word={reset:#010x} perh_root_word={root:#010x}"
    ));
    windows.write(WindowId::System, 151 * 4, apb | 0x8000_0000);
    windows.write(WindowId::System, 0x300, reset & !(3 << 25));
    uart3_at(windows, "found", core | 0x8000_0000, timebase);
    uart3_at(windows, "manual_reset_0a00", 0x8000_0a00, timebase);
    uart3_at(windows, "whole_0100", 0x8000_0100, timebase);
    uart3_at(windows, "whole_0400", 0x8000_0400, timebase);
    uart3_at(windows, "whole_0001", 0x8000_0001, timebase);
    uart3_at(windows, "zero_divider", 0x8000_0000, timebase);
    uart3_at(windows, "restored", core | 0x8000_0000, timebase);
    windows.write(WindowId::System, 152 * 4, core);
    windows.write(WindowId::System, 0x300, reset);
    windows.write(WindowId::System, 151 * 4, apb);
}

pub(crate) fn rates(windows: &mut Windows, timebase: u64) {
    pll0(windows, timebase);
    pwm(windows, timebase);
    uart3(windows, timebase);
}

/// DC8200 chip model, revision and customer (Linux `vs_dc_top_regs.h`), and the Cadence camera
/// receiver's `DEVICE_CFG`, the read-only capability word Linux sizes its lanes and streams from.
pub(crate) fn identification(windows: &mut Windows) {
    for (name, offset) in [
        ("chip_model", 0x20),
        ("chip_revision", 0x24),
        ("customer_id", 0x30),
    ] {
        let value = windows.read(WindowId::DisplayController, offset);
        record(format_args!(
            "device_id device=dc8200 register={name} offset={offset:#x} value={value:#010x}"
        ));
    }
    let config = windows.read(WindowId::CameraReceiver, 0);
    record(format_args!(
        "device_id device=csi2rx register=device_config value={config:#010x} lanes={} streams={} internal_dphy={}",
        config & 7,
        (config >> 4) & 7,
        (config >> 3) & 1
    ));
}
