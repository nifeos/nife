//! The JH7110 Ethernet port's two processes and what the kernel tells each: the control process's
//! windows, spawn words ([`control_spawn_words`]) and report ([`ControlRecord`]), and the data plane's
//! windows and spawn words ([`Handoff`]). The kernel maps every window and lists it on the
//! startup page. See `nifeos/record:notes/designware-ethernet.md`.
//!
//! Name: provisional, minted 2026-10-25 (UTC) by lane crates-stand-alone-cuts, after the crate it
//! serves.

/// The driver crate itself, so the kernel names the tree's types without depending on it.
pub use ::designware_ethernet_quality_of_service as device;
use designware_ethernet_quality_of_service::bring_up::{Account, AddressSource, Inputs};
use designware_ethernet_quality_of_service::cache_coherence::{Observation, Payload, Verdict};
use designware_ethernet_quality_of_service::motorcomm_physical_layer_device::{
    PadDriveStrength, Settings, SettingsSource,
};
use designware_ethernet_quality_of_service::network_interface_controller::{
    BusConfiguration, StationMacAddress,
};
use designware_ethernet_quality_of_service::{
    bring_up, management_data_io as mdio, network_interface_controller as controller,
};
use ethernet_link_state::{Duplex, MegabitsPerSecond, Up};
use moho_abi::layout::{PAGE_BYTES, PAIR_PAGES};
use startup_page_contract::WindowKind;

/// The DMA region, `designware_ethernet_quality_of_service::layout::DIRECT_MEMORY_ACCESS_REGION_PAGES` pages, normal memory. The same address as
/// the virtio and `e1000e` servers' DMA windows; a `net_stack` drives one NIC, never two.
/// The spawner maps it here and lists it on the startup page, where the server reads it.
///
/// Name: provisional, minted 2026-10-25 (UTC) by lane crates-stand-alone-cuts. It was the
/// driver crate's `DATA_PLANE_VA`, renamed to spell out the address as `nifeos/record:design/naming.md` asks.
pub const DATA_PLANE_VIRTUAL_ADDRESS: u64 = PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0090_0000,
    ))
    .start()
    .get();
/// The controller's DMA (direct memory access) register page
/// (`designware_ethernet_quality_of_service::registers::DIRECT_MEMORY_ACCESS_REGISTER_PAGE_OFFSET_BYTES`),
/// device memory.
/// The spawner maps it here and lists it on the startup page, where the server reads it.
///
/// Name: provisional. Ruled 2026-10-26 (UTC): `dma` spelled out as `direct_memory_access`; this
/// lane added `REGISTER` to match the crate's `DIRECT_MEMORY_ACCESS_REGISTER_PAGE_OFFSET_BYTES`, replacing
/// `DIRECT_MEMORY_ACCESS_PAGE_VIRTUAL_ADDRESS`.
#[doc(alias = "dma_page")]
pub const DIRECT_MEMORY_ACCESS_REGISTER_PAGE_VIRTUAL_ADDRESS: u64 = PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_009c_0000,
    ))
    .start()
    .get();

/// [`DATA_PLANE_VIRTUAL_ADDRESS`]'s entry on the startup page.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/startup-page-spawners.
pub const DATA_PLANE_KIND: WindowKind = WindowKind(6);
/// [`DIRECT_MEMORY_ACCESS_REGISTER_PAGE_VIRTUAL_ADDRESS`]'s entry on the startup page.
///
/// Name: provisional, minted 2026-11-10 (UTC) by lane/startup-page-spawners.
pub const DIRECT_MEMORY_ACCESS_REGISTER_PAGE_KIND: WindowKind = WindowKind(7);

/// Where the control process finds the controller's first two register pages, device-typed: the
/// MAC's page and the DMA page (`designware_ethernet_quality_of_service::registers` puts every register it drives
/// below `0x2000`).
///
/// Name: provisional.
pub const CONTROL_REGISTER_VIRTUAL_ADDRESS: u64 = PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0098_0000,
    ))
    .start()
    .get();
/// How many pages [`CONTROL_REGISTER_VIRTUAL_ADDRESS`] maps.
///
/// Name: provisional.
pub const CONTROL_REGISTER_PAGES: u64 = 2;
/// Where the control process finds the syscon page that holds its port's interface select,
/// device-typed: the always-on syscon's for `gmac0`, the system syscon's for `gmac1`. The kernel
/// maps the one the port's select lives in, and the spawn words say which port it is. The name
/// says the first and not the second; a rename waits for the names round.
///
/// Name: provisional.
pub const ALWAYS_ON_SYSTEM_CONTROLLER_VIRTUAL_ADDRESS: u64 = PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_009a_0000,
    ))
    .start()
    .get();

const _: () = assert!(
    DATA_PLANE_VIRTUAL_ADDRESS
        + designware_ethernet_quality_of_service::layout::DIRECT_MEMORY_ACCESS_REGION_PAGES
            * PAGE_BYTES
        <= CONTROL_REGISTER_VIRTUAL_ADDRESS
);
const _: () = assert!(
    CONTROL_REGISTER_VIRTUAL_ADDRESS + CONTROL_REGISTER_PAGES * PAGE_BYTES
        <= ALWAYS_ON_SYSTEM_CONTROLLER_VIRTUAL_ADDRESS
);

/// [`CONTROL_REGISTER_VIRTUAL_ADDRESS`]'s entry on the startup page.
///
/// Name: provisional.
pub const CONTROL_REGISTER_KIND: WindowKind = WindowKind(24);
/// [`ALWAYS_ON_SYSTEM_CONTROLLER_VIRTUAL_ADDRESS`]'s entry on the startup page.
///
/// Name: provisional.
pub const ALWAYS_ON_SYSTEM_CONTROLLER_KIND: WindowKind = WindowKind(25);

/// The control process's slot for the endpoint it sends its [`ControlRecord`]s on.
///
/// Name: provisional.
pub const CONTROL_REPORT_SLOT: u64 = 0;

/// `arg2`'s bit saying the tree names a station in its low 48 bits.
const TREE_NAMES_STATION: u64 = 1 << 48;
/// `arg1`'s bit that says which port the control process brings up: clear for `gmac0`, set for
/// `gmac1`. It lies between the MDIO address (bits 0 to 4) and the page, in bits the region's
/// page alignment leaves free.
const PORT_BIT: u64 = 1 << 5;
/// How many ports the spawn words can name.
///
/// Name: provisional, minted 2026-12-09 (UTC) by lane 940-radon-second-ethernet-port. calef has
/// not named it.
pub const CONTROL_PORTS: u8 = 2;

/// **What the kernel hands the control process at spawn**, in its three argument words: the
/// settings word, the region base with the PHY's MDIO address in its low bits, and the tree's
/// station address. `port` is 0 for `gmac0` and 1 for `gmac1`. `None` when the settings do not fit
/// their word (a value wider than its field there, or a variant the word has no code for) or the
/// port is not one of [`CONTROL_PORTS`].
///
/// Name: provisional.
pub fn control_spawn_words(
    region_physical_address: u64,
    inputs: &Inputs,
    port: u8,
) -> Option<[u64; 3]> {
    if port >= CONTROL_PORTS {
        return None;
    }
    let station = match inputs.station_mac_address {
        Some(a) => station_word(a.octets()) | TREE_NAMES_STATION,
        None => 0,
    };
    Some([
        settings_word(inputs.physical_layer_device)?,
        region_physical_address
            | u64::from(inputs.physical_layer_device_bus_address & 0x1f)
            | if port == 1 { PORT_BIT } else { 0 },
        station,
    ])
}

/// The inverse of [`control_spawn_words`], refusing settings no word carries, a zero base and any
/// bit no field owns, and returns the port as the third element. The words carry no bus configuration: it is the board's, the same for every
/// spawn, so the control process passes the one its board's discovery module holds.
///
/// Name: provisional.
pub fn control_inputs(
    words: [u64; 3],
    bus_configuration: BusConfiguration,
) -> Option<(u64, Inputs, u8)> {
    let [settings, base, station] = words;
    let physical_layer_device = settings_from_word(settings)?;
    let region_physical_address = base & !(PAGE_BYTES - 1);
    if region_physical_address == 0 || base & (PAGE_BYTES - 1) > (PORT_BIT | 0x1f) {
        return None;
    }
    let tree_station = match station {
        0 => None,
        s if s & !(TREE_NAMES_STATION | ((1 << 48) - 1)) == 0 && s & TREE_NAMES_STATION != 0 => {
            Some(StationMacAddress::new(station_from_word(s)).ok()?)
        }
        _ => return None,
    };
    let mut inputs = Inputs::new(
        bus_configuration,
        (base & 0x1f) as u8,
        physical_layer_device,
    );
    inputs.station_mac_address = tree_station;
    Some((
        region_physical_address,
        inputs,
        u8::from(base & PORT_BIT != 0),
    ))
}

/// **The control process's report, one message at a time.** It sends [`ACCOUNT_RECORDS`] parts
/// of its account in order, then [`ControlRecord::Done`], and exits.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlRecord {
    /// Part `index` of the packed account: words `2 * index` and `2 * index + 1` of
    /// [`ControlReport::to_words`].
    Part {
        /// Which part.
        index: u8,
        /// Its two words.
        words: [u64; 2],
    },
    /// The outcome: the port is programmed, and started when it has a link; or it was refused.
    Done(Result<bool, BringUpRefusal>),
}

/// **Why the control process refused the port**, as its record carries it: the driver crate's
/// `bring_up::Error` flattened, and one for an error this contract does not know. The driver's
/// variants with fields are `#[non_exhaustive]`, so only that crate can build them and the kernel
/// cannot decode a record into its error.
///
/// Name: provisional (lane pin-designware-ethernet-pre-3, 2026-12-03 UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BringUpRefusal {
    /// The controller's version register read as nothing.
    Silent {
        /// What the version register read.
        version: u32,
    },
    /// The station address is in neither the tree nor the controller's registers.
    NoStationMacAddress,
    /// A management data input/output (MDIO) command did not complete.
    ManagementDataIoTimeout {
        /// The physical layer device's MDIO address.
        physical_layer_device_bus_address: u8,
        /// The register it named.
        register: u8,
    },
    /// The physical layer device is not the one the board settings are for.
    UnknownPhysicalLayerDevice {
        /// What it answered.
        id: u32,
    },
    /// The controller's software reset did not complete.
    ResetTimeout,
    /// The DMA region is not somewhere the controller can address.
    RegionOutOfReach {
        /// The controller's address width.
        direct_memory_access_physical_address_bits: u8,
    },
    /// The transmit queue did not finish flushing.
    FlushTimeout,
    /// The coherence probe found device DMA not coherent with the caches, or was inconclusive and
    /// the inputs do not accept that. A verdict this contract does not know makes the record
    /// unreadable.
    NotCoherent {
        /// The probe's verdict.
        verdict: Verdict,
    },
    /// A refusal a later driver crate adds, which this contract has no code for.
    Unrecognized,
}

impl From<bring_up::Error> for BringUpRefusal {
    fn from(error: bring_up::Error) -> BringUpRefusal {
        match error {
            bring_up::Error::Silent { version, .. } => BringUpRefusal::Silent { version },
            bring_up::Error::NoStationAddress => BringUpRefusal::NoStationMacAddress,
            bring_up::Error::ManagementDataIo(mdio::Error::Timeout {
                physical_layer_device_bus_address,
                register,
                ..
            }) => BringUpRefusal::ManagementDataIoTimeout {
                physical_layer_device_bus_address,
                register,
            },
            bring_up::Error::UnknownPhysicalLayerDevice { id, .. } => {
                BringUpRefusal::UnknownPhysicalLayerDevice { id }
            }
            bring_up::Error::Controller(controller::Error::ResetTimeout) => {
                BringUpRefusal::ResetTimeout
            }
            bring_up::Error::Controller(controller::Error::RegionOutOfReach {
                direct_memory_access_physical_address_bits,
                ..
            }) => BringUpRefusal::RegionOutOfReach {
                direct_memory_access_physical_address_bits,
            },
            bring_up::Error::Controller(controller::Error::FlushTimeout) => {
                BringUpRefusal::FlushTimeout
            }
            bring_up::Error::NotCoherent { verdict, .. } => BringUpRefusal::NotCoherent { verdict },
            _ => BringUpRefusal::Unrecognized,
        }
    }
}

/// The tag every record's first word carries in its low half.
const RECORD_TAG: u64 = 0xd3c0;
/// [`ControlRecord::Done`]'s index, past every part's.
const DONE_INDEX: u64 = 0xff;
/// How many words a packed [`ControlReport`] is.
const ACCOUNT_WORDS: usize = 10;
/// How many [`ControlRecord::Part`]s carry a [`ControlReport`].
///
/// Name: provisional.
pub const ACCOUNT_RECORDS: usize = ACCOUNT_WORDS / 2;

impl ControlRecord {
    /// The three words the control process sends.
    ///
    /// Name: provisional.
    pub fn pack(&self) -> [u64; 3] {
        match *self {
            ControlRecord::Part { index, words } => {
                [RECORD_TAG | u64::from(index) << 16, words[0], words[1]]
            }
            ControlRecord::Done(outcome) => {
                let (code, detail) = outcome_code(outcome);
                [RECORD_TAG | DONE_INDEX << 16, code, detail]
            }
        }
    }

    /// The inverse of [`ControlRecord::pack`]; `None` for a word no control process sends.
    ///
    /// Name: provisional.
    pub fn unpack(words: [u64; 3]) -> Option<ControlRecord> {
        if words[0] & 0xffff != RECORD_TAG || words[0] >> 24 != 0 {
            return None;
        }
        match (words[0] >> 16) & 0xff {
            DONE_INDEX => Some(ControlRecord::Done(outcome_from_code(words[1], words[2])?)),
            index if (index as usize) < ACCOUNT_RECORDS => Some(ControlRecord::Part {
                index: index as u8,
                words: [words[1], words[2]],
            }),
            _ => None,
        }
    }
}

/// **The control process's account of the bring-up**: the driver crate's [`Account`] and the
/// interface select's word, before and after.
///
/// Name: provisional.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ControlReport {
    /// What the bring-up saw.
    pub account: Account,
    /// The always-on system controller's interface-select word, before and after the select.
    #[doc(alias = "syscon")]
    pub system_controller: (u32, u32),
}

const fn verdict_code(v: Verdict) -> u64 {
    match v {
        Verdict::Coherent => 1,
        Verdict::DeviceCannotSeeCpuWrites => 2,
        Verdict::CpuCannotSeeDeviceWrites => 3,
        Verdict::ReceivedPayloadStale => 4,
        Verdict::TransmittedPayloadStale => 5,
        Verdict::BusError => 6,
        Verdict::Inconclusive => 7,
        // A verdict a later driver crate adds: a code `verdict_from_code` refuses, so the kernel
        // reads a report it cannot decode rather than a wrong one.
        _ => 0,
    }
}

const fn verdict_from_code(c: u64) -> Option<Verdict> {
    Some(match c {
        1 => Verdict::Coherent,
        2 => Verdict::DeviceCannotSeeCpuWrites,
        3 => Verdict::CpuCannotSeeDeviceWrites,
        4 => Verdict::ReceivedPayloadStale,
        5 => Verdict::TransmittedPayloadStale,
        6 => Verdict::BusError,
        7 => Verdict::Inconclusive,
        _ => return None,
    })
}

const fn source_code(s: SettingsSource) -> u64 {
    match s {
        SettingsSource::VendorTree => 0,
        SettingsSource::MainlineTree => 1,
        SettingsSource::Fallback => 2,
        // As in `verdict_code`: a code `source_from_code` refuses.
        _ => 0xff,
    }
}

const fn source_from_code(c: u64) -> Option<SettingsSource> {
    Some(match c {
        0 => SettingsSource::VendorTree,
        1 => SettingsSource::MainlineTree,
        2 => SettingsSource::Fallback,
        _ => return None,
    })
}

const fn speed_from_code(c: u64) -> Option<MegabitsPerSecond> {
    Some(MegabitsPerSecond::new(match c {
        0 => 10,
        1 => 100,
        2 => 1000,
        _ => return None,
    }))
}

const fn station_word(a: [u8; 6]) -> u64 {
    u64::from_le_bytes([a[0], a[1], a[2], a[3], a[4], a[5], 0, 0])
}

const fn station_from_word(w: u64) -> [u8; 6] {
    let b = w.to_le_bytes();
    [b[0], b[1], b[2], b[3], b[4], b[5]]
}

/// **The physical layer device's settings as one spawn word**: bits 3:0 the receive delay, 4 the
/// fixed delay, 8:5 the transmit delay, 11:9 the three clock inversions (10, 100 and 1000 Mbit/s
/// from bit 9), 13:12 the source (0 vendor, 1 mainline, 2 fallback), then the receive clock drive
/// at bit 14 and the receive data drive at bit 39, each a tag bit (0 a code, 1 microamps) and 24
/// bits of value above it. `None` when a select is past its field, a drive past 24 bits, or a
/// variant this word has no code for.
///
/// The layout carries no version, so nothing stores the word: the kernel builds it and the control
/// process it spawns reads it, both from this one function pair. The driver crate keeps its own
/// copy crate-private for that reason (`partsfoundry/designware_ethernet_quality_of_service`'s
/// `Settings::to_word`).
const fn settings_word(s: Settings) -> Option<u64> {
    const fn drive(d: PadDriveStrength) -> Option<u64> {
        match d {
            PadDriveStrength::Code(c) => Some((c as u64) << 1),
            PadDriveStrength::Microamps(u) if u < 1 << 24 => Some((u as u64) << 1 | 1),
            _ => None,
        }
    }
    if s.receive_delay > 0xf || s.transmit_delay > 0xf {
        return None;
    }
    let (Some(clock), Some(data)) = (drive(s.receive_clock_drive), drive(s.receive_data_drive))
    else {
        return None;
    };
    let [ten, hundred, thousand] = s.transmit_clock_inverted;
    let source = match s.source {
        SettingsSource::VendorTree => 0,
        SettingsSource::MainlineTree => 1,
        SettingsSource::Fallback => 2,
        _ => return None,
    };
    Some(
        s.receive_delay as u64
            | (s.receive_fixed_delay as u64) << 4
            | (s.transmit_delay as u64) << 5
            | (ten as u64) << 9
            | (hundred as u64) << 10
            | (thousand as u64) << 11
            | source << 12
            | clock << 14
            | data << 39,
    )
}

/// [`settings_word`]'s inverse. `None` for a source past the three or a drive code past 8 bits.
const fn settings_from_word(word: u64) -> Option<Settings> {
    const fn drive(bits: u64) -> PadDriveStrength {
        let value = (bits >> 1) & 0xff_ffff;
        if bits & 1 == 0 {
            PadDriveStrength::Code(value as u8)
        } else {
            PadDriveStrength::Microamps(value as u32)
        }
    }
    let source = match (word >> 12) & 0x3 {
        0 => SettingsSource::VendorTree,
        1 => SettingsSource::MainlineTree,
        2 => SettingsSource::Fallback,
        _ => return None,
    };
    let clock = (word >> 14) & 0x1ff_ffff;
    if clock & 1 == 0 && clock >> 1 > 0xff {
        return None;
    }
    let data = (word >> 39) & 0x1ff_ffff;
    if data & 1 == 0 && data >> 1 > 0xff {
        return None;
    }
    Some(Settings::new(
        (word & 0xf) as u8,
        word >> 4 & 1 != 0,
        (word >> 5 & 0xf) as u8,
        drive(clock),
        drive(data),
        [word >> 9 & 1 != 0, word >> 10 & 1 != 0, word >> 11 & 1 != 0],
        source,
    ))
}

/// [`BringUpRefusal::Unrecognized`]'s code, past every other.
const UNRECOGNIZED_CODE: u64 = u64::MAX;

/// An outcome's two words: a code, then what it carries.
fn outcome_code(outcome: Result<bool, BringUpRefusal>) -> (u64, u64) {
    match outcome {
        Ok(linked) => (0, u64::from(linked)),
        Err(BringUpRefusal::Silent { version }) => (1, u64::from(version)),
        Err(BringUpRefusal::NoStationMacAddress) => (2, 0),
        Err(BringUpRefusal::ManagementDataIoTimeout {
            physical_layer_device_bus_address,
            register,
        }) => (
            3,
            u64::from(physical_layer_device_bus_address) | u64::from(register) << 8,
        ),
        Err(BringUpRefusal::UnknownPhysicalLayerDevice { id }) => (4, u64::from(id)),
        Err(BringUpRefusal::ResetTimeout) => (5, 0),
        Err(BringUpRefusal::RegionOutOfReach {
            direct_memory_access_physical_address_bits,
        }) => (6, u64::from(direct_memory_access_physical_address_bits)),
        Err(BringUpRefusal::FlushTimeout) => (7, 0),
        Err(BringUpRefusal::NotCoherent { verdict }) => (8, verdict_code(verdict)),
        Err(BringUpRefusal::Unrecognized) => (UNRECOGNIZED_CODE, 0),
    }
}

fn outcome_from_code(code: u64, detail: u64) -> Option<Result<bool, BringUpRefusal>> {
    // The detail word, refused when it has bits past `bits`; a refusal that carries nothing
    // refuses any nonzero detail.
    let narrow = |bits: u32| (detail.checked_shr(bits).unwrap_or(0) == 0).then_some(detail);
    Some(match code {
        0 => Ok(narrow(1)? == 1),
        1 => Err(BringUpRefusal::Silent {
            version: narrow(32)? as u32,
        }),
        2 => narrow(0).map(|_| Err(BringUpRefusal::NoStationMacAddress))?,
        3 => {
            let d = narrow(16)?;
            Err(BringUpRefusal::ManagementDataIoTimeout {
                physical_layer_device_bus_address: d as u8,
                register: (d >> 8) as u8,
            })
        }
        4 => Err(BringUpRefusal::UnknownPhysicalLayerDevice {
            id: narrow(32)? as u32,
        }),
        5 => narrow(0).map(|_| Err(BringUpRefusal::ResetTimeout))?,
        6 => Err(BringUpRefusal::RegionOutOfReach {
            direct_memory_access_physical_address_bits: narrow(8)? as u8,
        }),
        7 => narrow(0).map(|_| Err(BringUpRefusal::FlushTimeout))?,
        8 => Err(BringUpRefusal::NotCoherent {
            verdict: verdict_from_code(detail)?,
        }),
        UNRECOGNIZED_CODE => narrow(0).map(|_| Err(BringUpRefusal::Unrecognized))?,
        _ => return None,
    })
}

// Word layout of a packed report. Presence bits sit in word 0 above the version and the width.
const HAS_PHYSICAL_LAYER_DEVICE: u64 = 1 << 40;
const HAS_STATION: u64 = 1 << 41;
const HAS_COHERENCE: u64 = 1 << 42;
const HAS_LINK: u64 = 1 << 43;

impl ControlReport {
    /// **The report as [`ACCOUNT_RECORDS`] pairs of words**: the version, address width and
    /// presence bits; the PHY; the station address; both resets; the probe's two words; the link;
    /// and the syscon word's two values.
    ///
    /// Name: provisional.
    pub fn to_words(&self) -> [u64; ACCOUNT_WORDS] {
        let a = &self.account;
        let mut w = [0u64; ACCOUNT_WORDS];
        w[0] = u64::from(a.version) | u64::from(a.direct_memory_access_physical_address_bits) << 32;
        w[1] = u64::from(a.physical_layer_device_id);
        if let Some((millivolts, source)) = a.physical_layer_device {
            w[0] |= HAS_PHYSICAL_LAYER_DEVICE;
            w[1] |= u64::from(millivolts & 0xff_ffff) << 32 | source_code(source) << 56;
        }
        if let Some((station, source)) = a.station_mac_address {
            w[0] |= HAS_STATION;
            w[2] = station_word(station.octets())
                | u64::from(source == AddressSource::Registers) << 48;
        }
        w[3] = a.resets_microseconds[0];
        w[4] = a.resets_microseconds[1];
        if let Some((verdict, o)) = a.coherence {
            w[0] |= HAS_COHERENCE;
            let payload = match o.payload {
                Payload::Matches => 0,
                Payload::Poison => 1,
                Payload::Other => 2,
                // As in `verdict_code`: a code `from_words` refuses.
                _ => 0xff,
            };
            w[5] = verdict_code(verdict) | payload << 8 | u64::from(o.status) << 32;
            w[6] = u64::from(o.receive_descriptor_word_3)
                | u64::from(o.transmit_descriptor_word_3) << 32;
        }
        if let Some(l) = a.link {
            w[0] |= HAS_LINK;
            let speed = match l.speed().map(MegabitsPerSecond::get) {
                Some(10) => 0,
                Some(100) => 1,
                Some(1000) => 2,
                // As in `verdict_code`: a code `speed_from_code` refuses. The driver reports an
                // up link with a known speed and duplex, so only a forged account reaches this.
                _ => 0xff,
            };
            let full_duplex = l.duplex() == Some(Duplex::Full);
            w[7] = speed | u64::from(full_duplex) << 8;
        }
        w[8] = a.link_wait_milliseconds;
        w[9] = u64::from(self.system_controller.0) | u64::from(self.system_controller.1) << 32;
        w
    }

    /// The inverse of [`ControlReport::to_words`]; `None` for a code no field has.
    ///
    /// Name: provisional.
    pub fn from_words(w: &[u64; ACCOUNT_WORDS]) -> Option<ControlReport> {
        let mut a = Account::default();
        a.version = w[0] as u32;
        a.direct_memory_access_physical_address_bits = (w[0] >> 32) as u8;
        a.physical_layer_device_id = w[1] as u32;
        a.resets_microseconds = [w[3], w[4]];
        a.link_wait_milliseconds = w[8];
        if w[0] & HAS_PHYSICAL_LAYER_DEVICE != 0 {
            a.physical_layer_device = Some((
                ((w[1] >> 32) & 0xff_ffff) as u32,
                source_from_code(w[1] >> 56)?,
            ));
        }
        if w[0] & HAS_STATION != 0 {
            let source = match w[2] >> 48 {
                0 => AddressSource::Tree,
                1 => AddressSource::Registers,
                _ => return None,
            };
            let station = StationMacAddress::new(station_from_word(w[2])).ok()?;
            a.station_mac_address = Some((station, source));
        }
        if w[0] & HAS_COHERENCE != 0 {
            let payload = match (w[5] >> 8) & 0xff {
                0 => Payload::Matches,
                1 => Payload::Poison,
                2 => Payload::Other,
                _ => return None,
            };
            a.coherence = Some((
                verdict_from_code(w[5] & 0xff)?,
                Observation::new(
                    w[6] as u32,
                    (w[6] >> 32) as u32,
                    (w[5] >> 32) as u32,
                    payload,
                ),
            ));
        }
        if w[0] & HAS_LINK != 0 {
            let duplex = if (w[7] >> 8) & 1 != 0 {
                Duplex::Full
            } else {
                Duplex::Half
            };
            a.link = Some(Up::new(Some(speed_from_code(w[7] & 0xff)?), Some(duplex)));
        }
        Some(ControlReport {
            account: a,
            system_controller: (w[9] as u32, (w[9] >> 32) as u32),
        })
    }
}

/// The role word's low half when `arg0` is this server's handoff. Disjoint from `net_stack`'s
/// existing roles: 0 is the virtio server, small integers are socket clients, `0xe1e0` is
/// `e1000e`'s.
///
/// Name: provisional. No ruling covers it.
pub const ROLE_TAG: u64 = 0xd3e0;

/// **What the kernel hands `net_stack` at spawn**, in two of its three argument words.
///
/// Name: provisional. No ruling covers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handoff {
    /// The station address the kernel programmed. The process cannot read or change it: the
    /// MAC's page is not mapped.
    #[doc(alias = "mac_address")]
    pub station_address: [u8; 6],
    /// The DMA region's physical base. Descriptors speak physical addresses (there is no IOMMU
    /// on the JH7110), so the process cannot compute them from its virtual window.
    pub data_plane_physical_address: u64,
}

impl Handoff {
    /// `[arg0, arg1]`: the tag and the MAC address in the role word, the base in the second.
    ///
    /// Name: provisional. No ruling covers it.
    pub fn pack(&self) -> [u64; 2] {
        let mut station_address = [0u8; 8];
        station_address[..6].copy_from_slice(&self.station_address);
        [
            ROLE_TAG | u64::from_le_bytes(station_address) << 16,
            self.data_plane_physical_address,
        ]
    }

    /// The inverse of [`Handoff::pack`], refusing a role word without the tag, a base that is
    /// zero or not page aligned, and a MAC address no station can own.
    ///
    /// # Examples
    ///
    /// ```
    /// use driver_process_contract::designware_ethernet::Handoff;
    ///
    /// let h = Handoff {
    ///     station_address: [0x6c, 0xcf, 0x39, 0x00, 0x47, 0x2c],
    ///     data_plane_physical_address: 0x4012_3000,
    /// };
    /// let [role, phys] = h.pack();
    /// assert_eq!(Handoff::unpack(role, phys), Some(h));
    /// assert_eq!(Handoff::unpack(0, phys), None);
    /// assert_eq!(Handoff::unpack(role, phys + 8), None);
    /// ```
    ///
    /// Name: provisional. No ruling covers it.
    pub fn unpack(arg0: u64, arg1: u64) -> Option<Handoff> {
        if arg0 & 0xffff != ROLE_TAG || arg1 == 0 || !arg1.is_multiple_of(PAGE_BYTES) {
            return None;
        }
        let b = (arg0 >> 16).to_le_bytes();
        let station_address = [b[0], b[1], b[2], b[3], b[4], b[5]];
        if station_address == [0; 6] || station_address[0] & 1 != 0 {
            return None;
        }
        Some(Handoff {
            station_address,
            data_plane_physical_address: arg1,
        })
    }

    /// Is `arg0` this server's role word at all? `net_stack` dispatches on this.
    ///
    /// Name: provisional. No ruling covers it.
    pub fn is_role(arg0: u64) -> bool {
        arg0 & 0xffff == ROLE_TAG
    }
}

#[cfg(test)]
mod tests {

    use memory_address_kinds::VirtualDeviceAddress;

    use super::*;

    /// An account with the fields `fill` sets. `Account` is `#[non_exhaustive]`, so only its
    /// default can be built outside the driver crate and then filled.
    fn account(fill: impl FnOnce(&mut Account)) -> Account {
        let mut a = Account::default();
        fill(&mut a);
        a
    }

    /// A bus configuration the words never carry, so the round trips below pass it back in.
    /// The region's physical base the spawn-word tests carry.
    const REGION: u64 = 0x4012_3000;
    const BUS: BusConfiguration = {
        let mut c = BusConfiguration::new(16, 16);
        c.fixed_burst = true;
        c.threshold_mode = true;
        c.bus_burst_beats_permitted = 0xf0;
        c.read_outstanding = 0xf;
        c.write_outstanding = 0xf;
        c
    };

    fn station(octets: [u8; 6]) -> StationMacAddress {
        StationMacAddress::new(octets).expect("a unicast station address")
    }

    fn inputs(station: Option<StationMacAddress>) -> Inputs {
        let mut i = Inputs::new(
            BUS,
            0,
            Settings::new(
                0xa,
                false,
                0xa,
                PadDriveStrength::Code(6),
                PadDriveStrength::Code(3),
                [true, true, true],
                SettingsSource::Fallback,
            ),
        );
        i.station_mac_address = station;
        i
    }

    /// The settings word is nife's own now (the driver crate keeps its copy private), so its
    /// microamp drives, its widest values and its refusals are checked here, not only the one
    /// fallback `inputs` carries.
    #[test]
    fn the_settings_word_round_trips_microamps_and_refuses_what_it_cannot_carry() {
        let widest = Settings::new(
            0xf,
            true,
            0xf,
            PadDriveStrength::Microamps((1 << 24) - 1),
            PadDriveStrength::Code(0xff),
            [false, true, false],
            SettingsSource::MainlineTree,
        );
        let word = settings_word(widest).expect("fits");
        assert_eq!(settings_from_word(word), Some(widest));
        let mut too_wide = widest;
        too_wide.receive_clock_drive = PadDriveStrength::Microamps(1 << 24);
        assert_eq!(settings_word(too_wide), None);
        let mut too_late = widest;
        too_late.transmit_delay = 0x10;
        assert_eq!(settings_word(too_late), None);
        assert_eq!(settings_from_word(3 << 12), None, "a source past the three");
    }

    /// A vendor tree's settings round trip with a code drive at its widest on the clock, and each
    /// inversion bit reads back on its own.
    #[test]
    fn a_vendor_trees_settings_round_trip_with_the_widest_clock_code() {
        let vendor = Settings::new(
            0x3,
            false,
            0x5,
            PadDriveStrength::Code(0xff),
            PadDriveStrength::Microamps(0x1234),
            [true, false, true],
            SettingsSource::VendorTree,
        );
        let word = settings_word(vendor).expect("fits");
        assert_eq!(settings_from_word(word), Some(vendor));
    }

    /// A drive code past 8 bits is refused in either field, since the word has room for a
    /// microamp value there and a code must not read as one truncated.
    #[test]
    fn a_drive_code_past_eight_bits_is_refused_in_either_field() {
        let zero = Settings::new(
            0,
            false,
            0,
            PadDriveStrength::Code(0),
            PadDriveStrength::Code(0),
            [false; 3],
            SettingsSource::VendorTree,
        );
        let base = settings_word(zero).expect("fits");
        assert_eq!(
            settings_from_word(base | 0x100 << 1 << 14),
            None,
            "the clock"
        );
        assert_eq!(
            settings_from_word(base | 0x100 << 1 << 39),
            None,
            "the data"
        );
    }

    /// **The port rides in one bit of the base word**: `gmac1`'s words differ from `gmac0`'s in
    /// that bit alone, both come back as they went, and a port the words cannot name is refused
    /// when packing.
    #[test]
    fn the_control_spawn_words_carry_the_port() {
        let mut i = inputs(None);
        i.physical_layer_device_bus_address = 3;
        let zero = control_spawn_words(REGION, &i, 0).unwrap();
        let one = control_spawn_words(REGION, &i, 1).unwrap();
        assert_eq!([zero[0], zero[2]], [one[0], one[2]]);
        assert_eq!(zero[1] ^ one[1], 0x20);
        assert_eq!(control_inputs(zero, BUS), Some((REGION, i, 0)));
        assert_eq!(control_inputs(one, BUS), Some((REGION, i, 1)));
        assert_eq!(control_spawn_words(REGION, &i, CONTROL_PORTS), None);
    }

    /// The control process's spawn words survive their packing with and without a tree station,
    /// and a word with a bit no field owns is refused.
    #[test]
    fn the_control_spawn_words_round_trip_and_refuse_stray_bits() {
        for station in [None, Some(station([0x6c, 0xcf, 0x39, 0x00, 0x47, 0x2c]))] {
            let mut i = inputs(station);
            i.physical_layer_device_bus_address = 7;
            let [a0, a1, a2] =
                control_spawn_words(REGION, &i, 0).expect("these settings fit their word");
            assert_eq!(control_inputs([a0, a1, a2], BUS), Some((REGION, i, 0)));
            assert_eq!(control_inputs([a0, a1 | 0x40, a2], BUS), None);
            assert_eq!(control_inputs([a0, a1 & 0x1f, a2], BUS), None);
            assert_eq!(control_inputs([a0, a1, a2 | 1 << 50], BUS), None);
        }
        assert_eq!(
            control_inputs([0, 0x4000_0000, 1], BUS),
            None,
            "a station with no flag"
        );
        let usable = station_word([0x6c, 0xcf, 0x39, 0x00, 0x47, 0x2c]);
        assert_eq!(
            control_inputs([0, 0x4000_0000, usable], BUS),
            None,
            "a usable station with no flag"
        );
    }

    /// Every record survives its packing, every refusal keeps its detail, and a word no control
    /// process sends is refused.
    #[test]
    fn every_record_round_trips() {
        let refusals = [
            BringUpRefusal::Silent {
                version: 0xffff_ffff,
            },
            BringUpRefusal::NoStationMacAddress,
            BringUpRefusal::ManagementDataIoTimeout {
                physical_layer_device_bus_address: 3,
                register: 0x1e,
            },
            BringUpRefusal::UnknownPhysicalLayerDevice { id: 0x0102_0304 },
            BringUpRefusal::ResetTimeout,
            BringUpRefusal::RegionOutOfReach {
                direct_memory_access_physical_address_bits: 32,
            },
            BringUpRefusal::FlushTimeout,
            BringUpRefusal::NotCoherent {
                verdict: Verdict::DeviceCannotSeeCpuWrites,
            },
            BringUpRefusal::Unrecognized,
        ];
        let outcomes = [Ok(true), Ok(false)]
            .into_iter()
            .chain(refusals.into_iter().map(Err));
        for outcome in outcomes {
            let r = ControlRecord::Done(outcome);
            assert_eq!(ControlRecord::unpack(r.pack()), Some(r));
        }
        let part = ControlRecord::Part {
            index: 4,
            words: [u64::MAX, 1],
        };
        assert_eq!(ControlRecord::unpack(part.pack()), Some(part));
        let [w0, w1, w2] = part.pack();
        assert_eq!(
            ControlRecord::unpack([w0 + (1 << 16), w1, w2]),
            None,
            "past the last part"
        );
        assert_eq!(
            ControlRecord::unpack([w0 ^ 1, w1, w2]),
            None,
            "not a record"
        );
        let [d0, _, _] = ControlRecord::Done(Err(BringUpRefusal::NoStationMacAddress)).pack();
        assert_eq!(
            ControlRecord::unpack([d0, 2, 1]),
            None,
            "a detail nothing carries"
        );
    }

    /// The driver's refusals this crate can build map to their own, not to the one for a refusal
    /// it does not know.
    #[test]
    fn the_drivers_plain_refusals_keep_their_own_meaning() {
        for (error, refusal) in [
            (
                bring_up::Error::NoStationAddress,
                BringUpRefusal::NoStationMacAddress,
            ),
            (
                bring_up::Error::Controller(controller::Error::ResetTimeout),
                BringUpRefusal::ResetTimeout,
            ),
            (
                bring_up::Error::Controller(controller::Error::FlushTimeout),
                BringUpRefusal::FlushTimeout,
            ),
        ] {
            assert_eq!(BringUpRefusal::from(error), refusal);
        }
    }

    /// A port whose registers read as told and whose region holds nothing, enough to make the
    /// driver refuse at a chosen step.
    struct RefusedPort {
        version: u32,
        command_busy: bool,
        physical_layer_device_id: u32,
        region_physical_address: u64,
        command: u32,
        microseconds: u64,
    }

    struct EmptyRegion(u64);

    // SAFETY: no device reaches the region in a host test, and no method touches memory.
    unsafe impl device::DirectMemoryAccessRegion for EmptyRegion {
        fn direct_memory_access_bus_address(&self) -> VirtualDeviceAddress {
            VirtualDeviceAddress::new(self.0)
        }
        fn read_u64(&self, _: u64) -> u64 {
            0
        }
        fn write_u64(&mut self, _: u64, _: u64) {}
        fn read_bytes(&self, _: u64, out: &mut [u8]) {
            out.fill(0);
        }
        fn write_bytes(&mut self, _: u64, _: &[u8]) {}
    }

    impl device::Tails for EmptyRegion {
        fn set_receive_tail(&mut self, _: u32) {}
        fn set_transmit_tail(&mut self, _: u32) {}
        fn barrier(&mut self) {}
    }

    impl device::Hardware for RefusedPort {
        fn read(&mut self, offset: u32) -> u32 {
            match offset {
                // The version, then the management data input/output (MDIO) command and data.
                0x110 => self.version,
                0x200 => u32::from(self.command_busy),
                0x204 => match self.command >> 16 & 0x1f {
                    2 => self.physical_layer_device_id >> 16,
                    3 => self.physical_layer_device_id & 0xffff,
                    _ => 0,
                },
                _ => 0,
            }
        }
        fn write(&mut self, offset: u32, value: u32) {
            if offset == 0x200 {
                self.command = value;
            }
        }
        fn delay_microseconds(&mut self, microseconds: u64) {
            self.microseconds += microseconds;
        }
    }

    impl bring_up::Port for RefusedPort {
        type Region<'a> = EmptyRegion;
        type Tails<'a> = EmptyRegion;
        fn with_region<R>(&mut self, f: impl FnOnce(&mut EmptyRegion, &mut EmptyRegion) -> R) -> R {
            f(
                &mut EmptyRegion(self.region_physical_address),
                &mut EmptyRegion(0),
            )
        }
        fn now_microseconds(&mut self) -> u64 {
            self.microseconds
        }
    }

    /// The refusal the control process would report for `port`.
    fn refusal(mut port: RefusedPort) -> BringUpRefusal {
        let mut inputs = inputs(Some(station([0x6c, 0xcf, 0x39, 0x00, 0x47, 0x2c])));
        inputs.physical_layer_device_bus_address = 3;
        let error =
            bring_up::bring_up_with_motorcomm_yt8531(&mut port, &inputs, &mut Account::default())
                .expect_err("every port here is refused");
        BringUpRefusal::from(error)
    }

    /// The refusals with fields, which only the driver can build, come from its own bring-up over
    /// a port refused at each step, and keep what they carry.
    #[test]
    fn the_drivers_refusals_keep_what_they_carry() {
        let port = || RefusedPort {
            version: 0x52,
            command_busy: false,
            physical_layer_device_id: 0x4f51_e91b,
            region_physical_address: REGION,
            command: 0,
            microseconds: 0,
        };
        let mut silent = port();
        silent.version = u32::MAX;
        assert_eq!(
            refusal(silent),
            BringUpRefusal::Silent { version: u32::MAX }
        );
        let mut busy = port();
        busy.command_busy = true;
        assert_eq!(
            refusal(busy),
            BringUpRefusal::ManagementDataIoTimeout {
                physical_layer_device_bus_address: 3,
                register: 2,
            }
        );
        let mut other = port();
        other.physical_layer_device_id = 0x0102_0304;
        assert_eq!(
            refusal(other),
            BringUpRefusal::UnknownPhysicalLayerDevice { id: 0x0102_0304 }
        );
        let mut straddling = port();
        straddling.region_physical_address = 0xffff_f000;
        assert_eq!(
            refusal(straddling),
            BringUpRefusal::RegionOutOfReach {
                direct_memory_access_physical_address_bits: 32
            }
        );
        assert_eq!(
            refusal(port()),
            BringUpRefusal::NotCoherent {
                verdict: Verdict::TransmittedPayloadStale
            }
        );
    }

    /// A full report and an empty one survive their words, including every verdict.
    #[test]
    fn the_report_round_trips() {
        assert_eq!(
            ControlReport::from_words(&ControlReport::default().to_words()),
            Some(ControlReport::default())
        );
        for verdict in [
            Verdict::Coherent,
            Verdict::DeviceCannotSeeCpuWrites,
            Verdict::CpuCannotSeeDeviceWrites,
            Verdict::ReceivedPayloadStale,
            Verdict::TransmittedPayloadStale,
            Verdict::BusError,
            Verdict::Inconclusive,
        ] {
            let r = ControlReport {
                account: account(|a| {
                    a.version = 0x5251;
                    a.direct_memory_access_physical_address_bits = 40;
                    a.physical_layer_device_id = 0x4f51_e91b;
                    a.physical_layer_device = Some((1800, SettingsSource::MainlineTree));
                    a.station_mac_address = Some((
                        station([0x6c, 0xcf, 0x39, 0, 0x47, 0x2c]),
                        AddressSource::Registers,
                    ));
                    a.resets_microseconds = [12, 34];
                    a.coherence = Some((
                        verdict,
                        Observation::new(0x3400_0080, 0x3000_0080, 0x0000_0441, Payload::Poison),
                    ));
                    a.link = Some(up(100, true));
                    a.link_wait_milliseconds = 2900;
                }),
                system_controller: (0x0, 0x1),
            };
            assert_eq!(ControlReport::from_words(&r.to_words()), Some(r));
        }
    }

    /// Every code each field can carry survives the report's words, so a mapping that drops one of
    /// them, or a bit that is always set, shows. The stage before used one source, one speed, one
    /// payload and always a full duplex.
    fn up(megabits: u32, full_duplex: bool) -> Up {
        let duplex = if full_duplex {
            Duplex::Full
        } else {
            Duplex::Half
        };
        Up::new(Some(MegabitsPerSecond::new(megabits)), Some(duplex))
    }
    #[test]
    fn every_source_speed_payload_and_duplex_survives_the_report() {
        let mut combinations = 0;
        for source in [
            SettingsSource::VendorTree,
            SettingsSource::MainlineTree,
            SettingsSource::Fallback,
        ] {
            for speed in [10, 100, 1000] {
                for payload in [Payload::Matches, Payload::Poison, Payload::Other] {
                    for full_duplex in [false, true] {
                        for station_origin in [AddressSource::Tree, AddressSource::Registers] {
                            let r = ControlReport {
                                account: account(|a| {
                                    a.version = 0x5251;
                                    a.direct_memory_access_physical_address_bits = 40;
                                    a.physical_layer_device_id = 0x4f51_e91b;
                                    a.physical_layer_device = Some((0xff_ffff, source));
                                    a.station_mac_address = Some((
                                        station([0x6c, 0xcf, 0x39, 0, 0x47, 0x2c]),
                                        station_origin,
                                    ));
                                    a.resets_microseconds = [12, 34];
                                    a.coherence = Some((
                                        Verdict::Coherent,
                                        Observation::new(u32::MAX, u32::MAX, u32::MAX, payload),
                                    ));
                                    a.link = Some(up(speed, full_duplex));
                                    a.link_wait_milliseconds = 2900;
                                }),
                                system_controller: (u32::MAX, 0),
                            };
                            assert_eq!(ControlReport::from_words(&r.to_words()), Some(r));
                            combinations += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(combinations, 3 * 3 * 3 * 2 * 2);
    }

    /// Each presence bit stands alone: a report with one field present and the rest absent
    /// survives, so a bit read as always set would invent the others.
    #[test]
    fn each_presence_bit_stands_alone() {
        let full = ControlReport {
            account: account(|a| {
                a.physical_layer_device = Some((1800, SettingsSource::Fallback));
                a.station_mac_address = Some((station([2, 0, 0, 0, 0, 1]), AddressSource::Tree));
                a.coherence = Some((Verdict::BusError, Observation::new(1, 2, 3, Payload::Other)));
                a.link = Some(up(10, false));
            }),
            system_controller: (0, 0),
        };
        for keep in 0..4 {
            let mut r = full;
            if keep != 0 {
                r.account.physical_layer_device = None;
            }
            if keep != 1 {
                r.account.station_mac_address = None;
            }
            if keep != 2 {
                r.account.coherence = None;
            }
            if keep != 3 {
                r.account.link = None;
            }
            assert_eq!(ControlReport::from_words(&r.to_words()), Some(r));
        }
        let mut words = ControlReport::default().to_words();
        words[1] |= 3 << 56;
        assert_eq!(
            ControlReport::from_words(&words),
            Some(ControlReport::default()),
            "a source code with no PHY present is not read"
        );
    }

    /// The spawn words accept the largest device number a word carries and refuse the next.
    #[test]
    fn the_control_spawn_words_carry_the_largest_five_bit_device_number() {
        let mut i = inputs(None);
        i.physical_layer_device_bus_address = 0x1f;
        let words = control_spawn_words(REGION, &i, 0).expect("fits");
        assert_eq!(control_inputs(words, BUS), Some((REGION, i, 0)));
        // With the port bit also set the low bits are 0x3f, the largest the words may carry.
        let on_port_1 = control_spawn_words(REGION, &i, 1).expect("fits");
        assert_eq!(on_port_1[1] & 0xfff, 0x3f);
        assert_eq!(control_inputs(on_port_1, BUS), Some((REGION, i, 1)));
        // The next value is the port bit, so no sixth address bit exists; the one past that is
        // a bit no field owns.
        let (_, carried, port) = control_inputs([words[0], words[1] + 1, words[2]], BUS).unwrap();
        assert_eq!((carried.physical_layer_device_bus_address, port), (0, 1));
        assert_eq!(
            control_inputs([words[0], words[1] + 0x21, words[2]], BUS),
            None
        );
    }

    #[test]
    fn the_handoff_refuses_a_multicast_or_absent_address() {
        let h = Handoff {
            station_address: [0x01, 0, 0, 0, 0, 1],
            data_plane_physical_address: 0x4000_0000,
        };
        let [r, p] = h.pack();
        assert_eq!(Handoff::unpack(r, p), None);
        let [r, p] = Handoff {
            station_address: [0; 6],
            ..h
        }
        .pack();
        assert_eq!(Handoff::unpack(r, p), None);
        assert!(!Handoff::is_role(0xe1e0));
    }

    /// A handoff survives its own packing, and each refusal holds on its own: a role word that is
    /// not this server's is refused with a good base beside it, as is a good role word with no
    /// base or a base off a page boundary.
    #[test]
    fn the_handoff_round_trips_and_each_refusal_stands_alone() {
        let h = Handoff {
            station_address: [0x6c, 0xcf, 0x39, 0x00, 0x47, 0x2c],
            data_plane_physical_address: 0x4800_0000,
        };
        let [r, p] = h.pack();
        assert!(Handoff::is_role(r));
        assert_eq!(Handoff::unpack(r, p), Some(h));
        assert_eq!(Handoff::unpack(r ^ 1, p), None, "not this server's role");
        assert_eq!(Handoff::unpack(r, 0), None, "no base");
        assert_eq!(Handoff::unpack(r, p + 8), None, "not page aligned");
    }
}
