//! **The devices the kernel granted the progenitor**, read once from the boot information page
//! (milestone 1190 (the progenitor reads its devices from a boot information page)). The kernel
//! places each device's capabilities first-free and names them on the page by kind, so this
//! crate knows no device slot; [`Devices::read`] turns the page into the slots
//! [`boot`](crate::boot) builds from. A device the page does not name is `None`, which replaces the
//! probe of an empty slot. See `nifeos/record:design/roadmap/1190-the-progenitor-reads-its-devices-from-a-boot-information-page.md`.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/1190-boot-information-page. The module, the
//! file, [`Devices`], [`Endowed`] and their fields.

use boot_information_contract::{Kind, Page, Role};

use super::file_service_tree::{
    DIRECT_DATA_PLANE_VIRTUAL_ADDRESS, DIRECT_HAND_OFF_VIRTUAL_ADDRESS,
    DIRECT_REGISTERS_VIRTUAL_ADDRESS,
};
use super::*;

/// Where the progenitor maps the boot information page while it reads it, given up straight
/// after. In the scratch family of [`RNG_DMA_PEEK_VA`], and inside the image staging window
/// (`image_request`), which is why [`Devices::read`] must unmap it: a page left here makes every
/// image longer than three MiB fail to stage.
const BOOT_INFORMATION_PEEK_VIRTUAL_ADDRESS: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(0x0fb0_0000))
    .start()
    .get();

/// **Every device the boot information page names**, as the slots its capabilities landed in.
/// A virtio trio is `[transport, interrupt, DMA]`, in `boot_information_contract::Role`'s order.
#[derive(Clone, Copy)]
pub(super) struct Devices {
    /// The console UART: its registers (a `DeviceFrame` to map into the console and input
    /// drivers, or on `x86_64` COM1's `PortRange`) and its receive interrupt. Every boot has one.
    pub(super) uart: [u64; 2],
    /// A virtio-rng trio (DECISIONS §120 (a QEMU-only virtio-rng stopgap for the interactive
    /// boot)). The transport and the DMA page with `GRANT`, so they can go to the entropy service
    /// built on them; the DMA page carries its own physical base at its last eight bytes
    /// (`moho_abi::virtual_io::DIRECT_MEMORY_ACCESS_REGION_BASE_PHYSICAL_ADDRESS_WORD_OFFSET`),
    /// which this process reads once and then gives the frame away. The interrupt arrives
    /// unenabled on riscv64, where only the kernel knows the boot hart.
    pub(super) entropy: Option<DeviceGrant>,
    /// A virtio-net trio, [`entropy`](Self::entropy)'s shape exactly, delegated whole into the
    /// `net_stack` this process builds.
    pub(super) network: Option<[u64; 3]>,
    /// A virtio-gpu: its grant, the DMA run being the rings page and then the surface, and the
    /// surface run alone, minted apart because nothing narrows a run and `display_terminal` must
    /// not reach the rings. The spawn service keeps them all and builds each `graphical_terminal`
    /// session's drivers from them; deleted at boot when no session can be built.
    pub(super) gpu: Option<(DeviceGrant, u64)>,
    /// A virtio keyboard, only ever beside [`gpu`](Self::gpu), kept by the spawn service for a
    /// session's `keyboard_driver`.
    pub(super) keyboard: Option<DeviceGrant>,
    /// Disk 0, mediated or direct, every capability with `GRANT`, passed to `boot_self_test`'s
    /// `block_device` check and then deleted.
    pub(super) self_test_disk: Option<DeviceGrant>,
    /// The filesystem disk, unmounted (milestone 811 (the boot services leave the kernel)): a
    /// second virtio disk. The supervision tree's block driver and filesystem server are built on
    /// it.
    pub(super) file_system_disk: Option<DeviceGrant>,
    /// The NVMe disk, unmounted: BAR0's register page, its doorbell page and the controller's
    /// confined DMA run, with the run's physical base in its
    /// `driver_process_contract::non_volatile_memory_express::PHYSICAL_BASE_PAGE`.
    pub(super) non_volatile_memory_express_disk: Option<[u64; 3]>,
    /// The machine's RTC: its kind, as `driver_process_contract::clock::real_time_clock` numbers them, and its
    /// registers (a PL031's or a Goldfish RTC's page, read-only, or the CMOS's `PortRange`).
    pub(super) real_time_clock: Option<(u64, u64)>,
    /// The CPU's seed instruction, as `boot_information_contract::seed_instruction` numbers it,
    /// when the kernel found one.
    pub(super) seed_instruction: Option<u64>,
}

impl Devices {
    /// Map the page at `page_slot` read-only with `ut` paying for the page tables, read it, and give
    /// up both the mapping (through `own_space`, this process's own address space) and the
    /// capability. `None` when the slot holds no page this reader accepts, the page names no
    /// console UART, or the mapping cannot be given up: then nothing can be said, and the caller
    /// stops.
    #[inline(never)]
    pub(super) fn read(page_slot: u64, ut: u64, own_space: u64) -> Option<Self> {
        if !map_page_frame(page_slot, BOOT_INFORMATION_PEEK_VIRTUAL_ADDRESS, false, ut) {
            return None;
        }
        // SAFETY: the kernel just mapped one page read-only at the peek address, and it wrote the
        // frame before this process started and never writes it again, so the slice is the page
        // as it stands for as long as it lives. It is dropped before the mapping is given up.
        let bytes = unsafe {
            core::slice::from_raw_parts(
                BOOT_INFORMATION_PEEK_VIRTUAL_ADDRESS as *const u8,
                boot_information_contract::PAGE_BYTES,
            )
        };
        let devices = boot_information_contract::read_page(bytes)
            .ok()
            .and_then(|page| Self::from_page(&page));
        // Not process_builder::give_up_own_page, which does nothing until boot_steps names the own
        // space to it, and that is after this read.
        let unmapped = user_mode_runtime::address_space_remove_page(
            own_space,
            BOOT_INFORMATION_PEEK_VIRTUAL_ADDRESS,
        ) == 0;
        capability_delete(page_slot);
        devices.filter(|_| unmapped)
    }

    fn from_page(page: &Page<'_>) -> Option<Self> {
        let slot = |kind, instance, role| page.find(kind, instance)?.slot(role);
        let trio = |kind, instance| {
            Some([
                slot(kind, instance, Role::Registers)?,
                slot(kind, instance, Role::Interrupt)?,
                slot(kind, instance, Role::DirectMemoryAccess)?,
            ])
        };
        let gpu = DeviceGrant::from_page(page, Kind::VIRTUAL_IO_GRAPHICS, 0).zip(slot(
            Kind::GRAPHICS_SURFACE,
            0,
            Role::DirectMemoryAccess,
        ));
        let non_volatile_memory_express_disk = (|| {
            let controller = Kind::NON_VOLATILE_MEMORY_EXPRESS_CONTROLLER;
            Some([
                slot(controller, 0, Role::Registers)?,
                slot(
                    Kind::NON_VOLATILE_MEMORY_EXPRESS_DOORBELLS,
                    0,
                    Role::Registers,
                )?,
                slot(controller, 0, Role::DirectMemoryAccess)?,
            ])
        })();
        let real_time_clock = [
            (
                Kind::PRIME_CELL_REAL_TIME_CLOCK,
                driver_process_contract::clock::real_time_clock::PL031,
            ),
            (
                Kind::GOLDFISH_REAL_TIME_CLOCK,
                driver_process_contract::clock::real_time_clock::GOLDFISH,
            ),
            (
                Kind::COMPLEMENTARY_METAL_OXIDE_SEMICONDUCTOR_REAL_TIME_CLOCK,
                driver_process_contract::clock::real_time_clock::CMOS,
            ),
        ]
        .into_iter()
        .find_map(|(kind, number)| Some((number, slot(kind, 0, Role::Registers)?)));
        Some(Self {
            uart: [
                slot(Kind::CONSOLE_SERIAL_PORT, 0, Role::Registers)?,
                slot(Kind::CONSOLE_SERIAL_PORT, 0, Role::Interrupt)?,
            ],
            entropy: DeviceGrant::from_page(page, Kind::VIRTUAL_IO_ENTROPY, 0),
            network: trio(Kind::VIRTUAL_IO_NETWORK, 0),
            gpu,
            keyboard: DeviceGrant::from_page(page, Kind::VIRTUAL_IO_KEYBOARD, 0),
            self_test_disk: DeviceGrant::from_page(page, Kind::VIRTUAL_IO_BLOCK, 0),
            file_system_disk: DeviceGrant::from_page(page, Kind::VIRTUAL_IO_BLOCK, 1),
            non_volatile_memory_express_disk,
            real_time_clock,
            seed_instruction: page.find(Kind::SEED_INSTRUCTION, 0).map(|r| r.value),
        })
    }
}

/// **A virtio device whose driver this process has built, as the kernel granted it.** Its DMA run
/// starts with the rings page either way.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct, replacing
/// `FileSystemDisk` (lane/file-service-disk-direct) once the display and the keyboard took it too.
#[derive(Clone, Copy)]
pub(super) enum DeviceGrant {
    /// A `VirtualIo` transport, an interrupt and the run, whose physical base is in its first page.
    Mediated([u64; 3]),
    /// The function's registers themselves, which whoever builds its driver resets it through.
    Direct(DirectGrant),
}

/// **A device granted direct**: the slots of what the kernel carved out for its driver.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct, replacing
/// `DirectDisk` (lane/file-service-disk-direct) once the display and the keyboard took it too.
#[derive(Clone, Copy)]
pub(super) struct DirectGrant {
    /// Its interrupt.
    pub(super) interrupt: u64,
    /// The `DeviceFrame` run over its register window.
    pub(super) registers: u64,
    /// How many pages that run spans.
    pub(super) register_pages: u32,
    /// Its DMA run.
    pub(super) run: u64,
    /// How many pages that run spans.
    pub(super) run_pages: u32,
    /// Its device handoff record.
    pub(super) record: u64,
}

impl DirectGrant {
    /// Take the device back and leave it quiet, through `own_space`, this process's own address
    /// space: the refusal when it could not be, and then nothing may be built on it
    /// (`process_builder::device_reset`).
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    pub(super) fn reset(
        &self,
        own_space: u64,
    ) -> Result<(), process_builder::device_reset::ResetRefused> {
        process_builder::device_reset::reset(&process_builder::device_reset::DirectDevice {
            own_space,
            interrupt: self.interrupt,
            registers: self.registers,
            register_pages: self.register_pages,
            direct_memory_access: self.run,
            record: self.record,
        })
    }

    /// What a driver granted this maps, as [`ChildEndowment::maps`] lists it.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    pub(super) fn maps(&self) -> [(u64, u64, u64); 3] {
        use moho_abi::address_space::{MAP_READ_ONLY, MAP_READ_WRITE};
        [
            (
                DIRECT_REGISTERS_VIRTUAL_ADDRESS,
                self.registers,
                MAP_READ_WRITE,
            ),
            (DIRECT_DATA_PLANE_VIRTUAL_ADDRESS, self.run, MAP_READ_WRITE),
            (DIRECT_HAND_OFF_VIRTUAL_ADDRESS, self.record, MAP_READ_ONLY),
        ]
    }

    /// The same three, as its startup page lists them.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    pub(super) fn windows(&self) -> [startup_page_contract::Window; 3] {
        use driver_process_contract::virtual_io::{
            DATA_PLANE_KIND, DEVICE_HAND_OFF_KIND, REGISTER_KIND,
        };
        [
            (
                REGISTER_KIND,
                DIRECT_REGISTERS_VIRTUAL_ADDRESS,
                self.register_pages,
            ),
            (
                DATA_PLANE_KIND,
                DIRECT_DATA_PLANE_VIRTUAL_ADDRESS,
                self.run_pages,
            ),
            (DEVICE_HAND_OFF_KIND, DIRECT_HAND_OFF_VIRTUAL_ADDRESS, 1),
        ]
        .map(
            |(kind, virtual_address, pages)| startup_page_contract::Window {
                kind,
                virtual_address,
                pages,
            },
        )
    }
}

impl DeviceGrant {
    /// Its DMA run.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
    pub(super) fn run(self) -> u64 {
        match self {
            Self::Mediated([_, _, run]) => run,
            Self::Direct(device) => device.run,
        }
    }

    /// Whether the kernel granted it direct.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/graphical-session-direct.
    pub(super) fn is_direct(self) -> bool {
        matches!(self, Self::Direct(_))
    }

    /// Delete every capability it names. The tree's spawner revokes a direct disk's registers
    /// before its first build, so that slot may already be empty; nothing may be retyped between
    /// the tree's start and this call, or the delete could take the newcomer.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
    pub(super) fn drop(self) {
        match self {
            Self::Mediated(trio) => drop_capabilities(&trio),
            Self::Direct(device) => {
                drop_capabilities(&[
                    device.interrupt,
                    device.registers,
                    device.run,
                    device.record,
                ]);
            }
        }
    }

    fn from_page(page: &Page<'_>, kind: Kind, instance: u32) -> Option<Self> {
        let device = page.find(kind, instance)?;
        let interrupt = device.slot(Role::Interrupt)?;
        let run = device.reference(Role::DirectMemoryAccess)?;
        let value = boot_information_contract::hand_off_value(kind, instance);
        let hand_off = page
            .records()
            .find(|r| r.kind == Kind::DEVICE_HAND_OFF && r.value == value);
        let Some(hand_off) = hand_off else {
            return Some(Self::Mediated([
                device.slot(Role::Registers)?,
                interrupt,
                device.slot(Role::DirectMemoryAccess)?,
            ]));
        };
        let registers = hand_off.reference(Role::Registers)?;
        Some(Self::Direct(DirectGrant {
            interrupt,
            registers: hand_off.slot(Role::Registers)?,
            register_pages: registers.pages,
            run: device.slot(Role::DirectMemoryAccess)?,
            run_pages: run.pages,
            record: hand_off.slot(Role::DirectMemoryAccess)?,
        }))
    }
}

/// **The boot's whole endowment**: the fixed slots [`boot`](crate::boot) was handed and the devices
/// it read off the page. Every step takes this; it reads as a [`BootEndowment`] for the fixed slots.
pub(super) struct Endowed {
    pub(super) grants: BootEndowment,
    pub(super) devices: Devices,
    /// Bit *n* set when slot *n* held a capability as the boot began, before this process
    /// retyped anything. Ask [`granted`](Self::granted), never `is_granted`, whether the kernel
    /// granted a fixed slot: a fixed slot the kernel left empty is a free slot like any other, and
    /// a later retype lands in it.
    granted: u64,
}

impl Endowed {
    /// Take the endowment as it stands. Called before this process retypes anything, so every
    /// occupied slot is one the kernel filled.
    pub(super) fn probe(grants: BootEndowment, devices: Devices) -> Self {
        let granted = (0..u64::BITS as u64)
            .filter(|&slot| is_granted(slot))
            .fold(0, |mask, slot| mask | 1 << slot);
        Self {
            grants,
            devices,
            granted,
        }
    }

    /// This endowment with the file service's endpoint replaced by the one the tree serves.
    pub(super) fn with_file_endpoint(&self, fs_ep: u64) -> Self {
        Self {
            grants: BootEndowment {
                fs_ep,
                ..self.grants
            },
            ..*self
        }
    }

    /// Whether the kernel granted `slot`, as the boot began. Deleting it since does not change
    /// the answer.
    pub(super) fn granted(&self, slot: u64) -> bool {
        slot < u64::BITS as u64 && self.granted & 1 << slot != 0
    }
}

impl core::ops::Deref for Endowed {
    type Target = BootEndowment;

    fn deref(&self) -> &BootEndowment {
        &self.grants
    }
}
