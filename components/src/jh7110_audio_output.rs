#![doc = include_str!("jh7110_audio_output/jh7110_audio_output.md")]
//! Name: provisional. After the crate it walks, `jh7110_audio_output`.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68 (code-quality gates: one
// lint policy)'s ratchet tracks (§107 (`missing_docs` moves to `workspace.lints.rust`, opt-out
// rather than opt-in)).
#![allow(missing_docs)]
#![no_main]

use driver_process_contract::jh7110_audio_output::{
    CONVERTER_KIND, DIRECT_MEMORY_ACCESS_REGION_KIND, DIRECT_MEMORY_ACCESS_REGION_PAGES,
    DIRECT_MEMORY_ACCESS_REGISTER_KIND, Handoff, NOTIFICATION_SLOT, READY_SLOT, REQUEST_SLOT,
    RING_OFFSET_BYTES as RING_OFFSET, TIMER_SLOT, TRANSFER_KIND,
};
use jh7110_audio_output::converter;
use jh7110_audio_output::direct_memory_access::{
    self as engine, CHANNEL, DESCRIPTOR_BYTES, DESCRIPTOR_CONTROL_OFFSET_BYTES, LoopingChain,
};
use jh7110_audio_output::ring::{self, Geometry, Limits, Ring};
use moho_abi::audio_output::{self as audio, Encoding, Format, Opened, Position, Request, refusal};
use moho_abi::layout::PAGE_BYTES;
use moho_abi::served_versions::ServedVersions;
use moho_abi::service_error::Code;
use startup_page_contract::StartupWindow;
use user_mode_runtime::mapped_window::{MappedWindow, doorbell_barrier};
use user_mode_runtime::{
    Message, Received, Reply, counter_hertz, counter_ticks, exit, receive_capability_message,
    reply, send, timer_arm,
};

/// Readiness words that are not [`caretaker_start_conventions::READY`]: which step failed.
const STEP_BAD_HANDOFF: u64 = 1;

/// How often the driver looks at the engine while it plays: a quarter of the default block.
const POLL_MILLISECONDS: u64 = 5;

/// One frame in the ring: a stereo word, two signed 16-bit samples.
const RING_FRAME_BYTES: u64 = 4;

/// The converter's register page.
// SAFETY: the spawner lists this page and maps it device-typed before `_start` runs.
static CONVERTER: StartupWindow = unsafe { StartupWindow::new(CONVERTER_KIND, PAGE_BYTES) };
/// The DMA engine's first page.
// SAFETY: as `CONVERTER`.
static ENGINE: StartupWindow =
    unsafe { StartupWindow::new(DIRECT_MEMORY_ACCESS_REGISTER_KIND, PAGE_BYTES) };
/// The DMA region: descriptors in its first page, the ring after.
// SAFETY: the spawner lists this window and maps all of it read/write before `_start` runs.
static REGION: StartupWindow = unsafe {
    StartupWindow::new(
        DIRECT_MEMORY_ACCESS_REGION_KIND,
        DIRECT_MEMORY_ACCESS_REGION_PAGES as u64 * PAGE_BYTES,
    )
};
/// The transfer region a client writes samples to.
// SAFETY: as `REGION`.
static TRANSFER: StartupWindow =
    unsafe { StartupWindow::new(TRANSFER_KIND, audio::TRANSFER_BYTES as u64) };

fn mapped(window: &StartupWindow) -> MappedWindow {
    // SAFETY: each `StartupWindow` here was declared on the spawner's promise that it maps the
    // window for the life of the process, which is what `MappedWindow::new` asks.
    unsafe { MappedWindow::new(window.virtual_address(), window.length_bytes()) }
}

/// The ring's bounds: the contract's, the engine's and the descriptor page's.
const LIMITS: Limits = Limits {
    minimum_block_milliseconds: audio::MINIMUM_BLOCK_MILLISECONDS,
    minimum_ring_blocks: audio::MINIMUM_RING_BLOCKS,
    maximum_ring_bytes: audio::MAXIMUM_RING_BYTES as u32,
    maximum_block_frames: engine::MAXIMUM_BLOCK_ITEMS,
    maximum_ring_blocks: ring::MAXIMUM_RING_BLOCKS,
};
const _: () = assert!(ring::MAXIMUM_RING_BLOCKS as u64 * DESCRIPTOR_BYTES <= PAGE_BYTES);
const _: () = assert!(
    RING_OFFSET + audio::MAXIMUM_RING_BYTES as u64
        <= DIRECT_MEMORY_ACCESS_REGION_PAGES as u64 * PAGE_BYTES
);

/// A write the ring could not take whole while playing: its caller waits for the rest.
struct WaitingWrite {
    reply: Reply,
    /// The frames still to copy.
    frames: u32,
    /// The first of them, as a frame index into the transfer region.
    from_frame: u32,
}

/// A `STOP` or `CLOSE` waiting for the block in flight to finish.
struct WaitingHalt {
    reply: Reply,
    /// `CLOSE`: give the driver up once halted.
    close: bool,
}

/// The session of the one caller holding the driver.
struct Session {
    badge: u64,
    format: Format,
    divider: converter::Divider,
    ring: Ring,
    chain: LoopingChain,
    waiting_write: Option<WaitingWrite>,
    waiting_halt: Option<WaitingHalt>,
    /// An `InputOutputError` ended the stream (§337 (the audio-out contract)): the holder's
    /// requests but `POSITION` and `CLOSE` are answered `InputOutputError` until it closes.
    failed: bool,
}

struct Driver {
    handoff: Handoff,
    session: Option<Session>,
    /// The poll timer is armed and its notification not yet taken.
    armed: bool,
    /// A halt's wait ran out with the channel still enabled: no `START` until it reads idle.
    stuck: bool,
}

/// The channel did not read idle within `IDLE_WAIT_MICROSECONDS` of its disable.
struct StillRunning;

program_coverage::program_entry!(start);

fn start(arg0: u64, arg1: u64, _arg2: u64) -> ! {
    let Some(handoff) = Handoff::unpack([arg0, arg1]) else {
        send(READY_SLOT, STEP_BAD_HANDOFF, arg0, arg1);
        exit();
    };
    // Each window is looked up on the startup page now, before the first request, so a spawner
    // that does not match this program stops it here.
    for window in [&CONVERTER, &ENGINE, &REGION, &TRANSFER] {
        let _ = window.virtual_address();
    }
    converter_write(converter::CONTROL_REGISTER, 0);
    send(
        READY_SLOT,
        caretaker_start_conventions::READY,
        handoff.core_clock_hertz,
        0,
    );
    let mut driver = Driver {
        handoff,
        session: None,
        armed: false,
        stuck: false,
    };
    loop {
        match receive_capability_message(REQUEST_SLOT) {
            Received::Notification(_) => {
                driver.armed = false;
                driver.poll();
            }
            Received::Message(message) => driver.request(message),
        }
    }
}

fn converter_write(offset: u32, value: u32) {
    mapped(&CONVERTER).write_volatile::<u32>(offset as u64, value);
}

fn engine_write(offset: u32, value: u64) {
    mapped(&ENGINE).write_volatile::<u64>(offset as u64, value);
}

fn engine_read(offset: u32) -> u64 {
    mapped(&ENGINE).read_volatile::<u64>(offset as u64)
}

impl Driver {
    fn request(&mut self, message: Message) {
        let Some(answer) = message.delivered.into_reply() else {
            // A plain SEND: nobody waits for an answer.
            return;
        };
        let request = match Request::decode(message.w0, message.w1) {
            Ok(request) => request,
            Err(error) => {
                let (r0, r1) = refusal(error.code());
                reply(answer, r0, r1);
                return;
            }
        };
        let holder = self.session.as_ref().map(|s| s.badge);
        let words = match request {
            Request::VersionQuery => (ServedVersions::current_only(audio::VERSION).word(), 0),
            Request::Open {
                format,
                ring_frames,
                block_frames,
                ..
            } => match holder {
                None => self.open(message.badge, format, ring_frames, block_frames),
                Some(badge) if badge == message.badge => refusal(Code::BadState),
                Some(_) => refusal(Code::Busy),
            },
            _ if holder != Some(message.badge) => refusal(Code::BadState),
            _ => match self.held(request, answer) {
                Some((answer, r0, r1)) => {
                    reply(answer, r0, r1);
                    return;
                }
                None => return,
            },
        };
        reply(answer, words.0, words.1);
    }

    /// `OPEN` while nobody holds the driver: the nearest rate the converter makes, always stereo,
    /// and the sizes adjusted to the limits.
    fn open(
        &mut self,
        badge: u64,
        wanted: Format,
        ring_frames: u32,
        block_frames: u32,
    ) -> (u64, u64) {
        let core = self.handoff.core_clock_hertz;
        let divider = converter::nearest_divider(core, u64::from(wanted.rate_hertz()));
        let rate = u32::try_from(converter::sample_rate_hertz(core, divider)).unwrap_or(0);
        // A core clock that gives no rate the interface carries: nothing to set, so nothing
        // to hold.
        let Ok(format) = Format::new(Encoding::Signed16LittleEndian, 2, rate) else {
            return refusal(Code::BadState);
        };
        let opened = ring::adjust(
            &LIMITS,
            ring::Request::new()
                .with_rate_hertz(rate)
                .with_frame_bytes(RING_FRAME_BYTES as u32)
                .with_ring_frames(ring_frames)
                .with_block_frames(block_frames),
        )
        .ok()
        .and_then(|geometry| {
            let opened =
                Opened::new(format, geometry.ring_frames(), geometry.block_frames()).ok()?;
            let region = self.handoff.region_physical_address;
            let chain = LoopingChain::new(
                engine::ChainLayout::new()
                    .with_region_base_physical_address(region)
                    .with_region_size_bytes(DIRECT_MEMORY_ACCESS_REGION_PAGES as u64 * PAGE_BYTES)
                    .with_descriptors_physical_address(region)
                    .with_ring_physical_address(region + RING_OFFSET)
                    .with_block_frames(geometry.block_frames())
                    .with_blocks(geometry.blocks()),
            )
            .ok()?;
            Some((geometry, opened, chain))
        });
        // `adjust` meets every limit `Opened::new` and `LoopingChain::new` check, so this is the
        // contract's own limits disagreeing with the crate's, which no request can cause.
        let Some((geometry, opened, chain)) = opened else {
            return refusal(Code::BadState);
        };
        zero_ring(geometry);
        self.session = Some(Session {
            badge,
            format,
            divider,
            ring: Ring::new(geometry),
            chain,
            waiting_write: None,
            waiting_halt: None,
            failed: false,
        });
        opened.words()
    }

    /// A request from the holder. `Some` is the answer to send now; `None` means the caller waits.
    fn held(&mut self, request: Request, answer: Reply) -> Option<(Reply, u64, u64)> {
        let session = self.session.as_mut().expect("a holder has a session");
        // The channel a halt left enabled has gone idle since: empty the ring the halt could not.
        if self.stuck && !engine_is_running() {
            self.stuck = false;
            zero_ring(session.ring.geometry());
        }
        let stuck = self.stuck;
        let waiting = session.waiting_write.is_some() || session.waiting_halt.is_some();
        let running = session.ring.is_running();
        let (r0, r1) = match request {
            Request::Position => {
                let position = session.ring.position();
                Position::new(position.played_frames(), position.silence_frames())
                    .expect("the ring holds both counts below 2^63")
                    .words()
            }
            Request::Close if session.failed => {
                self.session = None;
                (0, 0)
            }
            _ if session.failed => refusal(Code::InputOutputError),
            _ if waiting => refusal(Code::BadState),
            Request::Write { frames, .. } => return session.write(answer, frames),
            Request::Start if running => refusal(Code::BadState),
            Request::Start if stuck => refusal(Code::InputOutputError),
            Request::Start => {
                session.start();
                self.armed = arm();
                if self.armed {
                    (0, 0)
                } else {
                    // Nothing would wake the driver for the engine: the stream is over.
                    self.stuck |= session.end().is_err();
                    refusal(Code::InputOutputError)
                }
            }
            Request::Stop if !running => refusal(Code::BadState),
            Request::Stop | Request::Close if running => {
                session.waiting_halt = Some(WaitingHalt {
                    reply: answer,
                    close: matches!(request, Request::Close),
                });
                return None;
            }
            Request::Close => {
                self.session = None;
                (0, 0)
            }
            _ => refusal(Code::BadState),
        };
        Some((answer, r0, r1))
    }

    /// The timer fired, or a request found it unarmed: count what the engine finished, refill, and
    /// answer what now can be.
    fn poll(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if !session.ring.is_running() {
            return;
        }
        engine_write(
            engine::channel_interrupt_clear_register(CHANNEL),
            engine::INTERRUPT_BLOCK_DONE,
        );
        let source = engine_read(engine::channel_source_address_register(CHANNEL));
        let (first_slot, count) = match session.chain.block_in_flight(source) {
            Some(slot) => match session.ring.engine_at(slot) {
                Ok(finished) => (finished.first_slot, finished.count),
                Err(_) => (0, 0),
            },
            None => (0, 0),
        };
        let geometry = session.ring.geometry();
        for k in 0..count {
            let block = (first_slot + k) % geometry.blocks();
            zero_block(geometry, block);
            write_descriptor(&session.chain, block);
        }
        if count > 0
            && let Some(halt) = session.waiting_halt.take()
        {
            self.finish_halt(halt);
            return;
        }
        if let Some(waiting) = session.waiting_write.take() {
            let copied = session.copy(waiting.from_frame, waiting.frames);
            if copied == waiting.frames {
                reply(waiting.reply, 0, 0);
            } else {
                session.waiting_write = Some(WaitingWrite {
                    reply: waiting.reply,
                    frames: waiting.frames - copied,
                    from_frame: waiting.from_frame + copied,
                });
            }
        }
        self.armed = arm();
        if !self.armed {
            self.deaf();
        }
    }

    /// Halt for a waiting `STOP` or `CLOSE` and answer it: `InputOutputError` when the channel did
    /// not go idle, which ends the stream, and then the session stays, so the holder can `CLOSE`.
    fn finish_halt(&mut self, halt: WaitingHalt) {
        let session = self.session.as_mut().expect("a waiting halt has a session");
        let (r0, r1) = match session.halt() {
            Ok(()) => {
                if halt.close {
                    self.session = None;
                }
                (0, 0)
            }
            Err(StillRunning) => {
                self.stuck = true;
                session.failed = true;
                refusal(Code::InputOutputError)
            }
        };
        reply(halt.reply, r0, r1);
    }

    /// The poll timer could not be armed, so nothing will wake the driver for the engine. A
    /// waiting `STOP` or `CLOSE` is answered by halting now; otherwise the stream is over: halt
    /// it, and answer a waiting `WRITE` with `InputOutputError` rather than leave its caller
    /// blocked for good.
    fn deaf(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if let Some(halt) = session.waiting_halt.take() {
            self.finish_halt(halt);
            return;
        }
        let waiting = session.waiting_write.take();
        self.stuck |= session.end().is_err();
        if let Some(waiting) = waiting {
            let (r0, r1) = refusal(Code::InputOutputError);
            reply(waiting.reply, r0, r1);
        }
    }
}

impl Session {
    fn write(&mut self, answer: Reply, frames: u32) -> Option<(Reply, u64, u64)> {
        let fits = self
            .format
            .write_bytes(frames)
            .is_some_and(|bytes| bytes <= audio::TRANSFER_BYTES);
        if !fits {
            let (r0, r1) = refusal(Code::InvalidInput);
            return Some((answer, r0, r1));
        }
        if !self.ring.is_running() && frames > self.ring.free_frames() {
            let (r0, r1) = refusal(Code::BadState);
            return Some((answer, r0, r1));
        }
        let copied = self.copy(0, frames);
        if copied == frames {
            return Some((answer, 0, 0));
        }
        self.waiting_write = Some(WaitingWrite {
            reply: answer,
            frames: frames - copied,
            from_frame: copied,
        });
        None
    }

    /// Copy up to `frames` frames, from frame `from_frame` of the transfer region, into the
    /// ring, as many as it takes now; the count copied.
    fn copy(&mut self, from_frame: u32, frames: u32) -> u32 {
        let placement = self.ring.write(frames);
        let ring = mapped(&REGION).window(
            RING_OFFSET,
            u64::from(self.ring.geometry().ring_frames()) * RING_FRAME_BYTES,
        );
        let transfer = mapped(&TRANSFER);
        let slot = placement.first.slot();
        let first = placement.first.frames();
        copy_frames(&transfer, &ring, from_frame, slot, first);
        copy_frames(&transfer, &ring, from_frame + first, 0, placement.wrapped);
        placement.frames
    }

    fn start(&mut self) {
        self.ring.start();
        let geometry = self.ring.geometry();
        for block in 0..geometry.blocks() {
            write_descriptor(&self.chain, block);
        }
        // The descriptors and the ring before the stores that send the engine to them.
        doorbell_barrier();
        converter_write(
            converter::CONTROL_REGISTER,
            converter::control_word(self.divider, converter::DutyCycle::Center),
        );
        for (offset, value) in self.chain.start(CHANNEL) {
            engine_write(offset, value);
        }
    }

    /// End the stream on an `InputOutputError` (§337 (the audio-out contract)): halt it if it
    /// plays, and answer the holder's later requests but `POSITION` and `CLOSE` with the same code.
    fn end(&mut self) -> Result<(), StillRunning> {
        self.failed = true;
        if self.ring.is_running() {
            self.halt()
        } else {
            Ok(())
        }
    }

    /// Halt the engine and the converter, wait for the channel to go idle, and empty the ring; the
    /// counts stay. A channel still enabled after the wait has its ring and descriptors left as
    /// they were, since the engine may still read them.
    fn halt(&mut self) -> Result<(), StillRunning> {
        let (offset, value) = self.chain.stop(CHANNEL);
        engine_write(offset, value);
        converter_write(converter::CONTROL_REGISTER, 0);
        self.ring.stop();
        if !wait_for_idle() {
            return Err(StillRunning);
        }
        zero_ring(self.ring.geometry());
        Ok(())
    }
}

/// Whether the channel's enable bit still reads set.
fn engine_is_running() -> bool {
    engine::channel_is_enabled(engine_read(engine::CHANNEL_ENABLE_REGISTER), CHANNEL)
}

/// Wait, at most `IDLE_WAIT_MICROSECONDS`, for the channel to read idle after its disable, as
/// Linux's `dma_chan_terminate_all` does; `true` once it has.
fn wait_for_idle() -> bool {
    let ticks = counter_hertz().saturating_mul(engine::IDLE_WAIT_MICROSECONDS) / 1_000_000;
    let deadline = counter_ticks().saturating_add(ticks.max(1));
    loop {
        if !engine_is_running() {
            return true;
        }
        if counter_ticks() >= deadline {
            // A last look, so a wait the driver was descheduled through is not called a failure.
            return !engine_is_running();
        }
    }
}

/// Arm the poll timer [`POLL_MILLISECONDS`] from now; `false` when the kernel refused it.
fn arm() -> bool {
    let ticks = counter_hertz().saturating_mul(POLL_MILLISECONDS) / 1_000;
    let deadline = counter_ticks().saturating_add(ticks.max(1));
    timer_arm(TIMER_SLOT, deadline, NOTIFICATION_SLOT, 1) == 0
}

/// Copy `frames` stereo frames from frame `from` of the transfer region to frame slot `to` of the
/// ring.
fn copy_frames(transfer: &MappedWindow, ring: &MappedWindow, from: u32, to: u32, frames: u32) {
    for k in 0..u64::from(frames) {
        let word = transfer.read_volatile::<u32>((u64::from(from) + k) * RING_FRAME_BYTES);
        ring.write_volatile::<u32>((u64::from(to) + k) * RING_FRAME_BYTES, word);
    }
}

fn zero_block(geometry: Geometry, block: u32) {
    let bytes = u64::from(geometry.block_frames()) * RING_FRAME_BYTES;
    let window = mapped(&REGION).window(RING_OFFSET + u64::from(block) * bytes, bytes);
    for offset in (0..bytes).step_by(RING_FRAME_BYTES as usize) {
        window.write_volatile::<u32>(offset, 0);
    }
}

fn zero_ring(geometry: Geometry) {
    for block in 0..geometry.blocks() {
        zero_block(geometry, block);
    }
}

/// Write descriptor `index` whole into the region's first page, its control word (which holds
/// the valid bit) last.
fn write_descriptor(chain: &LoopingChain, index: u32) {
    let window = mapped(&REGION).window(u64::from(index) * DESCRIPTOR_BYTES, DESCRIPTOR_BYTES);
    let words = chain
        .descriptor(index)
        .expect("a block index below the ring has a descriptor")
        .words();
    for (k, word) in (0u64..).zip(words) {
        if k * 8 != DESCRIPTOR_CONTROL_OFFSET_BYTES {
            window.write_volatile::<u64>(k * 8, word);
        }
    }
    // The engine never reads a valid descriptor whose other words are still being written.
    doorbell_barrier();
    window.write_volatile::<u64>(
        DESCRIPTOR_CONTROL_OFFSET_BYTES,
        words[(DESCRIPTOR_CONTROL_OFFSET_BYTES / 8) as usize],
    );
}

user_mode_runtime::panic_handler!();
