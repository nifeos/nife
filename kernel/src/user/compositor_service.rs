use core::sync::atomic::{Ordering, fence};

use compositor::SCENE;
use driver_process_contract::display;
use memory_address_kinds::PhysicalMemoryAddress;
use moho_abi::compositor::{Operation, bare, control_page, input_ring, window_list};

use super::*;
use crate::capability_object::{
    Rights, memory_region_capability, notification_capability, page_frame_run_capability,
    rendezvous_capability,
};
use crate::sched::{NotificationId, RendezvousId};

/// The budget the compositor and a capture client draw their screen mapping's page tables from,
/// sized as `display_service::MAP_BUDGET_PAGES` is: the 683-page screen spans two 2 MiB windows.
const MAP_BUDGET_PAGES: u64 = 24;

// The compositor's address space. Must match nifeos/display:compositor_program/src/main.rs. The compositor maps the
// screen capability where it chooses, up to 4 MiB from its `SCREEN_VA`, and these sit clear of it.
// A change to these addresses lands in three steps: nife accepts the new form beside the old one,
// nifeos/display moves its pin and nife takes that revision, and then nife drops the old form
// (the contract-pin rule in `xtask/src/disk.rs` beside `display_checkout_root`).
const WLIST_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0c00_0000,
    ))
    .start()
    .get();
const RING_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0c01_0000,
    ))
    .start()
    .get();
const CLIENT_RING_BASE: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0c02_0000,
    ))
    .start()
    .get();
/// What the compositor's startup page lists when a client can have focus. The window may be sparse,
/// as `window_is_mapped` allows: only the focusable clients' pages are mapped.
const COMPOSITOR_WINDOWS: [startup_page_contract::Window; 1] = [startup_page_contract::Window {
    kind: ::driver_process_contract::compositor_input::COMPOSITOR_RINGS_KIND,
    virtual_address: CLIENT_RING_BASE,
    pages: compositor::MAXIMUM_WINDOWS as u32,
}];
const CLIENT_BASE: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0e00_0000,
    ))
    .start()
    .get();
const CLIENT_STRIDE: u64 = 0x0000_0000_0010_0000;

// A client's address space, the same in every client. Must match fixtures/src/window.rs, which
// maps the screen itself and keeps `C_WLIST_VA` clear of it.
const CTL_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0060_0000,
    ))
    .start()
    .get();
const INPUT_RING_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0062_0000,
    ))
    .start()
    .get();
const SURFACE_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0061_0000,
    ))
    .start()
    .get();
const C_WLIST_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0c00_0000,
    ))
    .start()
    .get();

// Client roles. Must match fixtures/src/window.rs.
pub const ROLE_INPUT: u64 = 1 << 0;
pub const ROLE_PROBE_INPUT: u64 = 1 << 1;
/// The probe role that reaches for the neighbor's page.
///
/// Name: provisional, renamed 2026-12-13 (UTC) by lane/609-american-names to the house's American spelling.
pub const ROLE_PROBE_NEIGHBOR: u64 = 1 << 2;
pub const ROLE_PROBE_SCREEN: u64 = 1 << 3;
pub const ROLE_CAPTURE: u64 = 1 << 4;
pub const ROLE_VICTIM: u64 = 1 << 5;
pub const ROLE_SMALL_DAMAGE: u64 = 1 << 6;
pub const ROLE_PROBE_READ: u64 = 1 << 7;
pub const ROLE_LIE_DAMAGE: u64 = 1 << 8;
pub const ROLE_FORGE_CTL: u64 = 1 << 9;

/// The words of a control page up to and including the damage height, which is everything the
/// interface defines on it.
///
/// Name: provisional, minted 2026-12-25 (UTC) by `lane/5220-compositor-pages`.
pub const CONTROL_WORDS: usize = control_page::DAMAGE_HEIGHT_OFFSET_BYTES / 4 + 1;

/// The screen's frames, in the scanout's own geometry. The same run of frames rung one's driver
/// scans out, because the screen *is* rung one's surface.
const SCREEN_PAGE_FRAMES: core::num::NonZeroU64 =
    crate::capability_object::page_frame_run_len(display::SURFACE_PAGE_FRAMES as u64);

// The compositor states its own screen size and composites into the driver's surface, so the two
// must be one size. Neither crate names the other; the kernel wires them, so it checks.
const _: () = assert!(
    compositor::SCREEN_W == display::WIDTH && compositor::SCREEN_H == display::HEIGHT,
    "the compositor's screen and the driver's surface are not the same size",
);

/// What the kernel keeps after wiring a scene: the endpoints it can ring or listen on, and the
/// physical addresses of the frames it allocated, which it reads through the direct map as a
/// witness no process controls.
pub struct Wiring {
    /// Where clients (and the input source) ring. The kernel holds WRITE so a test can play the
    /// input driver.
    pub doorbell: RendezvousId,
    /// The compositor's report endpoint.
    pub report: RendezvousId,
    /// The screen's frames.
    pub screen: PhysicalMemoryAddress,
    /// The window-list page the compositor publishes.
    pub wlist: PhysicalMemoryAddress,
    /// The input ring page, shared with the input source and nobody else.
    pub ring: PhysicalMemoryAddress,
    /// Each client's frames: its control page, then its surface.
    pub client: [PhysicalMemoryAddress; compositor::MAXIMUM_WINDOWS],
    /// Each client's report endpoint. One per client, so the kernel knows who is speaking: the
    /// kernel is the spawner and may hold per-client channels, which is exactly the identity the
    /// compositor deliberately does not have.
    pub client_report: [RendezvousId; compositor::MAXIMUM_WINDOWS],
    /// Each focusable client's input ring page, shared with the compositor and that client alone.
    /// A frame of its own, so the run of control pages and surfaces keeps its layout.
    pub input_ring: [PhysicalMemoryAddress; compositor::MAXIMUM_WINDOWS],
    /// Each focusable client's input notification (the compositor holds WRITE, a window client
    /// READ, and a terminal's is bound to its thread).
    pub input_wake: [NotificationId; compositor::MAXIMUM_WINDOWS],
    pub n: usize,
    pub focusable: usize,
    image: &'static [u8],
    /// The display terminal's image, so a scene can hold window clients, terminals, or both.
    term_image: &'static [u8],
    typed: u32,
}

/// Wire a scene of `n` windows, the first `focusable` of them taking input, and start the
/// compositor. `display` speaks the display contract (`gpu_driver`, or a kernel stand-in), and
/// `screen` is the frames it scans out.
///
/// Returns once the compositor is spawned. A caller may spawn clients before `status::COMP_UP`
/// arrives on [`Wiring::report`], since a client's first act is a content-free `HELLO`. See
/// nifeos/record:notes/compositor/kernel-wiring.md.
pub fn start(
    n: usize,
    focusable: usize,
    display: RendezvousId,
    screen: PhysicalMemoryAddress,
) -> Wiring {
    assert!(n <= SCENE.len() && n <= compositor::MAXIMUM_WINDOWS && focusable <= n);
    let image = program("compositor").expect("no compositor program in the initial ramdisk");
    let client_image = program("window").expect("no window program in the initial ramdisk");
    let term_image =
        program("display_terminal").expect("no display_terminal program in the initial ramdisk");

    let wlist = zeroed_page_frame();
    let ring = zeroed_page_frame();
    let doorbell = crate::sched::create_rendezvous();
    let report = crate::sched::create_rendezvous();

    // One contiguous run for every client's frames, so a client's neighbor's pixels are the frames
    // physically after its own grant and the neighbor attack is a real one.
    let mut per_client = [0u64; compositor::MAXIMUM_WINDOWS];
    let mut total = 0u64;
    for (i, win) in SCENE.iter().take(n).enumerate() {
        per_client[i] = 1 + win.page_frames() as u64; // a control page, then the surface
        total += per_client[i];
    }
    // Zeroed so no client and no test ever reads a stale pixel.
    let run_base = crate::memory::alloc_contiguous_zeroed(total as usize)
        .expect("no contiguous run for the compositor's client surfaces")
        .physical_address();

    let mut client = [PhysicalMemoryAddress::new(0); compositor::MAXIMUM_WINDOWS];
    let mut client_report = [0; compositor::MAXIMUM_WINDOWS];
    let mut input_ring = [PhysicalMemoryAddress::new(0); compositor::MAXIMUM_WINDOWS];
    let mut input_wake = [0; compositor::MAXIMUM_WINDOWS];
    let mut at = run_base;
    for i in 0..n {
        client[i] = at;
        at = PhysicalMemoryAddress::new(at.get() + per_client[i] * FRAME_BYTES);
        client_report[i] = crate::sched::create_rendezvous();
    }
    let wake_region = crate::memory_region::create(compositor::MAXIMUM_WINDOWS as u64)
        .expect("no notification region for the compositor");
    for i in 0..focusable {
        input_ring[i] = zeroed_page_frame();
        input_wake[i] = crate::sched::create_notification_from(wake_region)
            .expect("no input notification for a focusable client");
    }

    let (maps, m) = compositor_maps(
        wlist,
        ring,
        &input_ring[..focusable],
        n,
        &per_client,
        &client,
    );

    let budget =
        crate::memory_region::create(MAP_BUDGET_PAGES).expect("no map budget for the compositor");

    let mut grants = [rendezvous_capability(report, Rights::WRITE); MAXIMUM_COMP_GRANTS];
    grants[1] = rendezvous_capability(display, Rights::WRITE);
    grants[2] = rendezvous_capability(doorbell, Rights::READ);
    grants[3] = page_frame_run_capability(
        screen.get(),
        SCREEN_PAGE_FRAMES,
        Rights::READ.union(Rights::WRITE),
    );
    grants[4] = memory_region_capability(budget);
    for i in 0..focusable {
        grants[COMP_INPUT_BASE as usize + i] =
            notification_capability(input_wake[i], Rights::WRITE);
    }
    let ngrants = COMP_INPUT_BASE as usize + focusable;

    crate::sched::spawn(move || {
        run(
            image,
            Spawn {
                arg0: n as u64,
                arg1: focusable as u64,
                arg2: 0,
                grants: &grants[..ngrants],
                maps: &maps[..m],
                windows: if focusable == 0 {
                    &[]
                } else {
                    &COMPOSITOR_WINDOWS
                },
            },
        )
    })
    .expect("could not spawn the compositor");

    Wiring {
        doorbell,
        report,
        screen,
        wlist,
        ring,
        client,
        client_report,
        input_ring,
        input_wake,
        n,
        focusable,
        image: client_image,
        term_image,
        typed: 0,
    }
}

/// The compositor's `Spawn::maps`: the window list, the source's input ring, each focusable
/// client's input ring, and each client's control page and surface. Returns the table and how many
/// entries are used.
///
/// The screen is not here: as one-page mappings it would overflow the 1 KiB a spawn closure may
/// capture (`kernel/src/thread.rs`), so it is one `PageFrame` grant the compositor maps itself.
fn compositor_maps(
    wlist: PhysicalMemoryAddress,
    ring: PhysicalMemoryAddress,
    input_rings: &[PhysicalMemoryAddress],
    n: usize,
    per_client: &[u64; compositor::MAXIMUM_WINDOWS],
    client: &[PhysicalMemoryAddress; compositor::MAXIMUM_WINDOWS],
) -> ([Mapping; MAXIMUM_COMP_MAPS], usize) {
    let mut maps = [Mapping {
        va: 0,
        phys: PhysicalMemoryAddress::new(0),
        flags: Flags::user_data(),
    }; MAXIMUM_COMP_MAPS];
    let mut m = 0;
    maps[m] = Mapping {
        va: WLIST_VA,
        phys: wlist,
        flags: Flags::user_data(),
    };
    m += 1;
    maps[m] = Mapping {
        va: RING_VA,
        phys: ring,
        flags: Flags::user_data(),
    };
    m += 1;
    for (i, &phys) in input_rings.iter().enumerate() {
        maps[m] = Mapping {
            va: CLIENT_RING_BASE + i as u64 * FRAME_BYTES,
            phys,
            flags: Flags::user_data(),
        };
        m += 1;
    }
    for i in 0..n {
        for k in 0..per_client[i] {
            maps[m] = Mapping {
                va: CLIENT_BASE + i as u64 * CLIENT_STRIDE + k * FRAME_BYTES,
                phys: PhysicalMemoryAddress::new(client[i].get() + k * FRAME_BYTES),
                flags: Flags::user_data(),
            };
            m += 1;
        }
    }
    (maps, m)
}

impl Wiring {
    /// Spawn window client `i` in `role`. Its whole authority: a report endpoint, the doorbell, its
    /// own control page and surface, an input notification and ring if it is focusable, and (only
    /// for [`ROLE_CAPTURE`]) a read-only grant of the screen and a mapping of the window list.
    ///
    /// BUGS: the slot's frames are mapped as they are, not scrubbed, so a client spawned into a
    /// slot an earlier client used would see that client's last pixels until it painted. Nothing
    /// respawns a client today. Read from this code, not run. See nifeos/record:notes/compositor-claim-25.md.
    pub fn spawn_client(&self, i: usize, role: u64) {
        self.spawn_client_probing(i, role, self.neighbor_probe_virtual_address(i));
    }

    /// [`spawn_client`](Self::spawn_client) with the address a probing role reaches for chosen by the
    /// caller rather than fixed at its neighbor's first pixel frame, so one test can aim the same
    /// attacker at the neighbor's control page and at each of its pixel frames.
    pub fn spawn_client_probing(&self, i: usize, role: u64, probe: u64) {
        let frames = SCENE[i].page_frames() as u64;
        let mut maps = [Mapping {
            va: 0,
            phys: PhysicalMemoryAddress::new(0),
            flags: Flags::user_data(),
        }; MAXIMUM_CLIENT_MAPS];
        let mut m = 0;
        maps[m] = Mapping {
            va: CTL_VA,
            phys: self.client[i],
            flags: Flags::user_data(),
        };
        m += 1;
        for k in 0..frames {
            maps[m] = Mapping {
                va: SURFACE_VA + k * FRAME_BYTES,
                phys: PhysicalMemoryAddress::new(self.client[i].get() + (1 + k) * FRAME_BYTES),
                flags: Flags::user_data(),
            };
            m += 1;
        }
        if role & ROLE_CAPTURE != 0 {
            maps[m] = Mapping {
                va: C_WLIST_VA,
                phys: self.wlist,
                flags: Flags::user_read_only_data(),
            };
            m += 1;
        }

        if i < self.focusable {
            maps[m] = Mapping {
                va: INPUT_RING_VIRTUAL_ADDRESS,
                phys: self.input_ring[i],
                flags: Flags::user_data(),
            };
            m += 1;
        }

        let mut grants = [rendezvous_capability(self.client_report[i], Rights::WRITE); 3];
        grants[1] = rendezvous_capability(self.doorbell, Rights::WRITE);
        let ngrants = if i < self.focusable {
            grants[2] = notification_capability(self.input_wake[i], Rights::READ);
            3
        } else {
            // Slot 2 must stay empty: this client's attempt to wait for input is `NoSuchSlot`, not
            // anyone's refusal. See ROLE_PROBE_INPUT.
            2
        };

        // The screen (slot 3, `READ` only) and its map budget (slot 4) go only to `ROLE_CAPTURE`, by
        // `grant_at`, since a sequential fill cannot leave slot 2 empty. See
        // nifeos/record:notes/compositor/kernel-wiring.md.
        let capture_budget = if role & ROLE_CAPTURE != 0 {
            Some(
                crate::memory_region::create(MAP_BUDGET_PAGES)
                    .expect("no map budget for a capture client"),
            )
        } else {
            None
        };
        let screen = self.screen;

        let image = self.image;
        crate::sched::spawn(move || {
            if let Some(budget) = capture_budget {
                crate::sched::grant_at(
                    3,
                    page_frame_run_capability(screen.get(), SCREEN_PAGE_FRAMES, Rights::READ),
                )
                .expect("client slot 3 was occupied");
                crate::sched::grant_at(4, memory_region_capability(budget))
                    .expect("client slot 4 was occupied");
            }
            run(
                image,
                Spawn {
                    arg0: role,
                    arg1: probe,
                    arg2: 0,
                    grants: &grants[..ngrants],
                    maps: &maps[..m],
                    windows: &[],
                },
            )
        })
        .expect("could not spawn a window client");
    }

    /// The address, in client `i`'s own address space, where its neighbor's first pixel page
    /// would be: two pages past the end of `i`'s surface, after the neighbor's control page. The
    /// attacker is handed it so the test can assert on the exact faulting address.
    ///
    /// Name: provisional, renamed 2026-12-13 (UTC) by lane/609-american-names to the house's American spelling.
    pub fn neighbor_probe_virtual_address(&self, i: usize) -> u64 {
        SURFACE_VA + (SCENE[i].page_frames() as u64 + 1) * FRAME_BYTES
    }

    /// The physical frame the probe address would reach if it were mapped. The test asserts this is
    /// the neighbor's first pixel frame, which is what makes the attack a real one.
    ///
    /// Name: provisional, renamed 2026-12-13 (UTC) by lane/609-american-names to the house's American spelling.
    pub fn neighbor_probe_phys(&self, i: usize) -> PhysicalMemoryAddress {
        PhysicalMemoryAddress::new(
            self.client[i].get() + (SCENE[i].page_frames() as u64 + 2) * FRAME_BYTES,
        )
    }

    /// Client `i`'s surface, digested by the kernel through the direct map: a witness that
    /// belongs to nobody in userspace.
    pub fn client_surface_digest(&self, i: usize) -> u64 {
        let base = mmu::phys_to_virt(PhysicalMemoryAddress::new(
            self.client[i].get() + FRAME_BYTES,
        ))
        .get();
        compositor::surface_checksum(SCENE[i].w, SCENE[i].h, |k| {
            // SAFETY: inside the frames this kernel allocated for client `i`'s surface, reached
            // through the direct map.
            unsafe { core::ptr::read_volatile((base + (k * 4) as u64) as *const u32) }
        })
    }

    /// The first [`CONTROL_WORDS`] words of client `i`'s control page (everything the interface
    /// defines), read by the kernel through the direct map: a witness of what the compositor and the client did to
    /// that page, taken by a party neither of them controls.
    pub fn client_control_words(&self, i: usize) -> [u32; CONTROL_WORDS] {
        let base = mmu::phys_to_virt(self.client[i]).get();
        let mut out = [0u32; CONTROL_WORDS];
        for (k, w) in out.iter_mut().enumerate() {
            // SAFETY: inside the control frame this kernel allocated for client `i`.
            *w = unsafe { core::ptr::read_volatile((base + (k * 4) as u64) as *const u32) };
        }
        out
    }

    /// The composed screen, read by the kernel through the direct map.
    pub fn screen_pixel(&self, x: u32, y: u32) -> u32 {
        let at = mmu::phys_to_virt(self.screen).get() + (y * compositor::SCREEN_W + x) as u64 * 4;
        // SAFETY: inside the scanout frames, reached through the direct map.
        unsafe { core::ptr::read_volatile(at as *const u32) }
    }

    /// Write `v` into the screen at `(x, y)`: the poison a damage test needs, so that "the
    /// compositor did not touch this" is an observation rather than an inference.
    pub fn poison_screen_pixel(&self, x: u32, y: u32, v: u32) {
        let at = mmu::phys_to_virt(self.screen).get() + (y * compositor::SCREEN_W + x) as u64 * 4;
        // SAFETY: as above; the kernel owns these frames and no device is reading them in the
        // tests that poison (the display is a kernel stand-in there).
        unsafe { core::ptr::write_volatile(at as *mut u32, v) };
    }

    /// Which window the compositor says has focus, read out of the page it publishes. The
    /// compositor's decision, witnessed rather than asked for.
    pub fn focused(&self) -> u32 {
        let at = mmu::phys_to_virt(self.wlist).get() + window_list::FOCUSED_OFFSET_BYTES as u64;
        // SAFETY: inside the window-list frame this kernel allocated.
        unsafe { core::ptr::read_volatile(at as *const u32) }
    }

    /// Play the input driver: [`put_typed`](Self::put_typed) `bytes`, then ring the doorbell.
    ///
    /// The authority exercised is the ring mapping, not the doorbell, which any client can ring.
    /// The `CALL` returns once the compositor has processed the frame: each byte is then in the
    /// focused client's input ring, not yet on the screen.
    pub fn type_bytes(&mut self, bytes: &[u8]) {
        self.put_typed(bytes);
        let word_0 = bare(Operation::COMMIT).expect("an operation that takes no operand");
        self.ring_doorbell(word_0, 0);
    }

    /// Put `bytes` in the source ring and its count, and ring nothing. The compositor takes them
    /// at its next frame, whoever rings for it. By the writer's rule of
    /// `moho_abi::compositor::input_ring`, the first byte that finds the ring full is dropped, and
    /// so is every byte after it.
    ///
    /// Name: provisional, minted 2026-12-24 (UTC) by lane/5233-compositor-input-ring.
    pub fn put_typed(&mut self, bytes: &[u8]) {
        let base = mmu::phys_to_virt(self.ring).get();
        // SAFETY: inside the ring frame this kernel allocated and shares with the compositor.
        let consumed = unsafe {
            core::ptr::read_volatile(
                (base + input_ring::CONSUMED_OFFSET_BYTES as u64) as *const u32,
            )
        };
        // PAIR: the release fence in `drain_input` in nifeos/display:compositor_program/src/main.rs.
        fence(Ordering::Acquire);
        for &b in bytes {
            if self.typed.wrapping_sub(consumed) >= input_ring::CAPACITY_BYTES as u32 {
                break;
            }
            let at = base + input_ring::byte_offset_bytes(self.typed) as u64;
            // SAFETY: inside the ring frame.
            unsafe { core::ptr::write_volatile(at as *mut u8, b) };
            self.typed = self.typed.wrapping_add(1);
        }
        // PAIR: the acquire fence in `drain_input` in nifeos/display:compositor_program/src/main.rs. The `CALL` in
        // `type_bytes` orders its own frame only; any client's commit drains this ring.
        fence(Ordering::Release);
        // SAFETY: inside the ring frame.
        unsafe {
            core::ptr::write_volatile(
                (base + input_ring::PRODUCED_OFFSET_BYTES as u64) as *mut u32,
                self.typed,
            );
        };
    }

    /// Play client `i`'s half of a commit, through the direct map: write `damage`, which is
    /// `(x, y, width, height)`, in its control page, then a release fence, then `sequence`. Rings
    /// nothing.
    ///
    /// Name: provisional, minted 2026-12-25 (UTC) by lane/5220-compositor-refused-flush.
    pub fn publish_commit(&self, i: usize, sequence: u32, damage: (u32, u32, u32, u32)) {
        let base = mmu::phys_to_virt(self.client[i]).get();
        let store = |offset: usize, value: u32| {
            // SAFETY: inside the control frame this kernel allocated for client `i`.
            unsafe { core::ptr::write_volatile((base + offset as u64) as *mut u32, value) };
        };
        let (x, y, width, height) = damage;
        store(control_page::DAMAGE_X_OFFSET_BYTES, x);
        store(control_page::DAMAGE_Y_OFFSET_BYTES, y);
        store(control_page::DAMAGE_WIDTH_OFFSET_BYTES, width);
        store(control_page::DAMAGE_HEIGHT_OFFSET_BYTES, height);
        // PAIR: the acquire fence in `serve_frame` in nifeos/display:compositor_program/src/main.rs.
        fence(Ordering::Release);
        store(control_page::SEQUENCE_OFFSET_BYTES, sequence);
    }

    /// Client `i`'s input ring counts, `(consumed, produced)`, read by the kernel through the
    /// direct map.
    ///
    /// Name: provisional, minted 2026-12-24 (UTC) by lane/5233-compositor-input-ring.
    pub fn input_counts(&self, i: usize) -> (u32, u32) {
        let base = mmu::phys_to_virt(self.input_ring[i]).get();
        let count = |offset: usize| {
            // SAFETY: inside the ring frame this kernel allocated for client `i`.
            unsafe { core::ptr::read_volatile((base + offset as u64) as *const u32) }
        };
        (
            count(input_ring::CONSUMED_OFFSET_BYTES),
            count(input_ring::PRODUCED_OFFSET_BYTES),
        )
    }

    /// Send the doorbell any two words and return the reply's `r0` and `r1`, which are words 0
    /// and 1 of what `ipc_call` returns. Any two, so that a test can send what no client's code can
    /// build.
    ///
    /// Name: provisional, minted 2026-12-25 (UTC) by lane/5220-compositor-doorbell.
    pub fn ring_doorbell(&self, word_0: u64, word_1: u64) -> (u64, u64) {
        let reply = crate::sched::ipc_call(self.doorbell, [word_0, word_1]);
        (reply[0], reply[1])
    }

    /// Spawn a display terminal as window `i`, with exactly a window client's authority plus an
    /// output page an application writes `OPERATION_WRITE` bytes into (§10 (process model:
    /// capability-based, microkernel)).
    ///
    /// It has one wait point (§33 (the compositor's authority is memory, not messages)), so its
    /// input notification is bound to its thread and ends the receive on the endpoint it serves.
    /// Returns the output page and that endpoint. Panics unless `i` is below `focusable`, since
    /// otherwise the terminal would have no input notification or ring. The bind follows the spawn:
    /// a signal that lands before it is kept in the word, and the bind or the next receive delivers
    /// it. See nifeos/record:notes/compositor/kernel-wiring.md.
    pub fn spawn_terminal(&self, i: usize) -> TermClient {
        assert!(
            i < self.focusable,
            "a display terminal must be focusable: it takes an input notification and ring",
        );
        // At least one character cell, not a whole number of them: the terminal paints the strip
        // no cell covers as background on its first frame.
        assert!(
            SCENE[i].w >= video_terminal::CELL_W && SCENE[i].h >= video_terminal::CELL_H,
            "window {i} is too small for one character cell",
        );

        let out = crate::memory::alloc_zeroed()
            .expect("no output-page frame for a display terminal")
            .physical_address();

        let frames = SCENE[i].page_frames() as u64;
        let mut maps = [Mapping {
            va: 0,
            phys: PhysicalMemoryAddress::new(0),
            flags: Flags::user_data(),
        }; MAXIMUM_CLIENT_MAPS];
        let mut m = 0;
        maps[m] = Mapping {
            va: T_CTL_VA,
            phys: self.client[i],
            flags: Flags::user_data(),
        };
        m += 1;
        maps[m] = Mapping {
            va: T_OUT_VA,
            phys: out,
            flags: Flags::user_data(),
        };
        m += 1;
        maps[m] = Mapping {
            va: T_INPUT_RING_VIRTUAL_ADDRESS,
            phys: self.input_ring[i],
            flags: Flags::user_data(),
        };
        m += 1;
        for k in 0..frames {
            maps[m] = Mapping {
                va: T_SURFACE_VA + k * FRAME_BYTES,
                phys: PhysicalMemoryAddress::new(self.client[i].get() + (1 + k) * FRAME_BYTES),
                flags: Flags::user_data(),
            };
            m += 1;
        }

        let ep = crate::sched::create_rendezvous();
        let grants = [
            rendezvous_capability(self.client_report[i], Rights::WRITE),
            rendezvous_capability(self.doorbell, Rights::WRITE),
            rendezvous_capability(ep, Rights::READ),
        ];
        let image = self.term_image;
        let tid = crate::sched::spawn(move || {
            run(
                image,
                Spawn {
                    arg0: video_terminal::status::MODE_WINDOW,
                    arg1: 0,
                    arg2: 0,
                    grants: &grants,
                    maps: &maps[..m],
                    windows: &TERMINAL_WINDOWS,
                },
            )
        })
        .expect("could not spawn a display terminal");
        crate::sched::notification_bind(self.input_wake[i], tid)
            .expect("bind a terminal's input notification");

        TermClient { out, ep }
    }
}

// A display terminal's address space. Must match components/src/display_terminal.rs, which uses
// these addresses in both `MODE_DISPLAY` and `MODE_WINDOW`, so they sit clear of the full scanout.
const T_SURFACE_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0060_0000,
    ))
    .start()
    .get();
const T_OUT_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0a00_0000,
    ))
    .start()
    .get();
const T_CTL_VA: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0a01_0000,
    ))
    .start()
    .get();

const T_INPUT_RING_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0a02_0000,
    ))
    .start()
    .get();
/// What a display terminal's startup page lists.
const TERMINAL_WINDOWS: [startup_page_contract::Window; 1] = [startup_page_contract::Window {
    kind: ::driver_process_contract::compositor_input::TERMINAL_RING_KIND,
    virtual_address: T_INPUT_RING_VIRTUAL_ADDRESS,
    pages: 1,
}];

/// A display terminal running as a compositor client, from the spawner's side: the page it reads
/// an application's bytes out of, and the endpoint it serves.
pub struct TermClient {
    pub out: PhysicalMemoryAddress,
    pub ep: crate::sched::RendezvousId,
}

impl TermClient {
    /// Play the application: `OPERATION_WRITE` this text and return when it is on the screen.
    pub fn print(&self, text: &[u8]) {
        super::term_print(self.out, self.ep, text);
    }
}

/// The most mappings a compositor can need: the list, the source's ring, and every client's input
/// ring, control page and surface. The screen is a `PageFrame` grant instead.
const MAXIMUM_COMP_MAPS: usize = 2 + compositor::MAXIMUM_WINDOWS * (2 + MAXIMUM_SURFACE_PAGES);
/// The most page frames a client's surface may take: one `Mapping` each, beside its control page.
/// The tables are sized from it, and they must fit the 1 KiB a spawn closure may capture
/// (`kernel/src/thread.rs` asserts that), so a window too big for it is refused below, at build
/// time, rather than as an index out of bounds when the compositor is wired.
const MAXIMUM_SURFACE_PAGES: usize = 4;
const _: () = {
    let mut i = 0;
    while i < compositor::SCENE.len() {
        assert!(
            compositor::SCENE[i].page_frames() as usize <= MAXIMUM_SURFACE_PAGES,
            "a SCENE window's surface needs more page frames than MAXIMUM_SURFACE_PAGES",
        );
        i += 1;
    }
};
/// The most a client can need: its control page, its surface, its input ring, and (capture only)
/// the window list.
/// A capture client maps the screen itself, out of its `SCREEN_FRAME` and `BUDGET` grants.
const MAXIMUM_CLIENT_MAPS: usize = 1 + MAXIMUM_SURFACE_PAGES + 2;
/// Report, display, doorbell, the screen `PageFrame`, its map budget, then one input notification
/// per focusable client starting at [`COMP_INPUT_BASE`].
const MAXIMUM_COMP_GRANTS: usize = COMP_INPUT_BASE as usize + compositor::MAXIMUM_WINDOWS;
/// The first of the compositor's per-client input-notification grant slots. Must match
/// `nifeos/display:compositor_program/src/main.rs`'s own `INPUT` constant. A change to this grant
/// slot takes the same three steps as the compositor's addresses above (the contract-pin rule in
/// `xtask/src/disk.rs` beside `display_checkout_root`).
const COMP_INPUT_BASE: u64 = 5;

/// A fresh zeroed frame, for a page the kernel hands two processes to share.
fn zeroed_page_frame() -> PhysicalMemoryAddress {
    crate::memory::alloc_zeroed()
        .expect("no frame for the compositor's shared pages")
        .physical_address()
}
