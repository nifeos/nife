//! The GPU driver: virtio-gpu, at EL0, confined (milestone 29 (a display terminal: framebuffer,
//! virtio-gpu, and a foreign component), the display ladder's rung one).
//!
//! It owns the device and the transport and serves [`moho_abi::graphics`] to a client that owns the
//! pixels and no device, so a hostile client can draw nonsense and nothing more. Its DMA region is
//! one `PageFrame` capability for one contiguous run (DECISIONS §102): page 0 holds the rings and
//! the control buffers, pages 1.. the surface the client also maps. The kernel registers the whole
//! run, so the shadow-ring validator and the IOMMU domain bound every device access to it. Fonts,
//! VT state, scrollback and input arrive as clients of the contract, never as code in here. See
//! nifeos/record:notes/framebuffer-contract.md and nifeos/record:notes/frames.md.

//! Reuse: write, under §46 (thin primitives or whole subsystems). Ruled by calef on 2026-10-24
//! (UTC), option D, on milestone 784 (reuse what the tree wrote)'s items (c1) to (c4).
//! `virtio-drivers` assumes a driver lays out its own virtqueues, and nife's confinement does not
//! allow that: the kernel builds every ring itself, eight entries at fixed offsets, Kani-proved in
//! `direct_memory_access_validator`, so no driver can aim device DMA. See
//! nifeos/record:design/roadmap/0784-reuse-what-the-tree-wrote/the-virtio-drivers-stay-ours.md.
//!
//! Name: ratified 2026-08-27 (calef). Renamed from `display` to `gpu_driver`, matching the
//! `<device>_driver` shape given to `block_driver` and `keyboard_driver` in the same pass. This
//! module's own doc already said it above: it is specifically and only the GPU device driver, and
//! does nothing without a GPU. The broader "manage what's on screen" role belongs to the separate
//! `display_terminal.rs` program, not this one, so `gpu_driver` is more accurate than `display`
//! was, not just more consistent. `display` itself was ratified 2026-07-30 (DECISIONS §39,
//! landed by milestone 46), replacing `gpud` (refused for the `-d` claim); this supersedes that
//! entry with the fuller, consistent name.

#![no_std]
// Program entry points, not the crates/ library surface milestone 68's ratchet tracks
// (DECISIONS §107): each `[[bin]]` is its own crate root with one `_start`, and 58 of them
// documenting an OS-facing ABI entry point is not what the lint is for.
#![allow(missing_docs)]
#![no_main]

use components::graphics_answer::answer;
use components::virtual_io_direct_transport::{self as direct, EitherGrant};
use driver_process_contract::device_hand_off::DisplayRole;
use driver_process_contract::display;
use moho_abi::graphics::{Dimensions, Rectangle};
use moho_abi::service_error::Code;
use user_mode_runtime::mapped_window::{MappedWindow, WindowInteger};
use user_mode_runtime::virtual_io::virtual_io_ring_barrier;
use user_mode_runtime::{
    exit, interrupt_acknowledge, interrupt_wait, receive_request, reply, send,
};

/// Capability slots, by convention with `kernel/src/user/display_service.rs`. Slot 0, the report
/// endpoint: how this driver tells its spawner it came up, and what it flushed.
const REPORT: u64 = 0;
/// Slot 1, an `Interrupt`: the device's completion interrupt, arriving as a message.
#[doc(alias = "irq")]
const INTERRUPT: u64 = 1;
/// Slot 2, a `VirtualIo`: the confined transport. The device's registers are not mapped here, so this
/// process cannot program a queue address or ring a doorbell; the kernel does both, and validates
/// every descriptor first (nifeos/record:notes/dma.md). A direct grant (milestone 1202 (direct
/// transports for the other four virtio drivers)) fills it with a stand-in this driver never uses.
const VIRTUAL_IO: u64 = 2;

/// The device's transport, on whichever grant the spawner gave.
const TRANSPORT: EitherGrant = EitherGrant { slot: VIRTUAL_IO };
/// Slot 3, the display endpoint this driver receives on: where clients ask for a flush.
const DISPLAY: u64 = 3;
/// Slot 4: the untyped this driver spends on the page tables its DMA region needs. A direct grant
/// fills it with a stand-in: its builder mapped the region.
const BUDGET: u64 = 4;
/// Slot 5: the whole DMA region, one `PageFrame` capability naming the [`DMA_PAGE_FRAMES`]-page run
/// (DECISIONS §102), which this driver maps itself in one call (milestone 108 (the drivers move onto
/// frame capabilities)). One capability per page would be 684 at the 1120x624 scanout, which no
/// sixteen-slot capability table holds.
const DMA_FRAME: u64 = 5;

/// The size of the surface this driver serves.
///
/// Name: provisional.
const SURFACE: Dimensions = match Dimensions::new(display::WIDTH, display::HEIGHT) {
    Ok(surface) => surface,
    Err(_) => panic!("the scanout's sides fit the graphics interface"),
};

/// The DMA region, in frames: one for the rings and control buffers, then the surface. Must match
/// `display_service::DMA_PAGE_FRAMES`.
const DMA_PAGE_FRAMES: u64 = 1 + display::SURFACE_PAGE_FRAMES as u64;

/// Where this driver puts its DMA region. Its choice, not the kernel's: it holds the frames and maps
/// them (milestone 108). The physical base, which descriptors need, is read out of the region
/// itself (`moho_abi::virtual_io::DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET`; see
/// `_start`).
///
/// **2 MiB-aligned** (milestone 142 (a text display good enough that people use it instead of a
/// GUI), DECISIONS §102 (a Frame names a run of pages)): at the 1120x624 scanout
/// [`DMA_PAGE_FRAMES`] is 684 and the region 2.7 MiB, which an aligned base keeps to two 2 MiB
/// page-table windows and an unaligned one could spread over three.
const DMA_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0100_0000,
    ))
    .start()
    .get();

// --- virtio-mmio v2 register offsets. The PCI transport answers this same vocabulary
// (kernel/src/virtual_io.rs, the transport seam), so this driver reads like every other one here even
// though a virtio-gpu only ever arrives over PCIe on our boards. ---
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

/// `VIRTIO_F_VERSION_1` (feature bit 32) and `VIRTIO_F_ACCESS_PLATFORM` (bit 33), both in the high
/// feature word. `ACCESS_PLATFORM` is offered only when the device sits behind an IOMMU, and is
/// acked only when offered, exactly as the disk and net drivers do it: our DMA domain is an identity
/// map, so accepting it changes no address we compute, it only tells the device we know we are
/// translated.
const F_VERSION_1_HI: u32 = 1;
const F_ACCESS_PLATFORM_HI: u32 = 1 << 1;

/// The virtio device type a GPU reports. The kernel's PCI transport answers `DEVICE_ID` with the
/// type recovered from the PCI id, so this check means the same thing on either bus.
const VIRTUAL_IO_ID_GPU: u32 = 16;

/// The control virtqueue. A virtio-gpu also has a cursor queue (1); this driver has no cursor, so it
/// never sets that queue up, which keeps the confinement's two-queue ceiling untouched.
const CONTROL_Q: u64 = 0;

/// Our ring size, the one the kernel drives.
const QSIZE: usize = moho_abi::virtual_io::QUEUE_ENTRIES as usize;

const VIRTQ_DESC_F_NEXT: u16 = 1;
const VIRTQ_DESC_F_WRITE: u16 = 2;

// --- The DMA region's layout. Page 0 is driver-private; the surface starts at page 1. ---
//
// The ring offsets are the kernel's contract (`moho_abi::virtual_io`: queue q's rings sit at
// q * RING_BLOCK_BYTES plus each offset); queue 0 is the only one we use. The request and response
// buffers sit above both queues' ring blocks, the same place the net driver puts its packet buffers.
use moho_abi::virtual_io::{
    AVAILABLE_RING_OFFSET_BYTES, DESCRIPTOR_TABLE_OFFSET_BYTES, USED_RING_OFFSET_BYTES,
};
/// The control request the device reads. The largest command we send is 56 bytes.
const REQUEST_OFFSET_BYTES: u64 = 0x400;
/// The control response the device writes. `GET_DISPLAY_INFO`'s reply is 408 bytes (a header plus 16
/// scanout descriptions), which is what sizes this and why it is the last thing in page 0.
const RESPONSE_OFFSET_BYTES: u64 = 0x600;
/// The surface: page 1 onward, `display::SURFACE_PAGE_FRAMES` frames of it, shared with the client.
const SURFACE_OFFSET_BYTES: u64 = 0x1000;

// --- virtio-gpu control commands and responses (virtio spec 5.7). ---
const CMD_GET_DISPLAY_INFO: u32 = 0x0100;
const CMD_RESOURCE_CREATE_2D: u32 = 0x0101;
const CMD_SET_SCANOUT: u32 = 0x0103;
const CMD_RESOURCE_FLUSH: u32 = 0x0104;
const CMD_TRANSFER_TO_HOST_2D: u32 = 0x0105;
const CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const RESP_OK_NODATA: u32 = 0x1100;
const RESP_OK_DISPLAY_INFO: u32 = 0x1101;

/// A control header is 24 bytes: type, flags, fence id, context id, ring index, padding.
const HDR_LEN: u64 = 24;

/// The one resource this driver creates. Rung two will want several (one per client surface); the
/// contract already routes by endpoint, so that is a driver change and not a contract change.
const RESOURCE_ID: u32 = 1;
/// The scanout we drive. QEMU's virtio-gpu offers one output by default.
const SCANOUT_ID: u32 = 0;

/// The entry role that attacks its own confinement instead of serving (see [`run_backing_escape`]).
/// A mediated grant's first word; must match `DisplayRole::BackingEscape`'s number.
const ROLE_BACKING_ESCAPE: u64 = 1;

/// Failure codes reported to the spawner, so a bring-up failure names its step instead of hanging.
/// Each is OR'd into a `0xDEAD_...` word the kernel test prints.
const E_NOT_VIRTUAL_IO: u64 = 0x01;
const E_NOT_GPU: u64 = 0x02;
const E_FEATURES: u64 = 0x03;
const E_QUEUE: u64 = 0x04;
const E_DISPLAY_INFO: u64 = 0x05;
const E_CREATE_2D: u64 = 0x06;
const E_ATTACH_BACKING: u64 = 0x07;
const E_SET_SCANOUT: u64 = 0x08;
const E_DISPLAY_TOO_SMALL: u64 = 0x09;
const E_DMA_REFUSED: u64 = 0x0A;
const E_NO_COMPLETION: u64 = 0x0B;

fn mr(off: u64) -> u32 {
    TRANSPORT.read_register(off)
}

fn mw(off: u64, v: u32) {
    // On a mediated grant only DMA-*safe* registers reach the device; the queue-address and notify
    // registers are refused by the kernel and go through SETUP_QUEUE / NOTIFY instead.
    TRANSPORT.write_register(off, v);
}

// SAFETY: the `MAP` loop in `_start` maps `DMA_PAGE_FRAMES` frames read/write at `DMA_VA` before any
// command is written or the surface digested (milestone 139 round 4: this is the shared invariant
// `direct_memory_access_write`/`direct_memory_access_read` used to assert by hand at every call
// site, now checked once here and enforced per access rather than trusted at each of the few dozen
// ring/request/response/surface offsets below, `surface_pixel` included). Constructing a window
// touches no memory. On a direct grant the run is mapped where the startup page lists the region.
fn window() -> MappedWindow {
    // SAFETY: see the comment above; before any access, `_start` maps the run at `DMA_VA` on a
    // mediated grant, and a direct grant's spawner maps it at `TRANSPORT.region(DMA_VA)`.
    unsafe { MappedWindow::new(TRANSPORT.region(DMA_VA), DMA_PAGE_FRAMES * 4096) }
}

fn direct_memory_access_write<T: WindowInteger>(off: u64, val: T) {
    window().write_volatile(off, val);
}

fn direct_memory_access_read<T: WindowInteger>(off: u64) -> T {
    window().read_volatile(off)
}

/// Report a bring-up failure and stop. Distinct from every success word, so the kernel test prints
/// the step that failed rather than timing out on a silent driver.
fn die(code: u64) -> ! {
    send(REPORT, 0xDEAD_0000_0000_0000 | code, 0, 0);
    // Exit so the kernel reaps this thread instead of leaving it on a run queue forever; a leaked
    // spinner starves later tests (nifeos/record:notes/supervision.md).
    exit();
}

/// Write one 16-byte descriptor into queue 0's table: `{ u64 addr; u32 len; u16 flags; u16 next }`.
fn write_desc(i: u64, addr: u64, len: u32, flags: u16, next: u16) {
    let b = DESCRIPTOR_TABLE_OFFSET_BYTES + i * 16;
    direct_memory_access_write::<u64>(b, addr);
    direct_memory_access_write::<u32>(b + 8, len);
    direct_memory_access_write::<u16>(b + 12, flags);
    direct_memory_access_write::<u16>(b + 14, next);
}

/// Write a control header at `REQUEST_OFFSET_BYTES`: the command type, and zeros for everything else. We use no
/// fences (the used ring is our completion) and no 3D contexts, so every other field is zero.
fn write_hdr(cmd: u32) {
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES, cmd);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + 4, 0); // flags: no VIRTIO_GPU_FLAG_FENCE
    direct_memory_access_write::<u64>(REQUEST_OFFSET_BYTES + 8, 0); // fence_id
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + 16, 0); // ctx_id
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + 20, 0); // ring_idx + padding
}

/// Write a `virtio_gpu_rect` at `REQUEST_OFFSET_BYTES + at`.
fn write_rect(at: u64, x: u32, y: u32, w: u32, h: u32) {
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + at, x);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + at + 4, y);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + at + 8, w);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + at + 12, h);
}

/// **Submit the control command sitting at `REQUEST_OFFSET_BYTES` and wait for the device's reply.** Returns the
/// response type the device wrote into `RESPONSE_OFFSET_BYTES`.
///
/// Two descriptors: the request, which the device reads, and the response buffer, which it writes.
/// Both are inside our DMA region, so the kernel's validator passes them; a bug that aimed either
/// outside would be refused before the device was ever rung, which is why `E_DMA_REFUSED` is a
/// driver bug and not a device error.
fn submit(direct_memory_access_phys: u64, req_len: u32) -> u32 {
    // Zero the response type first: a stale OK from the previous command must not be readable as
    // this command's answer.
    direct_memory_access_write::<u32>(RESPONSE_OFFSET_BYTES, 0);

    write_desc(
        0,
        direct_memory_access_phys + REQUEST_OFFSET_BYTES,
        req_len,
        VIRTQ_DESC_F_NEXT,
        1,
    );
    write_desc(
        1,
        direct_memory_access_phys + RESPONSE_OFFSET_BYTES,
        512,
        VIRTQ_DESC_F_WRITE,
        0,
    );

    let used_before: u16 = direct_memory_access_read::<u16>(USED_RING_OFFSET_BYTES + 2);
    let idx: u16 = direct_memory_access_read::<u16>(AVAILABLE_RING_OFFSET_BYTES + 2);
    direct_memory_access_write::<u16>(
        AVAILABLE_RING_OFFSET_BYTES + 4 + (idx as u64 % QSIZE as u64) * 2,
        0,
    ); // ring[idx] = head 0
    virtual_io_ring_barrier(); // the descriptors and the ring slot must be visible before idx moves
    direct_memory_access_write::<u16>(AVAILABLE_RING_OFFSET_BYTES + 2, idx.wrapping_add(1));
    virtual_io_ring_barrier(); // idx must be visible before the kernel rings the device

    // The kernel validates both descriptors against our DMA region, copies them into the shadow
    // ring the device actually reads, and only then rings the doorbell.
    if TRANSPORT.notify(CONTROL_Q) < 0 {
        die(E_DMA_REFUSED);
    }

    // **The completion is the used ring advancing, not the wakeup.** The device's interrupt line is
    // shared across every driver that ever holds this device, and a wakeup can be spurious,
    // coalesced, or a previous operator's leftover, so the used index is what decides (nifeos/record:notes/dma.md,
    // the kill-mid-write section). The bound counts wake-ups, not time: a device that keeps raising
    // its line without completing ends in a legible failure, and a device that never raises it
    // leaves this process blocked in `interrupt_wait`, a hang only the watchdog catches.
    for _ in 0..64 {
        interrupt_wait(INTERRUPT); // blocks until the device raises its line
        let istatus = mr(INTERRUPT_STATUS);
        mw(INTERRUPT_ACK, istatus);
        interrupt_acknowledge(INTERRUPT); // re-enable the line the kernel masked when it fired
        virtual_io_ring_barrier();
        if direct_memory_access_read::<u16>(USED_RING_OFFSET_BYTES + 2) != used_before {
            return direct_memory_access_read::<u32>(RESPONSE_OFFSET_BYTES);
        }
    }
    die(E_NO_COMPLETION)
}

/// The virtio handshake, then queue 0. The queue is set up **through the kernel**, which programs
/// the ring addresses to fixed offsets in our region; we never choose them, which is what keeps the
/// device inside our grant.
fn initialize(direct_memory_access_phys: u64) -> (u32, u32) {
    if mr(MAGIC) != 0x7472_6976 {
        die(E_NOT_VIRTUAL_IO); // not "virt": we are not talking to a virtio device at all
    }
    // A direct grant's structures carry no device type (virtio-pci keeps it in configuration space,
    // which the driver is not granted), so there `direct::take` checked the type the device
    // handoff record names before any register access.
    if !direct::is_direct() && mr(DEVICE_ID) != VIRTUAL_IO_ID_GPU {
        die(E_NOT_GPU); // the kernel handed us something that is not a GPU
    }

    mw(STATUS, 0);
    mw(STATUS, S_ACKNOWLEDGE);
    mw(STATUS, S_ACKNOWLEDGE | S_DRIVER);

    // No low-word gpu features: not VIRGL (no 3D, that is milestone 34), not EDID, not
    // RESOURCE_BLOB. A 2D scanout out of guest pages is the whole of rung one.
    mw(DRIVER_FEATURES_SEL, 0);
    mw(DRIVER_FEATURES, 0);

    mw(DEVICE_FEATURES_SEL, 1);
    let dev_hi = mr(DEVICE_FEATURES);
    let mut ack_hi = F_VERSION_1_HI;
    if dev_hi & F_ACCESS_PLATFORM_HI != 0 {
        ack_hi |= F_ACCESS_PLATFORM_HI; // required when the device is behind the IOMMU
    }
    mw(DRIVER_FEATURES_SEL, 1);
    mw(DRIVER_FEATURES, ack_hi);

    mw(STATUS, S_ACKNOWLEDGE | S_DRIVER | S_FEATURES_OK);
    if mr(STATUS) & S_FEATURES_OK == 0 {
        die(E_FEATURES);
    }

    // The kernel places queue 0's rings at the contract's offsets.
    // On a direct grant the transport writes the same offsets itself, inside the region the IOMMU
    // confines.
    if TRANSPORT.setup_queue(QSIZE as u64, CONTROL_Q) != 0 {
        die(E_QUEUE);
    }

    mw(
        STATUS,
        S_ACKNOWLEDGE | S_DRIVER | S_FEATURES_OK | S_DRIVER_OK,
    );

    // Ask the device how big the display is. We do not have to obey it (SET_SCANOUT is bounded by
    // the resource, not the display), but a surface larger than the panel means the scanout would be
    // clipped somewhere we cannot see, so refuse loudly rather than draw into the dark.
    write_hdr(CMD_GET_DISPLAY_INFO);
    if submit(direct_memory_access_phys, HDR_LEN as u32) != RESP_OK_DISPLAY_INFO {
        die(E_DISPLAY_INFO);
    }
    // The reply is a header then 16 `virtio_gpu_display_one`, each a rect plus enabled and flags.
    // Scanout 0's rect starts right after the header.
    let dw: u32 = direct_memory_access_read::<u32>(RESPONSE_OFFSET_BYTES + HDR_LEN + 8);
    let dh: u32 = direct_memory_access_read::<u32>(RESPONSE_OFFSET_BYTES + HDR_LEN + 12);
    if dw < display::WIDTH || dh < display::HEIGHT {
        die(E_DISPLAY_TOO_SMALL);
    }
    (dw, dh)
}

/// Create the 2D resource, point it at the surface frames, and put it on the scanout. After this the
/// device holds a mapping of exactly the frames the client writes, and nothing else.
fn bring_up_surface(direct_memory_access_phys: u64) {
    // RESOURCE_CREATE_2D: a host-side image of our geometry and format.
    write_hdr(CMD_RESOURCE_CREATE_2D);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN, RESOURCE_ID);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 4, display::FORMAT);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 8, display::WIDTH);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 12, display::HEIGHT);
    if submit(direct_memory_access_phys, (HDR_LEN + 16) as u32) != RESP_OK_NODATA {
        die(E_CREATE_2D);
    }

    // RESOURCE_ATTACH_BACKING: the guest memory the device reads pixels out of. **One entry**,
    // because the surface is a contiguous run of frames inside our DMA region, which is what makes
    // the IOMMU domain cover it: the domain is exactly this region plus the kernel's shadow page, so
    // an entry pointing anywhere else would fail to translate and the device would refuse the
    // command. See nifeos/record:notes/framebuffer-contract.md.
    write_hdr(CMD_RESOURCE_ATTACH_BACKING);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN, RESOURCE_ID);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 4, 1); // nr_entries
    direct_memory_access_write::<u64>(
        REQUEST_OFFSET_BYTES + HDR_LEN + 8,
        direct_memory_access_phys + SURFACE_OFFSET_BYTES,
    ); // entry addr
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 16, display::SURFACE_BYTES); // entry length
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 20, 0); // entry padding
    if submit(direct_memory_access_phys, (HDR_LEN + 24) as u32) != RESP_OK_NODATA {
        die(E_ATTACH_BACKING);
    }

    // SET_SCANOUT: this resource, whole, is what the display shows.
    write_hdr(CMD_SET_SCANOUT);
    write_rect(HDR_LEN, 0, 0, display::WIDTH, display::HEIGHT);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 16, SCANOUT_ID);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 20, RESOURCE_ID);
    if submit(direct_memory_access_phys, (HDR_LEN + 24) as u32) != RESP_OK_NODATA {
        die(E_SET_SCANOUT);
    }
}

/// Serve one flush: copy the damaged rectangle from the surface into the host resource, then put
/// that resource on the screen. A device command that fails is [`Code::InputOutputError`]. The
/// rectangle lies inside the surface: `components::graphics_answer::answer` checks it before it
/// calls this.
///
/// Two device commands, in this order and for this reason: `TRANSFER_TO_HOST_2D` is what actually
/// reads our pixels (the device DMAs them out of the backing), and `RESOURCE_FLUSH` is what makes
/// the host show the result. A driver that only flushed would put stale pixels on the screen.
fn flush(direct_memory_access_phys: u64, rectangle: Rectangle) -> Result<(), Code> {
    let (x, y) = (rectangle.x(), rectangle.y());
    let (w, h) = (rectangle.width(), rectangle.height());

    write_hdr(CMD_TRANSFER_TO_HOST_2D);
    write_rect(HDR_LEN, x, y, w, h);
    // The offset of the rectangle's first pixel in the backing. The device walks rows of `stride`
    // from here, so this is the one place the surface's stride reaches the device.
    direct_memory_access_write::<u64>(
        REQUEST_OFFSET_BYTES + HDR_LEN + 16,
        display::offset_of(x, y) as u64,
    );
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 24, RESOURCE_ID);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 28, 0); // padding
    if submit(direct_memory_access_phys, (HDR_LEN + 32) as u32) != RESP_OK_NODATA {
        return Err(Code::InputOutputError);
    }

    write_hdr(CMD_RESOURCE_FLUSH);
    write_rect(HDR_LEN, x, y, w, h);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 16, RESOURCE_ID);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 20, 0); // padding
    if submit(direct_memory_access_phys, (HDR_LEN + 24) as u32) != RESP_OK_NODATA {
        return Err(Code::InputOutputError);
    }
    Ok(())
}

/// Read pixel `i` of the surface, through our own mapping of the shared frames.
fn surface_pixel(i: usize) -> u32 {
    direct_memory_access_read::<u32>(SURFACE_OFFSET_BYTES + (i * 4) as u64)
}

/// Attack this driver's own confinement: bring the device up honestly, then attach `victim`, a
/// frame the kernel left out of this device's IOMMU domain, as the resource's backing, and report
/// the device's response code. `direct_memory_access_phys` is the region's physical base. Runs on
/// either grant; on a direct one the IOMMU is the only barrier there is.
///
/// A virtio-gpu's backing addresses ride in a command payload the kernel does not parse (§18 (the
/// PCIe transport: the seam in the kernel) keeps device knowledge out of the transport), so the
/// IOMMU is the barrier, checked by the kernel test from its fault queue: QEMU answers a translation
/// failure with a bounce buffer, so the response code is not the evidence. `victim` comes from the
/// kernel because the test must know the exact address to look for. See
/// nifeos/record:notes/framebuffer-contract/iommu-escape-test.md.
fn run_backing_escape(direct_memory_access_phys: u64, victim: u64) -> ! {
    initialize(direct_memory_access_phys);

    write_hdr(CMD_RESOURCE_CREATE_2D);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN, RESOURCE_ID);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 4, display::FORMAT);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 8, display::WIDTH);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 12, display::HEIGHT);
    if submit(direct_memory_access_phys, (HDR_LEN + 16) as u32) != RESP_OK_NODATA {
        die(E_CREATE_2D);
    }

    // Attaching is itself the access the IOMMU must refuse: the device maps the backing here. Four
    // bytes, not a frame: the RISC-V IOMMU's 128-record fault queue latches its overflow bit and
    // then records nothing, so one translation and one fault ask the same question without a flood
    // (nifeos/record:notes/framebuffer-contract/iommu-escape-test.md).
    write_hdr(CMD_RESOURCE_ATTACH_BACKING);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN, RESOURCE_ID);
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 4, 1); // nr_entries
    direct_memory_access_write::<u64>(REQUEST_OFFSET_BYTES + HDR_LEN + 8, victim); // OUTSIDE the grant
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 16, 4); // one pixel: see above
    direct_memory_access_write::<u32>(REQUEST_OFFSET_BYTES + HDR_LEN + 20, 0);
    let resp = submit(direct_memory_access_phys, (HDR_LEN + 24) as u32);

    // Report what the device said about the attach. The kernel test decides whether the barrier held,
    // from the IOMMU's fault queue; this role does not get to grade its own attack.
    send(REPORT, display::status::BACKING, resp as u64, 0);
    exit();
}

user_mode_runtime::program_entry!(start);

fn start(arg0: u64, _arg1: u64, arg2: u64) -> ! {
    // A direct grant's device handoff record names the role.
    let granted = direct::take::<DisplayRole>();
    #[cfg(feature = "graphical_session_reset_probe")]
    assert!(!direct::is_direct() || direct::is_reset());
    // The escape role's target: in the role's block on a direct grant, in the third word on a
    // mediated one.
    let victim = match granted.map(|g| g.role) {
        Some(DisplayRole::BackingEscape(block)) => Some(block.victim.physical_address()),
        Some(DisplayRole::Serve) => None,
        None => (arg0 == ROLE_BACKING_ESCAPE).then_some(arg2),
    };
    // **The DMA region is ours to place** (milestone 108): one `PageFrame` capability naming the
    // whole [`DMA_PAGE_FRAMES`]-page run (DECISIONS §102), mapped read/write out of our own budget
    // in one `MAP` call. Before either role, because the rings live in the first page of it and the
    // escape attempt writes a descriptor too.
    // A direct grant's spawner mapped the run already, where the startup page lists it.
    if !direct::is_direct() && !user_mode_runtime::map_page_frame(DMA_FRAME, DMA_VA, true, BUDGET) {
        // Nothing to report: `display::status` has no code for "I never reached my own rings", and
        // inventing one would be a protocol change to say what the missing `UP` already says. A
        // spawner that never sees `UP` knows bring-up failed.
        exit();
    }
    // Where the region is, read out of the region (milestone 600 (provisional)): descriptors speak
    // physical addresses, and the progenitor that builds this driver holds the run as a capability
    // and knows none, so whoever built this process wrote the base into the tail of the first page
    // (`moho_abi::virtual_io::DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET`, past
    // `RESPONSE_OFFSET_BYTES`'s 408 bytes).
    // A direct grant's handoff carries the base instead.
    let direct_memory_access_phys = match granted {
        Some(g) => g.physical_address,
        // SAFETY: the whole run was just mapped read/write at `DMA_VA`, and the offset is inside
        // its first page.
        None => unsafe {
            core::ptr::read_volatile(
                (DMA_VA
                    + moho_abi::virtual_io::DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET)
                    as *const u64,
            )
        },
    };

    // Two roles in one binary, for the reason the blk attackers ride with the blk driver: the attack
    // differs from the honest driver by one field, and sharing the bring-up is what makes it a fair
    // test rather than a different program that fails for its own reasons.
    if let Some(victim) = victim {
        run_backing_escape(direct_memory_access_phys, victim);
    }

    let (dw, dh) = initialize(direct_memory_access_phys);
    bring_up_surface(direct_memory_access_phys);

    // The display is up: resource created, backed, and on the scanout. A spawner that never sees
    // this knows bring-up failed rather than drawing.
    send(
        REPORT,
        display::status::UP,
        display::WIDTH as u64 | ((display::HEIGHT as u64) << 32),
        dw as u64 | ((dh as u64) << 32),
    );

    // Serve the contract. One client today; the loop answers whoever holds the WRITE half of the
    // display endpoint, through the kernel-minted one-shot Reply, so it never names its caller.
    let mut reported_flush = false;
    loop {
        // A client's SEND_CAPABILITY is deleted rather than answered into (milestone 706 (a CALL
        // server can tell a Reply from a delegation)).
        let req = receive_request(DISPLAY);
        let reply_slot = req.delivered.into_reply();
        let mut shown = false;
        let (r0, r1) = answer(req.w0, req.w1, SURFACE, |rectangle| {
            let result = flush(direct_memory_access_phys, rectangle);
            shown = result.is_ok();
            result
        });
        if let Some(to) = reply_slot {
            reply(to, r0, r1);
        }

        // The driver-side witness, once, after the first successful flush; see
        // nifeos/record:notes/framebuffer-contract.md. This `send` blocks until received and nothing receives on
        // `DISPLAY` meanwhile, so a spawner that never takes it stops every flush after the first
        // (milestone 177 (wire the graphical terminal stack into the real interactive boot)'s hang).
        if !reported_flush && shown {
            reported_flush = true;
            let digest = display::checksum(surface_pixel);
            send(
                REPORT,
                display::status::FLUSHED,
                digest,
                display::PIXELS as u64,
            );
        }
    }
}

user_mode_runtime::panic_handler!();
