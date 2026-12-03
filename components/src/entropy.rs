//! **The entropy service** (§44 (entropy is a capability), nifeos/record:notes/entropy.md): the one process that
//! reaches the entropy source. Clients hold an endpoint meaning "you may obtain randomness", a
//! strictly smaller authority than the device: no queue, no DMA region, no request it did not make
//! for them. Owning it is worth exactly an attacker choosing random numbers, no more.
//!
//! **These are the device's bytes**: no pool, whitening, mixing or DRBG. A [`POOL_LEN`] buffer is
//! handed out in order, once, and zeroed behind the cursor. The [`instr`] backend runs RDSEED or
//! RNDRRS in this process, behind the same endpoint, because an instruction a client ran itself
//! would make the endpoint theatre; RDRAND and RNDR are refused, since they may answer from a
//! hardware DRBG. The spawner picks the backend: the kernel confirms the instruction
//! (`ID_AA64ISAR0_EL1.RNDR` is EL1-only) and names it on the boot information page, and the progenitor
//! builds this mode on that fact.

//! # BUGS
//!
//! - An all-zero first draw condemns the backend: `NO_ENTROPY` for the rest of the boot, wrong
//!   with probability 2^-2048 (virtio) or 2^-64 (instruction), as `entropy_contract`'s `BUGS` says.
//! - A condemned backend does not recover short of restarting the service.
//! - Nothing checks a byte after bring-up; continuous health testing is
//!   `nifeos/record:design/decisions/0137-trng-health-tests.md`, proposed.
//!
//! Name: ratified 2026-09-14 (calef): the resource name, like `clock`, because this service does
//! hand you entropy. It pairs with `jh7110_entropy`, ratified the day before.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68's ratchet tracks
// (DECISIONS §107): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use components::virtual_io_direct_transport::{self as direct, EitherGrant};
use entropy_contract as proto;
use user_mode_runtime::mapped_window::{MappedWindow, PAGE_BYTES};
use user_mode_runtime::virtual_io::virtual_io_ring_barrier;
use user_mode_runtime::{
    exit, interrupt_acknowledge, interrupt_wait, receive_request, reply, send,
};

/// Capability slots for the virtio backend, by convention with `kernel/src/user/entropy_service.rs`.
/// Slot 0, the request endpoint (RECEIVE).
const REQ: u64 = 0;
/// Slot 1, the device's `Interrupt`; in a service spawned with [`POLL_WITHOUT_INTERRUPT`], a
/// stand-in this service never uses.
#[doc(alias = "irq")]
const INTERRUPT: u64 = 1;
/// Slot 2, the confined `VirtualIo` transport on a mediated grant. A direct grant fills it with a
/// stand-in this service never uses.
const VIRTUAL_IO: u64 = 2;

/// The device's transport, on whichever grant the spawner gave.
const TRANSPORT: EitherGrant = EitherGrant { slot: VIRTUAL_IO };
/// Slot 3, a readiness endpoint (WRITE).
const READY: u64 = 3;

/// What `arg0` means, by convention with each spawner: `kernel/src/user/entropy_service.rs::start`
/// and `::start_instruction`, and `system_initializer`'s `RNG_MODE_VIRTUAL_IO` and
/// `RNG_MODE_INSTRUCTION`. Not a wire contract between two programs that talk (rule 7 does not
/// apply): it is a spawner's argument convention with the one program it spawns, the same footing
/// `DMA_VA` below is already on.
const MODE_VIRTUAL_IO: u64 = 0;
const MODE_INSTRUCTION: u64 = 1;
/// A direct grant's role for a service that polls, since a direct grant's three words are its
/// handoff and leave no `arg2` for [`POLL_WITHOUT_INTERRUPT`]. [`MODE_VIRTUAL_IO`] is the role of
/// one that waits on its interrupt. Must match `kernel/src/user/entropy_service.rs`.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1202-shared-direct-transport.
const MODE_VIRTUAL_IO_POLLED: u64 = 2;

// What `arg2` means in `MODE_VIRTUAL_IO`: `POLL_WITHOUT_INTERRUPT` when the spawner routed no
// interrupt to this service, and slot 1 then holds no `Interrupt`.
use driver_process_contract::entropy::POLL_WITHOUT_INTERRUPT;

/// How long a polled service looks for one completion, in milliseconds: the polled form of
/// [`WAIT_WAKEUPS`], bounded by the clock because a yield is not a sign that anything happened and
/// a busy machine makes a count of yields last any length of time. QEMU completes a request from
/// its main loop, after `NOTIFY` has returned (virtio-rng's builtin backend schedules a bottom
/// half), so the first look can miss it; half a second is many main-loop turns.
const POLL_MILLISECONDS: u64 = 500;

/// How many times a polled service yields for one completion where the counter's rate is unknown,
/// so [`POLL_MILLISECONDS`] cannot be turned into ticks: the bound of last resort.
const POLL_YIELDS: usize = 4096;

/// Capability slots for the instruction backend: two, not four. No `Interrupt`, no `VirtualIo`, no DMA
/// mapping at all, because `RNDRRS`/`RDSEED` need none of them. Smaller authority than the virtio
/// backend's, which is itself already minimal.
const I_REQ: u64 = 0;
const I_READY: u64 = 1;

/// Where the kernel maps a mediated grant's DMA page. Must match
/// `kernel/src/user/entropy_service.rs`. A direct grant's region is where its startup page says.
const DMA_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(0x0000_0000_0090_0000)
    .start();

/// The DMA page, bounds-checked (milestone 139 (drive the unsafe count down); see `user_mode_runtime::mapped_window`).
fn window() -> MappedWindow {
    // SAFETY: a mediated grant's wiring maps one page read/write at DMA_VA before this program
    // runs; a direct grant's startup page lists a region of at least one page, which
    // `direct::take` checked before any access.
    unsafe { MappedWindow::new(TRANSPORT.region(DMA_VA), PAGE_BYTES) }
}

// virtio-mmio register offsets. The §18 transport seam speaks this vocabulary on both buses, so
// this driver runs over PCIe and over mmio without knowing which one it got.
const MAGIC: u64 = 0x000;
const DEVICE_ID: u64 = 0x008;
const DEVICE_FEATURES: u64 = 0x010;
const DEVICE_FEATURES_SEL: u64 = 0x014;
const DRIVER_FEATURES: u64 = 0x020;
const DRIVER_FEATURES_SEL: u64 = 0x024;
const INTERRUPT_STATUS: u64 = 0x060;
const INTERRUPT_ACK: u64 = 0x064;
const STATUS: u64 = 0x070;

const S_ACKNOWLEDGE: u32 = 1;
const S_DRIVER: u32 = 2;
const S_DRIVER_OK: u32 = 4;
const S_FEATURES_OK: u32 = 8;
const F_VERSION_1_HI: u32 = 1; // feature bit 32
const F_ACCESS_PLATFORM_HI: u32 = 1 << 1; // feature bit 33 (behind an IOMMU)

const VIRTQ_DESC_F_WRITE: u16 = 2;

/// The virtio device type this driver will talk to. Checked, not assumed: the display driver found
/// the PCI transport answering every driver's `DeviceID` read with a hardcoded 2, and it found it
/// because it was the first driver that looked.
const VIRTUAL_IO_ID_ENTROPY: u32 = 4;

/// virtio-rng has exactly one virtqueue, the request queue. Nothing rides the second slot of the
/// two-queue confinement ceiling here.
const RNG_Q: u64 = 0;
const QSIZE: u16 = moho_abi::virtual_io::QUEUE_ENTRIES;

/// The DMA page's layout: the queue's rings at the kernel's per-queue offsets, then the buffer the
/// device fills. All inside the one 4 KiB page the kernel granted, so the shadow-ring validator
/// confines every address the device is handed.
const Q_DESC: u64 = moho_abi::virtual_io::DESCRIPTOR_TABLE_OFFSET_BYTES;
const Q_AVAIL: u64 = moho_abi::virtual_io::AVAILABLE_RING_OFFSET_BYTES;
const Q_USED: u64 = moho_abi::virtual_io::USED_RING_OFFSET_BYTES;
const POOL_OFF: u64 = 0x400;

/// How many bytes one device request fetches. 256 is 32 clients' worth of [`proto::MAXIMUM_BYTES`]
/// per round trip, and it leaves the rest of the page unused rather than crowding the rings.
const POOL_LEN: u64 = 256;

/// How many times to re-ask a device that returned nothing before telling the caller so. A device
/// that has momentarily run dry is worth one more request; a device that never answers is a fact
/// the caller needs, not something to spin on.
const REFILL_TRIES: usize = 4;

/// How many interrupt wakeups to absorb while waiting for one completion. A wakeup can be stale,
/// coalesced, or a previous operator's, so the **used ring**, not the wakeup, is the completion;
/// the bound is what keeps a device that stopped answering from becoming a hang.
const WAIT_WAKEUPS: usize = 64;

/// Bring-up failures, in a `0xDEAD_...` word so a failure names its step instead of hanging.
const E_MAGIC: u64 = 0x01;
const E_DEVICE_ID: u64 = 0x02;
const E_FEATURES: u64 = 0x03;
const E_QUEUE: u64 = 0x04;

/// The virtio steps above are this backend's own, and `entropy_contract` reserves `0x01..=0x0f` for
/// exactly that. The three steps every backend shares (`STEP_NO_FIRST_BYTES`, `STEP_FIRST_ALL_ZERO`,
/// `STEP_FIRST_ALL_SAME`) start at `0x10`, and this assert is what keeps a fifth virtio step from silently becoming one
/// of them: a report word decodes to one step or it decodes to a lie.
const _: () = assert!(E_QUEUE < proto::STEP_NO_FIRST_BYTES);

/// Whether a readiness report condemns the source for the rest of the boot: a first draw of
/// zeros, or of one value repeated. An empty draw is not condemned, since a source that answered
/// nothing may start answering.
fn refuses_service(report: u64) -> bool {
    Ok(report) == proto::bring_up_failure(proto::STEP_FIRST_ALL_ZERO)
        || Ok(report) == proto::bring_up_failure(proto::STEP_FIRST_ALL_SAME)
}

fn r8(off: u64) -> u8 {
    window().read_volatile::<u8>(off)
}

fn w8(off: u64, v: u8) {
    window().write_volatile::<u8>(off, v);
}

fn r16(off: u64) -> u16 {
    window().read_volatile::<u16>(off)
}

fn w16(off: u64, v: u16) {
    window().write_volatile::<u16>(off, v);
}

fn r32(off: u64) -> u32 {
    window().read_volatile::<u32>(off)
}

fn mr(off: u64) -> u32 {
    TRANSPORT.read_register(off)
}

fn mw(off: u64, v: u32) {
    TRANSPORT.write_register(off, v);
}

fn die(code: u64) -> ! {
    send(
        READY,
        proto::bring_up_failure(code).unwrap_or(proto::BRING_UP_FAILED),
        0,
        0,
    );
    exit();
}

/// Write descriptor 0: the whole buffer, device-**writable**, which is the direction that matters
/// here. This is a receive-only device; nothing this process holds is ever read by it.
fn write_desc(addr: u64, len: u32) {
    // Inside the DMA page, at the descriptor table the kernel programmed the queue with; all four
    // writes are bounds-checked by `WINDOW` rather than trusted by hand.
    window().write_volatile(Q_DESC, addr);
    window().write_volatile(Q_DESC + 8, len);
    window().write_volatile::<u16>(Q_DESC + 12, VIRTQ_DESC_F_WRITE);
    window().write_volatile::<u16>(Q_DESC + 14, 0);
}

/// The service's running state: where the device's bytes are and how many of them are still ours
/// to give. Not a pool: `cursor` only ever moves forward, so no byte is served twice.
struct Pool {
    /// The DMA region's physical base. Descriptors speak physical addresses; a process knows
    /// virtual ones, so the spawner passes this in (rule 2: the driver is told, never told to look).
    direct_memory_access_phys: u64,
    /// Available-ring index we have published up to.
    avail: u16,
    /// Used-ring index we have drained up to.
    seen: u16,
    /// Next unserved byte's offset within the buffer.
    cursor: u64,
    /// One past the last byte the device wrote. `cursor == filled` means empty.
    filled: u64,
    /// No interrupt was routed ([`POLL_WITHOUT_INTERRUPT`]): yield between looks, never wait.
    polled: bool,
}

/// **How many more looks at the used ring one request may take**: [`WAIT_WAKEUPS`] wakeups for an
/// interrupt-driven service, and for a polled one until [`POLL_MILLISECONDS`] have passed on the
/// counter (or [`POLL_YIELDS`] yields where the counter's rate is unknown).
enum Looks {
    /// Wakeups or yields left.
    Counted(usize),
    /// The counter tick at which a polled service stops looking.
    Until(u64),
}

impl Looks {
    fn new(polled: bool) -> Self {
        if !polled {
            return Self::Counted(WAIT_WAKEUPS);
        }
        match user_mode_runtime::counter_hertz_checked() {
            Some(hertz) => {
                Self::Until(user_mode_runtime::counter_ticks() + hertz * POLL_MILLISECONDS / 1000)
            }
            None => Self::Counted(POLL_YIELDS),
        }
    }

    /// `true`, and one look spent, when another look is allowed.
    fn another(&mut self) -> bool {
        match self {
            Self::Counted(0) => false,
            Self::Counted(left) => {
                *left -= 1;
                true
            }
            Self::Until(deadline) => user_mode_runtime::counter_ticks() < *deadline,
        }
    }
}

impl Pool {
    /// Ask the device for a bufferful and wait for it. Returns how many bytes arrived, which the
    /// spec allows to be fewer than asked for and, on a dry device, zero.
    fn request(&mut self) -> u64 {
        write_desc(self.direct_memory_access_phys + POOL_OFF, POOL_LEN as u32);
        w16(Q_AVAIL + 4 + (self.avail % QSIZE) as u64 * 2, 0); // ring[idx] = descriptor head 0
        virtual_io_ring_barrier(); // the descriptor must be visible before the index that advertises it
        self.avail = self.avail.wrapping_add(1);
        w16(Q_AVAIL + 2, self.avail);
        virtual_io_ring_barrier(); // and the index before the doorbell

        // On a mediated grant the kernel walks the descriptor we just published, refuses it if it
        // leaves our region, and only then rings the device; on a direct one this is the doorbell.
        if TRANSPORT.notify(RNG_Q) < 0 {
            return 0; // the kernel refused our own in-region descriptor: a bug here, not a dry device
        }

        // **The completion is the used ring advancing, not the wakeup**, so look before blocking.
        // QEMU completes a request from its main loop, after `NOTIFY` returns. A wakeup can be
        // stale, coalesced or a previous operator's, so the loop re-checks the ring, and it is
        // bounded so a silent device is an honest "no entropy" rather than a hang. Where PCI INTx
        // lines are shared (four ways on both `virt` boards,
        // `machine_discovery::pci_host_bridge::intx_interrupt_number` swizzling modulo 4), a line has one
        // driver (`sched::bind_interrupt` refuses a second), so this service is spawned polled and
        // yields between looks, for at most [`POLL_MILLISECONDS`], instead of waiting.
        let mut len = 0;
        let mut looks = Looks::new(self.polled);
        loop {
            virtual_io_ring_barrier();
            if r16(Q_USED + 2) != self.seen {
                // used-ring element: { u32 id; u32 len }. `len` is the device saying how many
                // bytes it actually wrote, and it is allowed to be short.
                let slot = (self.seen % QSIZE) as u64;
                len = (r32(Q_USED + 4 + slot * 8 + 4) as u64).min(POOL_LEN);
                self.seen = self.seen.wrapping_add(1);
                break;
            }
            if !looks.another() {
                break;
            }
            if self.polled {
                user_mode_runtime::yield_now();
            } else {
                interrupt_wait(INTERRUPT);
            }
            self.quiet();
        }
        // Quiet the device and re-enable the line even on the path that never waited: the device
        // raised its line when it completed and the kernel masked it, and a line left masked is one
        // the *next* holder of a shared intid never hears from. `interrupt::ACKNOWLEDGE` is
        // `arch::interrupt_controller::enable`, which is idempotent, so this is safe when nothing
        // fired.
        self.quiet();
        len
    }

    /// Acknowledge the device's interrupt and re-enable the line at the controller, in that order:
    /// the disk driver's discipline, and the reason an interrupt does not immediately re-fire. A
    /// polled service holds no line, so it only quiets the device, leaving the line to its driver.
    fn quiet(&self) {
        let istatus = mr(INTERRUPT_STATUS);
        mw(INTERRUPT_ACK, istatus);
        if !self.polled {
            interrupt_acknowledge(INTERRUPT); // re-enable the line the kernel masked when it fired
        }
    }

    /// Refill the buffer, retrying a device that returned nothing. `false` when the device gave us
    /// nothing at all, which is the one case a client is told about.
    fn refill(&mut self) -> bool {
        for _ in 0..REFILL_TRIES {
            let n = self.request();
            if n > 0 {
                self.cursor = 0;
                self.filled = n;
                return true;
            }
        }
        false
    }

    /// Take `n` bytes, at most [`proto::MAXIMUM_BYTES`], as the reply [`proto::reply`] builds.
    ///
    /// A refill can land short (QEMU's virtio-rng returns fewer than the 256 bytes asked), so the
    /// bytes a client asked for can straddle two device requests; gathering across them keeps a
    /// short device read invisible. A count below `n` means the device went dry part-way, never
    /// padding; zero means it was dry from the start.
    fn take(&mut self, n: u64) -> (u64, u64) {
        let n = n.min(proto::MAXIMUM_BYTES);
        let mut bytes = [0u8; proto::MAXIMUM_BYTES as usize];
        let mut got = 0;
        while got < n {
            if self.cursor == self.filled && !self.refill() {
                break;
            }
            let run = (n - got).min(self.filled - self.cursor);
            for i in 0..run {
                let at = POOL_OFF + self.cursor + i;
                bytes[(got + i) as usize] = r8(at);
                // Zero behind the cursor. The cursor alone already guarantees no byte is served
                // twice; this is hygiene, so a byte a client now holds is not also still sitting in
                // a page this long-lived process keeps mapped for the rest of the boot.
                w8(at, 0);
            }
            self.cursor += run;
            got += run;
        }
        proto::reply(&bytes[..got as usize])
    }
}

user_mode_runtime::program_entry!(start);

fn start(arg0: u64, arg1: u64, arg2: u64) -> ! {
    // A direct grant's three words are its handoff, and the mode travels in it as the role; a
    // mediated grant's first word is the mode, its second the DMA page's physical base, its third
    // the polling flag.
    let (mode, direct_memory_access_phys, polled) = match direct::take([arg0, arg1, arg2]) {
        Some(granted) => (
            MODE_VIRTUAL_IO,
            granted.physical_address,
            granted.role == MODE_VIRTUAL_IO_POLLED,
        ),
        None => (arg0, arg1, arg2 == POLL_WITHOUT_INTERRUPT),
    };
    if mode == MODE_INSTRUCTION {
        // No virtio device, no DMA page, no interrupt: no spawner builds this mode unless the
        // kernel confirmed the instruction's feature bit (aarch64's `ID_AA64ISAR0_EL1`, checked at
        // EL1 because EL0 cannot read it), and the progenitor's word for that is the boot
        // information page's seed-instruction fact. This process trusts that the same way it
        // trusts a granted `VirtualIo` capability to name a real device.
        serve_instruction();
    }
    debug_assert_eq!(
        mode, MODE_VIRTUAL_IO,
        "entropy: unknown spawn mode {mode:#x}"
    );
    if mr(MAGIC) != 0x7472_6976 {
        die(E_MAGIC);
    }
    // **Check what we are talking to**, for the reason the keyboard driver records: a transport
    // that answered every `DeviceID` read with a hardcoded number went unnoticed until a driver
    // looked. An entropy service that programmed a disk's queue would be worse than most. A
    // direct grant's structures carry no device type (virtio-pci keeps it in configuration space,
    // which the driver is not granted), so there the starter's choice of function is the check.
    if !direct::is_direct() && mr(DEVICE_ID) != VIRTUAL_IO_ID_ENTROPY {
        die(E_DEVICE_ID);
    }

    mw(STATUS, 0);
    mw(STATUS, S_ACKNOWLEDGE);
    mw(STATUS, S_ACKNOWLEDGE | S_DRIVER);

    mw(DRIVER_FEATURES_SEL, 0);
    mw(DRIVER_FEATURES, 0); // virtio-rng defines no low-word features at all
    mw(DEVICE_FEATURES_SEL, 1);
    let dev_hi = mr(DEVICE_FEATURES);
    let mut ack_hi = F_VERSION_1_HI;
    if dev_hi & F_ACCESS_PLATFORM_HI != 0 {
        ack_hi |= F_ACCESS_PLATFORM_HI; // behind an IOMMU, which on the PCIe wiring it is
    }
    mw(DRIVER_FEATURES_SEL, 1);
    mw(DRIVER_FEATURES, ack_hi);

    mw(STATUS, S_ACKNOWLEDGE | S_DRIVER | S_FEATURES_OK);
    if mr(STATUS) & S_FEATURES_OK == 0 {
        die(E_FEATURES);
    }

    // On a mediated grant the kernel programs the queue's ring addresses, and this service never
    // writes a queue-address register: the seam of §18 (the PCIe transport: one driver, two buses,
    // the seam in the kernel), and the reason the shadow ring can be trusted. On a direct grant the
    // transport writes them, aimed into the region the IOMMU confines.
    if TRANSPORT.setup_queue(QSIZE as u64, RNG_Q) != 0 {
        die(E_QUEUE);
    }
    mw(
        STATUS,
        S_ACKNOWLEDGE | S_DRIVER | S_FEATURES_OK | S_DRIVER_OK,
    );

    let mut pool = Pool {
        direct_memory_access_phys,
        avail: 0,
        seen: 0,
        cursor: 0,
        filled: 0,
        polled,
    };

    // Fetch the first bufferful before reporting ready, so "the service is up" means "a client
    // that asks will be answered" rather than "the handshake completed". A device that produces
    // nothing is a fact worth learning at boot rather than at the first `CALL`.
    //
    // **And the bytes decide the word, not the fact that a request completed.** This line used to
    // send `proto::READY` unconditionally with the truth in a second word; the JH7110 backend was
    // the one that got caught doing it on silicon (2026-09-04, radon), but the shape of the bug
    // was here too. `readiness` reads the bufferful the device actually left in the DMA page,
    // through the same bounds-checked window everything else here uses.
    let first = pool.refill();
    let report = proto::readiness((0..pool.filled).map(|i| r8(POOL_OFF + i)));
    send(READY, report, u64::from(first), pool.filled);

    // A device that wrote a page of zeros, or of one repeated value, is condemned for the rest of the
    // boot; a device that wrote nothing is not. See `jh7110_entropy.rs`'s `_start`, which says why at length: the report
    // word reaches whoever wired the service, and a client only ever sees a reply.
    serve(pool, refuses_service(report))
}

/// The serve loop: one endpoint, one wait point, forever.
fn serve(mut pool: Pool, refuse: bool) -> ! {
    loop {
        let req = receive_request(REQ);
        let w0 = req.w0;
        let Some(capability) = req.delivered.into_reply() else {
            // A plain SEND, or a SEND_CAPABILITY, on a CALL-only contract. Nobody is waiting for an
            // answer, so there is nothing to do and nothing to report; drop it (a delegation's slot
            // is deleted, milestone 706 (a `CALL` server can tell a Reply from a delegation))
            // rather than replying into a slot that is not a Reply. (The clock service answers the
            // same way for the same reason.)
            continue;
        };
        let (count, word) = match proto::operation(w0) {
            // `refuse` is a device this service condemned at bring-up for answering with zeros. It
            // is answered the way a dry device is: `NO_ENTROPY` already means the one thing a
            // client has to know, which is that it is not getting randomness here.
            proto::GET if !refuse && proto::request_is_well_formed(w0) => {
                pool.take(proto::requested_bytes(w0))
            }
            // There is exactly one operation, and the reply's first word is a byte count with no
            // room in it for an error code. So an unknown opcode is answered "you got nothing",
            // which is true. A second operation would be the moment to widen the reply, and that
            // is a contract change rather than a branch added here. A request with a reserved bit
            // set is answered the same way, because the contract says so.
            _ => (proto::NO_ENTROPY, 0),
        };
        reply(capability, count, word);
    }
}

/// **The instruction backend** (milestone 162 (real hardware entropy on x86_64 and aarch64)):
/// RDSEED on `x86_64`, RNDRRS on aarch64, confirmed by the kernel in
/// `kernel/src/user/entropy_service.rs::is_instruction_backend_available`. Either can run dry
/// under load, and then the answer is `NO_ENTROPY`, never the sibling `RDRAND` or `RNDR`, whose
/// generators reseed on their own schedule. A module of the one program that uses it
/// rather than a crate. **Provisional**, flagged for an architect: a second userspace program
/// needing per-architecture `asm!` makes this the first candidate for a crate.
mod instr {
    /// How many times to retry a transient "no data this cycle" result before giving up.
    ///
    /// `RDSEED` draws from the conditioned noise source and `RNDRRS` reseeds its generator from the
    /// true random number source before each read, so either can run dry under load. Intel's DRNG
    /// Software Implementation Guide (rev. 2.2, section 5.3.1.2) tells an "asynchronous
    /// application" to give up after "somewhere between 1 and 100" retries, and one serialized
    /// request queue makes the high end free. Arm's text for `RNDRRS` sets no retry count: it reports
    /// failure when no genuine random number came "in a reasonable period of time", which permits a
    /// retry and promises nothing of one.
    ///
    /// The BSDs bound it lower because each also has another source. OpenBSD (`src` at cc04e42f)
    /// tries once, then falls back to the sibling instruction, and tries again 10 ms later on
    /// amd64 and 1 s later on arm64 (`rdrand` in `sys/arch/amd64/amd64/cpu.c`, `cpu_rng` in
    /// `sys/arch/arm64/arm64/cpu.c`). FreeBSD (`src` at 342ddce1) retries `RNDRRS` ten times
    /// (`sys/dev/random/armv8rng.c`). Here the client is told `NO_ENTROPY` when the loop ends.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    const RETRIES: u32 = 100;

    /// Draw eight bytes of real entropy, or `None` if the source stayed dry across [`RETRIES`]
    /// attempts. Unlike the virtio backend's [`super::Pool`], there is no gathering across a
    /// boundary to do: one successful draw is exactly [`super::proto::MAXIMUM_BYTES`] bytes, so a
    /// single request never needs more than one attempt loop.
    #[cfg(target_arch = "x86_64")]
    pub fn draw() -> Option<[u8; 8]> {
        for _ in 0..RETRIES {
            let v: u64;
            let ok: u8;
            // SAFETY: `rdseed` is unprivileged at any ring (Intel DRNG guide §3.3.2: "no hardware
            // ring requirements... may be invoked as part of an operating system... or directly by
            // an application") and touches no memory. Success/failure rides the carry flag, not an
            // exception, which `setc` captures in the same block before anything else can disturb
            // it.
            unsafe {
                core::arch::asm!(
                    "rdseed {v}",
                    "setc {ok}",
                    v = out(reg) v,
                    ok = out(reg_byte) ok,
                    options(nomem, nostack),
                );
            }
            if ok != 0 {
                return Some(v.to_le_bytes());
            }
            // SAFETY: `pause` is Intel's own documented spin-loop hint for exactly this retry shape
            // (DRNG guide §5.3.1.1/.2); it touches no memory and has no failure mode.
            unsafe { core::arch::asm!("pause", options(nomem, nostack)) };
        }
        None
    }

    /// See the `x86_64` [`draw`] above; same contract, ARM's instruction.
    #[cfg(target_arch = "aarch64")]
    pub fn draw() -> Option<[u8; 8]> {
        for _ in 0..RETRIES {
            let v: u64;
            let ok: u64;
            // SAFETY: `RNDRRS` (`S3_3_C2_C4_1`, the numeric encoding rather than the mnemonic alias
            // so this assembles regardless of the assembler's FEAT_RNG name table) is unprivileged
            // once FEAT_RNG is present. The kernel confirmed that before anything spawned this
            // process in instruction mode (`ID_AA64ISAR0_EL1` is not EL0-readable, so this file
            // cannot check it itself); executing it without the feature present would trap as an
            // unknown register access. Success/failure is this instruction's own architected side
            // effect on PSTATE.NZCV (Arm ARM, "Random Number instructions": `0b0000` success,
            // `0b0100` otherwise), which `cset ok, ne` reads back in the same block, as FreeBSD's
            // `sys/dev/random/armv8rng.c` does. Touches no memory.
            unsafe {
                core::arch::asm!(
                    "mrs {v}, S3_3_C2_C4_1",
                    "cset {ok}, ne",
                    v = out(reg) v,
                    ok = out(reg) ok,
                    options(nomem, nostack),
                );
            }
            if ok != 0 {
                return Some(v.to_le_bytes());
            }
        }
        None
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    pub fn draw() -> Option<[u8; 8]> {
        // Nothing spawns MODE_INSTRUCTION on an architecture with neither instruction
        // (riscv64: milestone 159's JH7110 TRNG is the real hardware source there), so this arm
        // exists only to keep the crate building for a fourth architecture that adds neither
        // instruction, rather than to be reached.
        None
    }
}

/// The instruction-mode serve loop: `RECEIVE` on `I_REQ`, one instruction draw per request, one wait
/// point. No device, so no bring-up steps and nothing that can [`die`]: the only degenerate case is
/// a dry source, reported the same way a request's own [`proto::NO_ENTROPY`] answer already is.
fn serve_instruction() -> ! {
    let first = instr::draw();
    let report = proto::readiness(first.into_iter().flatten());
    send(
        I_READY,
        report,
        u64::from(first.is_some()),
        first.map_or(0, |_| proto::MAXIMUM_BYTES),
    );
    // Eight zero bytes, or eight equal bytes, out of `RDSEED`/`RNDRRS` condemn the source for the boot,
    // the same rule the two device backends follow. The false-positive probability is 2^-64 here rather than the
    // 2^-256 a 32-byte draw gets, which is the width of the answer rather than a weaker check;
    // `entropy_contract`'s `BUGS` carries the number.
    let refuse = refuses_service(report);
    loop {
        let req = receive_request(I_REQ);
        let w0 = req.w0;
        let Some(capability) = req.delivered.into_reply() else {
            // Same reasoning as `serve`'s identical line: nobody is waiting for an answer.
            continue;
        };
        let (count, word) = match proto::operation(w0) {
            proto::GET if !refuse && proto::request_is_well_formed(w0) => match instr::draw() {
                // The draw is eight bytes; the reply carries only the count asked for, and zeros
                // above it.
                Some(bytes) => {
                    let count = proto::requested_bytes(w0) as usize;
                    proto::reply(&bytes[..count])
                }
                None => (proto::NO_ENTROPY, 0),
            },
            _ => (proto::NO_ENTROPY, 0),
        };
        reply(capability, count, word);
    }
}

user_mode_runtime::panic_handler!();
