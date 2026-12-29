//! The audio bench boot's watch: a kernel thread beside the boot thread that samples the DMA
//! engine's registers and the descriptors' valid bits while the first laps play, prints them, and
//! ends a boot that hangs with a verdict of its own at [`DEADLINE_SECONDS`].
//!
//! Exactly one side prints the verdict: whichever takes it first ([`take_verdict`]). The boot
//! thread may hang inside an IPC call to the driver, which is why the deadline is a second thread.
//!
//! Name: provisional, minted 2026-12-12 (UTC) by milestone/1172-pwmdac-audio-out.

use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use driver_process_contract::jh7110_audio_output::RING_OFFSET_BYTES;
use jh7110_audio_output::direct_memory_access::{
    self as engine, CHANNEL, DESCRIPTOR_BYTES, DESCRIPTOR_CONTROL_OFFSET_BYTES,
};
use memory_address_kinds::PhysicalMemoryAddress;

use crate::arch::mmu::phys_to_virt;
use crate::{arch, println};

/// How long the boot may take, from [`start`] to its verdict, before the watch prints one. The
/// program plays for 10 seconds; the rest is the driver's start and the bench's own lines.
///
/// Name: provisional.
pub(crate) const DEADLINE_SECONDS: u64 = 30;

/// How many samples of the engine's registers the watch takes once the engine starts.
const SAMPLES: usize = 96;

/// The time between two samples: 96 of them cover about half a second, more than one lap of the
/// driver's default ring.
const SAMPLE_MILLISECONDS: u64 = 5;

/// What the boot is doing, for the deadline's verdict to name.
///
/// Name: provisional.
#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum Step {
    StartingDriver,
    Opening,
    Starting,
    Writing,
    Stopping,
    Closing,
}

impl Step {
    const NAMES: [&'static str; 6] = [
        "starting the driver",
        "OPEN",
        "START",
        "WRITE",
        "STOP",
        "CLOSE",
    ];
}

static VERDICT_CLAIMED: AtomicBool = AtomicBool::new(false);
static STEP: AtomicUsize = AtomicUsize::new(Step::StartingDriver as usize);
static FRAME: AtomicU64 = AtomicU64::new(0);
/// The DMA region's physical address, set once the driver started; 0 before.
static REGION: AtomicU64 = AtomicU64::new(0);
/// The ring's block size in bytes and its block count, set at `OPEN`.
static BLOCK_BYTES: AtomicU64 = AtomicU64::new(0);
static BLOCKS: AtomicU64 = AtomicU64::new(0);
/// The engine was started: the watch samples from now.
static ENGINE_STARTED: AtomicBool = AtomicBool::new(false);

/// Take the right to print the verdict; `false` when the other side already has.
///
/// Name: provisional, minted 2026-12-12 (UTC) by milestone/1172-pwmdac-audio-out.
pub(crate) fn take_verdict() -> bool {
    !VERDICT_CLAIMED.swap(true, Ordering::AcqRel)
}

/// Record what the boot is doing, and at which frame of the program.
///
/// Name: provisional.
pub(crate) fn step(step: Step, frame: u64) {
    FRAME.store(frame, Ordering::Relaxed);
    STEP.store(step as usize, Ordering::Release);
}

/// The driver started with its DMA region at `region_physical_address`.
///
/// Name: provisional.
pub(crate) fn driver_started(region_physical_address: u64) {
    REGION.store(region_physical_address, Ordering::Release);
}

/// The driver opened a ring of `blocks` blocks of `block_frames` frames and the engine started:
/// the watch samples from now.
///
/// Name: provisional.
pub(crate) fn engine_started(blocks: u32, block_frames: u32) {
    BLOCK_BYTES.store(u64::from(block_frames) * 4, Ordering::Relaxed);
    BLOCKS.store(u64::from(blocks), Ordering::Relaxed);
    ENGINE_STARTED.store(true, Ordering::Release);
}

/// Start the watch thread; `None` when no thread could be made, and then the boot runs without a
/// deadline.
///
/// Name: provisional, minted 2026-12-12 (UTC) by milestone/1172-pwmdac-audio-out.
pub(crate) fn start() -> Option<()> {
    let frequency = arch::timer::frequency();
    let deadline = arch::timer::now().saturating_add(DEADLINE_SECONDS.saturating_mul(frequency));
    crate::sched::spawn(move || watch(deadline, frequency)).map(|_| ())
}

/// One sample: ticks since the engine started, then the channel's source address, link pointer
/// and the engine's channel enable word.
type Sample = [u64; 4];

/// Read the engine register at `offset`.
fn engine_read(offset: u32) -> u64 {
    let address = phys_to_virt(PhysicalMemoryAddress::new(
        engine::BASE_PHYSICAL_ADDRESS + offset as u64,
    ))
    .get() as *const u64;
    // SAFETY: `mmu::map_everything` maps the engine's first page device-typed in this build (its
    // step 6h), and every offset read here is an aligned 64-bit register inside it. Reading these
    // registers has no side effect on the engine.
    unsafe { core::ptr::read_volatile(address) }
}

/// The watch thread: sample while the first laps play, print them, then wait out the deadline.
fn watch(deadline: u64, frequency: u64) {
    let period = (frequency * SAMPLE_MILLISECONDS / 1_000).max(1);
    let mut samples = [[0u64; 4]; SAMPLES];
    let mut seen_clear = 0u64;
    let mut taken = 0;
    let mut first = 0;
    let mut next = 0;
    loop {
        if VERDICT_CLAIMED.load(Ordering::Acquire) {
            return;
        }
        let now = arch::timer::now();
        if now >= deadline {
            if take_verdict() {
                hung();
            }
            return;
        }
        if taken < SAMPLES && ENGINE_STARTED.load(Ordering::Acquire) && now >= next {
            if taken == 0 {
                first = now;
            }
            samples[taken] = [
                now - first,
                engine_read(engine::channel_source_address_register(CHANNEL)),
                engine_read(engine::channel_link_pointer_register(CHANNEL)),
                engine_read(engine::CHANNEL_ENABLE_REGISTER),
            ];
            seen_clear |= descriptors_clear();
            taken += 1;
            next = now + period;
            if taken == SAMPLES {
                print_samples(&samples, frequency);
                print_write_back(seen_clear);
            }
        }
        crate::sched::yield_now();
    }
}

/// The deadline passed with no verdict: print one naming where the boot stood, and halt.
fn hung() -> ! {
    let step = Step::NAMES[STEP.load(Ordering::Acquire)];
    let frame = FRAME.load(Ordering::Relaxed);
    println!(
        "audio-bench: verdict FAILED: no verdict within {DEADLINE_SECONDS} s, {}",
        format_args!("last step {step} at frame {frame}")
    );
    if REGION.load(Ordering::Acquire) != 0 {
        println!(
            "audio-bench: engine now: source {:#x} link {:#x} enable {:#x}",
            engine_read(engine::channel_source_address_register(CHANNEL)),
            engine_read(engine::channel_link_pointer_register(CHANNEL)),
            engine_read(engine::CHANNEL_ENABLE_REGISTER)
        );
    }
    println!("audio-bench: done, halting.");
    arch::halt(arch::HaltReason::measurement_boot());
}

/// Print each sample with the block its source address and link pointer name, so a board run can
/// tell which reading follows the block being played (the crate's BUGS).
fn print_samples(samples: &[Sample], frequency: u64) {
    let region = REGION.load(Ordering::Acquire);
    let ring = region + RING_OFFSET_BYTES;
    let block_bytes = BLOCK_BYTES.load(Ordering::Relaxed).max(1);
    for &[ticks, source, link, enable] in samples {
        let block = source.checked_sub(ring).map(|o| o / block_bytes);
        let descriptor = (link & !(DESCRIPTOR_BYTES - 1))
            .checked_sub(region)
            .map(|o| o / DESCRIPTOR_BYTES);
        println!(
            "audio-bench: engine +{} us source {source:#x} (block {block:?}) {}",
            ticks * 1_000_000 / frequency,
            format_args!("link {link:#x} (descriptor {descriptor:?}) enable {enable:#x}")
        );
    }
}

/// A mask of the descriptors whose control word the processor reads with the valid bit (63)
/// clear. The engine's write-back clears it in each descriptor it finished; the driver sets it
/// again at its next poll.
fn descriptors_clear() -> u64 {
    let region = REGION.load(Ordering::Acquire);
    let mut clear = 0;
    for index in 0..BLOCKS.load(Ordering::Relaxed).min(64) {
        let address = phys_to_virt(PhysicalMemoryAddress::new(
            region + index * DESCRIPTOR_BYTES + DESCRIPTOR_CONTROL_OFFSET_BYTES,
        ))
        .get() as *const u64;
        // SAFETY: the service allocated the DMA region from memory the direct map covers, and the
        // descriptors lie in its first page, one aligned 64-bit word each. The driver and the
        // engine write them; the value read is printed, never acted on.
        let control = unsafe { core::ptr::read_volatile(address) };
        if control >> 63 == 0 {
            clear |= 1 << index;
        }
    }
    clear
}

/// Print which descriptors the processor saw the engine's write-back clear. None seen while the
/// source address moved through the ring is a write-back the processor does not see: the engine's
/// writes are not coherent with its caches (the crate's BUGS).
fn print_write_back(seen_clear: u64) {
    let blocks = BLOCKS.load(Ordering::Relaxed);
    println!(
        "audio-bench: write-back seen on {} of {blocks} descriptors (mask {seen_clear:#x})",
        seen_clear.count_ones()
    );
}
