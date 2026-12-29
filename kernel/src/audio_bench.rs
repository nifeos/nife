//! radon's audio bench boot, behind `audio_bench`, riscv64 only: the board run milestone 1172
//! (audio on radon: a tone out of the 3.5 mm jack, then I2S) asks for.
//!
//! [`run`] replaces the hand-over. It routes the converter's two outputs to the jack's pads,
//! starts the EL0 driver `jh7110_audio_output` and plays [`PROGRAM`] through interface 28 as its
//! one client, then stops and closes the driver, prints a `verdict` line and halts. A person at the
//! jack hears whether each segment came out of the side it names; the boot cannot. The driver's DMA
//! is not confined, so the boot needs the owner's word
//! `nife.unconfined=pulse_width_modulation_audio` and a `bench_driver_under_test` build naming the
//! same driver. A second kernel thread (`crate::audio_bench_watch`) samples the engine while the first laps play and
//! prints a `verdict FAILED` of its own if the boot has none within its deadline.
//!
//! # BUGS
//!
//! - `STOP` drops what the ring still holds, so the last segment is cut short by up to one ring,
//!   about a third of a second at the driver's default sizes.
//! - The pin routing is the kernel's write, not the driver's: no process owns the pin mux yet.
//!
//! Name: provisional, minted 2026-12-10 (UTC) by milestone/1172-pwmdac-audio-out. Considered
//! `tone_bench` (names what it plays, not what it measures).

use jh7110_audio_output::converter;
use memory_address_kinds::PhysicalMemoryAddress;
use moho_abi::audio_output::{
    self as audio, DRIVER_DEFAULT, Encoding, Format, Opened, Operation, Position,
};

use crate::arch::mmu::phys_to_virt;
use crate::audio_bench_watch::{self as watch, Step};
use crate::user::jh7110_audio_output_service as service;
use crate::{arch, println};

/// Bytes of the pin mux this boot maps and touches: every word `converter::pin_routing` names.
pub(crate) const PIN_MULTIPLEXER_MAPPED_BYTES: u64 = 0x1000;

/// The rate the boot asks for; the driver answers with the nearest its clock makes.
const WANTED_RATE_HERTZ: u32 = 48_000;

/// The tone's frequency.
const TONE_HERTZ: u64 = 1_000;

/// The tone's peak, a quarter of full scale: quiet enough for headphones. The tone is a triangle
/// wave, since the kernel has no floating point.
const TONE_PEAK: i32 = 8_192;

/// One segment of the program: how long, and which sides carry the tone.
struct Segment {
    name: &'static str,
    seconds: u32,
    left: bool,
    right: bool,
}

/// What the boot plays, in order.
const PROGRAM: [Segment; 4] = [
    Segment {
        name: "silence",
        seconds: 1,
        left: false,
        right: false,
    },
    Segment {
        name: "left only",
        seconds: 4,
        left: true,
        right: false,
    },
    Segment {
        name: "right only",
        seconds: 4,
        left: false,
        right: true,
    },
    Segment {
        name: "both",
        seconds: 1,
        left: true,
        right: true,
    },
];

/// Play the program, print the verdict, and never come back.
///
/// Name: provisional, the name every measurement boot's entry takes.
pub fn run() -> ! {
    println!();
    println!("audio-bench: start");
    if watch::start().is_none() {
        println!("audio-bench: no thread for the watch; this boot has no deadline");
    }
    let verdict = play();
    if !watch::take_verdict() {
        // The watch's deadline passed first: it prints the verdict and halts.
        loop {
            crate::sched::yield_now();
        }
    }
    println!("audio-bench: verdict {verdict}");
    println!("audio-bench: done, halting.");
    arch::halt(arch::HaltReason::measurement_boot());
}

/// Route the converter's outputs to the jack's pads, printing each word before and after.
fn route_pins() {
    for store in converter::pin_routing(converter::VISIONFIVE_2_JACK) {
        let address = phys_to_virt(PhysicalMemoryAddress::new(
            converter::PIN_MULTIPLEXER_BASE_PHYSICAL_ADDRESS + store.offset() as u64,
        ))
        .get() as *mut u32;
        // SAFETY: `mmu::map_everything` maps the pin mux's first page device-typed in this build
        // (its step 6h), and every offset `pin_routing` names is an aligned word inside it. The
        // boot thread is the only writer of the pin mux in a measurement boot, so the
        // read-modify-write keeps the word's other pads as found.
        let (before, after) = unsafe {
            let before = core::ptr::read_volatile(address);
            core::ptr::write_volatile(address, store.apply(before));
            (before, core::ptr::read_volatile(address))
        };
        println!(
            "audio-bench: pin mux {:#x} {before:#010x} -> {after:#010x}",
            store.offset()
        );
    }
}

/// One frame of `segment` at frame `n` of a stream at `rate`: the tone on each side the segment
/// names, silence on the other.
fn frame(segment: &Segment, n: u64, rate: u64) -> u32 {
    // A triangle wave: the phase in 1/65536ths of a period, up for the first half, down for the
    // second.
    let phase = (n * TONE_HERTZ * 65_536 / rate) % 65_536;
    let ramp = if phase < 32_768 {
        phase as i32
    } else {
        65_536 - phase as i32
    };
    let tone = (ramp - 16_384) * TONE_PEAK / 16_384;
    let sample = |on: bool| if on { tone as i16 } else { 0 };
    converter::stereo_word(sample(segment.left), sample(segment.right))
}

/// Start the driver and wait for its readiness signal, printing what it reports; on a refusal,
/// the verdict to print.
fn started(image: &'static [u8]) -> Result<service::Wiring, &'static str> {
    let w = match service::start(image) {
        Ok(w) => w,
        Err(service::NotStarted::NotAdmitted(why)) => {
            println!(
                "audio-bench: the DMA gate refused the driver ({why:?}); the owner's word is {}",
                "nife.unconfined=pulse_width_modulation_audio"
            );
            return Err("FAILED: the DMA gate refused the driver");
        }
        Err(why) => {
            println!("audio-bench: the driver did not start: {why:?}");
            return Err("FAILED: the driver did not start");
        }
    };
    println!(
        "audio-bench: core clock {} Hz, DMA region {:#x}, transfer region {:#x}",
        w.core_clock_hertz,
        w.region_phys.get(),
        w.transfer_phys.get()
    );
    watch::driver_started(w.region_phys.get());
    let ready = crate::sched::ipc_receive(w.ready);
    if ready[0] != caretaker_start_conventions::READY {
        println!(
            "audio-bench: the driver stopped at step {:#x} ({:#x}, {:#x})",
            ready[0], ready[1], ready[2]
        );
        return Err("FAILED: the driver did not come up");
    }
    Ok(w)
}

/// Everything [`run`] does before its verdict; the verdict line's text after `verdict `.
fn play() -> &'static str {
    let Some(image) = crate::trust::require_program("jh7110_audio_output") else {
        return "SKIPPED: the archive has no jh7110_audio_output";
    };
    route_pins();
    watch::step(Step::StartingDriver, 0);
    let w = match started(image) {
        Ok(w) => w,
        Err(verdict) => return verdict,
    };
    let call = |words: (u64, u64)| {
        let [r0, r1, _] = crate::sched::ipc_call(w.request, [words.0, words.1]);
        (r0, r1)
    };
    let bare = |operation| call((audio::bare(operation).expect("a bare operation"), 0));

    let Ok(wanted) = Format::new(Encoding::Signed16LittleEndian, 2, WANTED_RATE_HERTZ) else {
        return "FAILED: the wanted format";
    };
    watch::step(Step::Opening, 0);
    let opened = call(audio::open(wanted, DRIVER_DEFAULT, DRIVER_DEFAULT));
    let Ok(opened) = Opened::decode(opened.0, opened.1) else {
        println!("audio-bench: OPEN answered {:#x} {:#x}", opened.0, opened.1);
        return "FAILED: OPEN";
    };
    let rate = opened.format().rate_hertz();
    println!(
        "audio-bench: opened at {rate} Hz, {} channels, ring {} frames, block {} frames, {}",
        opened.format().channels(),
        opened.ring_frames(),
        opened.block_frames(),
        format_args!(
            "divider {}",
            converter::nearest_divider(w.core_clock_hertz, u64::from(WANTED_RATE_HERTZ)).get()
        )
    );
    watch::step(Step::Starting, 0);
    let start = bare(Operation::START);
    if audio::acknowledged(start.0, start.1).is_err() {
        return "FAILED: START";
    }
    let blocks = opened.ring_frames() / opened.block_frames();
    watch::engine_started(blocks, opened.block_frames());

    // SAFETY: the service allocated these pages for the driver and its one client, which this boot
    // thread now is; the direct map covers them, and the driver reads them only inside a WRITE.
    let transfer = unsafe {
        core::slice::from_raw_parts_mut(
            phys_to_virt(w.transfer_phys).get() as *mut u32,
            audio::TRANSFER_BYTES / 4,
        )
    };
    let chunk = transfer.len() as u64;
    let mut n = 0u64;
    for segment in &PROGRAM {
        println!(
            "audio-bench: playing {} for {} s at frame {n}",
            segment.name, segment.seconds
        );
        let end = n + u64::from(segment.seconds) * u64::from(rate);
        while n < end {
            let frames = (end - n).min(chunk);
            for (k, slot) in transfer.iter_mut().take(frames as usize).enumerate() {
                *slot = frame(segment, n + k as u64, u64::from(rate));
            }
            let position = bare(Operation::POSITION);
            match Position::decode(position.0, position.1) {
                Ok(p) => println!(
                    "audio-bench: WRITE {frames} at frame {n}; {} played, {} silence so far",
                    p.played_frames(),
                    p.silence_frames()
                ),
                Err(e) => println!("audio-bench: WRITE {frames} at frame {n}; POSITION {e:?}"),
            }
            watch::step(Step::Writing, n);
            let words = call((audio::write(frames as u32).expect("a chunk is in range"), 0));
            if let Err(e) = audio::acknowledged(words.0, words.1) {
                println!("audio-bench: WRITE at frame {n} answered {e:?}");
                return "FAILED: WRITE";
            }
            n += frames;
        }
    }

    watch::step(Step::Stopping, n);
    let stop = bare(Operation::STOP);
    let position = bare(Operation::POSITION);
    watch::step(Step::Closing, n);
    let close = bare(Operation::CLOSE);
    match Position::decode(position.0, position.1) {
        Ok(p) => println!(
            "audio-bench: position {} frames played, {} frames of silence, {n} written",
            p.played_frames(),
            p.silence_frames()
        ),
        Err(e) => println!("audio-bench: POSITION answered {e:?}"),
    }
    if audio::acknowledged(stop.0, stop.1).is_err() {
        return "FAILED: STOP";
    }
    if audio::acknowledged(close.0, close.1).is_err() {
        return "FAILED: CLOSE";
    }
    "PLAYED: listen for the tone on the left, then the right, then both"
}
