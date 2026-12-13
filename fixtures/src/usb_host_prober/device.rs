//! One device: its enumeration, what the host crate finds in it, and the exchanges.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by lane/1209-usb-host-probe.

use core::fmt::Debug;

use components::usb_host_probe::inquiry::{Action, End, Inquiry, Progress as InquiryProgress};
use components::usb_host_probe::log::{self, Dump, Path};
use components::usb_host_probe::permitted::{permit, set_line_coding_back};
use driver_process_contract::extensible_host_controller_interface::direct_memory_access;
use extensible_host_controller_interface::context::{
    self, EndpointType, SlotContext, TransactionTranslatorThinkTime,
};
use extensible_host_controller_interface::{PortSpeed, port};
use moho_abi::layout::PAGE_BYTES;
use universal_serial_bus_host::boot_keyboard::{
    BootKeyboard, BootReport, changes, find_boot_keyboard, set_boot_protocol, set_idle_forever,
};
use universal_serial_bus_host::boot_mouse::{self, BootMouse, find_boot_mouse};
use universal_serial_bus_host::communications_device::{
    AbstractControlModel, find_abstract_control_model, get_line_coding,
};
use universal_serial_bus_host::descriptor::{
    self, CONFIGURATION, ConfigurationHeader, DeviceDescriptor, Speed,
};
use universal_serial_bus_host::device_state::BusAddress;
use universal_serial_bus_host::enumeration::{Enumeration, EnumerationProgress, EnumerationStep};
use universal_serial_bus_host::hub::{
    Hub, HubDescriptor, MAXIMUM_HUB_DESCRIPTOR_BYTES, SUPER_SPEED_HUB_DESCRIPTOR_TYPE, find_hub,
    get_hub_descriptor, power_on_all_ports,
};
use universal_serial_bus_host::human_interface_device::{
    HumanInterfaceDevice, find_human_interface_device, get_report_descriptor, items, main_items,
};
use universal_serial_bus_host::mass_storage::{
    MassStorage, find_mass_storage, get_maximum_logical_unit, highest_logical_unit,
};
use universal_serial_bus_host::request::SetupPacket;

use crate::host::{
    Endpoint, Fail, Host, buffer, deadline, past, path_of, reply, sleep_milliseconds,
};
use crate::output::{line, say};

/// The address the plan starts from; [`Enumeration::note_bus_address_assigned`] replaces it with the
/// controller's.
const PLACEHOLDER_ADDRESS: BusAddress = BusAddress::new(1).expect("1 is in 1 to 127");

/// USB 2.0 section 9.2.6.3: a device takes two milliseconds to answer at its address; Linux gives
/// it ten.
const ADDRESS_RECOVERY_MILLISECONDS: u64 = 10;

/// How many bytes of a `SuperSpeed` hub's descriptor there are (USB 3.2 section 10.15.2.1).
const SUPER_SPEED_HUB_DESCRIPTOR_BYTES: u16 = 12;

/// How many configurations of one device are read.
const MAXIMUM_CONFIGURATIONS: u8 = 8;

/// How long a keyboard or mouse is listened to, and the most reports taken from it.
const WINDOW_MILLISECONDS: u64 = 10_000;
const WINDOW_REPORTS: usize = 32;

/// The most one report is read into.
const MAXIMUM_REPORT_BYTES: u16 = 64;

/// How long one transfer of the `INQUIRY` may take.
const INQUIRY_TIMEOUT_MILLISECONDS: u64 = 5000;

/// How long the probe waits after `SET_CONFIGURATION` before a storage device's first class request.
/// Linux's `usb_storage` waits `delay_use`, one second by default, before its first class request,
/// and a drive that times out on `GET_MAX_LUN` sent at once is what
/// `partsfoundry/universal_serial_bus_host#80` tests.
const MASS_STORAGE_SETTLE_MILLISECONDS: u64 = 1000;

/// Where pipes' transfers land: a report or the inquiry data, and the status.
const DATA_OFFSET: u64 = direct_memory_access::REPORT_BUFFERS * PAGE_BYTES + 512;
const STATUS_OFFSET: u64 = direct_memory_access::REPORT_BUFFERS * PAGE_BYTES + 1024;

/// Log a dump.
pub(crate) fn dump(path: Path, what: Dump, bytes: &[u8]) {
    say(|out| log::bytes(out, path, what, bytes));
}

/// A control transfer, if the probe may make it.
pub(crate) fn control(host: &mut Host, d: usize, setup: SetupPacket) -> Result<usize, Fail> {
    let request = permit(setup).ok_or(Fail::NotPermitted)?;
    host.transfer(d, request)
}

/// The host crate's name for a root port's speed.
fn bus_speed(speed: PortSpeed) -> Option<Speed> {
    match speed {
        PortSpeed::LOW => Some(Speed::Low),
        PortSpeed::FULL => Some(Speed::Full),
        PortSpeed::HIGH => Some(Speed::High),
        _ if context::is_superspeed(speed) => Some(Speed::Super),
        _ => None,
    }
}

/// **Do everything to the device at `at`**, in slot `d`. A hub ready to be descended is returned,
/// with its ports powered.
pub(crate) fn visit(host: &mut Host, d: usize, at: SlotContext) -> Option<HubDescriptor> {
    let path = path_of(&at);
    line!(
        "device {path} speed {} controller-port {}",
        port::speed_name(at.speed),
        at.root_hub_port.get()
    );
    let Some(device) = enumerate(host, d, at) else {
        line!("device {path} skipped");
        return None;
    };
    let found = find_everything(host, d, path, device);
    let hub = found.as_ref().and_then(|f| f.hub);
    if let Some(found) = found {
        match control(
            host,
            d,
            SetupPacket::set_configuration(found.configuration_value),
        ) {
            Ok(_) => exchange(host, d, path, &found),
            Err(f) => {
                line!("exchange {path} set_configuration refused {f:?}");
                return None;
            }
        }
    }
    hub.and_then(|hub| configure_hub(host, d, path, hub))
}

/// Run the host crate's plan, strings included, logging each reply. The device descriptor, if the
/// plan got as far as the strings.
fn enumerate(host: &mut Host, d: usize, at: SlotContext) -> Option<DeviceDescriptor> {
    let path = path_of(&at);
    let mut plan = Enumeration::new(bus_speed(at.speed)?, PLACEHOLDER_ADDRESS).with_strings();
    let packet = plan.transfer().maximum_packet_size_bytes;
    match host.take_slot(d, at, packet) {
        Ok(slot) => line!("slot {path} {}", slot.get()),
        Err(f) => {
            line!("slot {path} refused {f:?}");
            return None;
        }
    }
    let mut device = None;
    loop {
        let step = plan.step();
        let transfer = plan.transfer();
        if step == EnumerationStep::SetBusAddress {
            // The controller sends SET_ADDRESS itself.
            match host.assign_address(d, transfer.maximum_packet_size_bytes) {
                Ok(address) => {
                    line!(
                        "address {path} {address} control-packet {}",
                        transfer.maximum_packet_size_bytes
                    );
                    sleep_milliseconds(ADDRESS_RECOVERY_MILLISECONDS);
                    plan = plan.note_bus_address_assigned(BusAddress::new(address)?)?;
                    continue;
                }
                Err(f) => {
                    line!("address {path} refused {f:?}");
                    return None;
                }
            }
        }
        let index = transfer.setup_packet.value as u8;
        let moved = match control(host, d, transfer.setup_packet) {
            Ok(moved) => moved,
            Err(f) => {
                line!("enumeration {path} {step:?} failed {f:?}");
                return device;
            }
        };
        let bytes = reply(moved);
        say(|out| log::plan_reply(out, path, step, index, bytes));
        if step == EnumerationStep::ReadDeviceDescriptor {
            device = DeviceDescriptor::parse(bytes).ok();
        }
        match plan.advance(bytes) {
            Ok(EnumerationProgress::Continue(next)) => plan = next,
            Ok(EnumerationProgress::Enumerated(enumerated)) => {
                line!("enumeration {path} ok {enumerated:?}");
                return Some(enumerated.device_descriptor());
            }
            Err(refusal) => {
                line!("enumeration {path} refused {refusal:?}");
                return device;
            }
        }
    }
}

/// What the host crate found in one configuration.
struct Found {
    configuration_value: u8,
    keyboard: Option<BootKeyboard>,
    mouse: Option<BootMouse>,
    storage: Option<MassStorage>,
    human_interface: Option<HumanInterfaceDevice>,
    serial: Option<AbstractControlModel>,
    hub: Option<Hub>,
}

/// Run the six `find_` functions on every configuration, logging each answer. The first
/// configuration in which any found something.
fn find_everything(
    host: &mut Host,
    d: usize,
    path: Path,
    device: DeviceDescriptor,
) -> Option<Found> {
    let mut first = None;
    for index in 0..device.configurations().min(MAXIMUM_CONFIGURATIONS) {
        let moved = match read_configuration(host, d, index) {
            Ok(moved) => moved,
            Err(f) => {
                line!("configuration {path} {index} failed {f:?}");
                continue;
            }
        };
        let bytes = reply(moved);
        if index > 0 {
            // The plan logged the first.
            dump(path, Dump::Configuration(index), bytes);
        }
        let Ok(header) = ConfigurationHeader::parse(bytes) else {
            line!("configuration {path} {index} refused");
            continue;
        };
        let found = Found {
            configuration_value: header.value(),
            keyboard: tell(path, index, "find_boot_keyboard", find_boot_keyboard(bytes)),
            mouse: tell(path, index, "find_boot_mouse", find_boot_mouse(bytes)),
            storage: tell(path, index, "find_mass_storage", find_mass_storage(bytes)),
            human_interface: tell(
                path,
                index,
                "find_human_interface_device",
                find_human_interface_device(bytes),
            ),
            serial: tell(
                path,
                index,
                "find_abstract_control_model",
                find_abstract_control_model(bytes),
            ),
            hub: tell(path, index, "find_hub", find_hub(bytes)),
        };
        let any = found.keyboard.is_some()
            || found.mouse.is_some()
            || found.storage.is_some()
            || found.human_interface.is_some()
            || found.serial.is_some()
            || found.hub.is_some();
        if any && first.is_none() {
            first = Some(found);
        }
    }
    first
}

/// Read configuration `index` whole, up to a page.
fn read_configuration(host: &mut Host, d: usize, index: u8) -> Result<usize, Fail> {
    let length = descriptor::CONFIGURATION_HEADER_BYTES as u16;
    let moved = control(
        host,
        d,
        SetupPacket::get_descriptor(CONFIGURATION, index, length),
    )?;
    let total = ConfigurationHeader::parse(reply(moved)).map_or(length, |h| h.total_length());
    control(
        host,
        d,
        SetupPacket::get_descriptor(CONFIGURATION, index, total.min(PAGE_BYTES as u16)),
    )
}

/// Log a `find_` function's answer and pass it on.
fn tell<T: Debug, E: Debug>(
    path: Path,
    index: u8,
    function: &str,
    answer: Result<T, E>,
) -> Option<T> {
    say(|out| {
        let shown = match &answer {
            Ok(found) => Ok(found as &dyn Debug),
            Err(refusal) => Err(refusal as &dyn Debug),
        };
        log::result(out, path, index, function, shown)
    });
    answer.ok()
}

/// The exchanges, after `SET_CONFIGURATION`.
fn exchange(host: &mut Host, d: usize, path: Path, found: &Found) {
    if let Some(human_interface) = found.human_interface {
        read_report_descriptor(host, d, path, human_interface);
    }
    if let Some(k) = found.keyboard {
        boot_protocol(host, d, path, "boot_keyboard", k.interface());
        let mut last = BootReport::RELEASED;
        let endpoint = interrupt_in(k.endpoint(), k.maximum_packet_size_bytes(), k.interval());
        window(
            host,
            d,
            path,
            "boot_keyboard",
            endpoint,
            |report| match BootReport::parse(report) {
                Some(r) => {
                    line!("result {path} BootReport ok {r:?}");
                    for change in changes(&last, &r) {
                        line!("result {path} changes {change:?}");
                    }
                    last = r;
                }
                None => line!("result {path} BootReport refused"),
            },
        );
    }
    if let Some(m) = found.mouse {
        boot_protocol(host, d, path, "boot_mouse", m.interface());
        let endpoint = interrupt_in(m.endpoint(), m.maximum_packet_size_bytes(), m.interval());
        window(
            host,
            d,
            path,
            "boot_mouse",
            endpoint,
            |report| match boot_mouse::BootReport::parse(report) {
                Some(r) => line!("result {path} MouseReport ok {r:?}"),
                None => line!("result {path} MouseReport refused"),
            },
        );
    }
    if let Some(storage) = found.storage {
        sleep_milliseconds(MASS_STORAGE_SETTLE_MILLISECONDS);
        line!("exchange {path} mass_storage waited {MASS_STORAGE_SETTLE_MILLISECONDS} ms");
        inquire(host, d, path, storage);
    }
    if let Some(serial) = found.serial {
        line_coding(host, d, path, serial.control_interface());
    }
}

fn read_report_descriptor(host: &mut Host, d: usize, path: Path, found: HumanInterfaceDevice) {
    let length = found
        .report_descriptor_length_bytes()
        .min(PAGE_BYTES as u16);
    let moved = match control(host, d, get_report_descriptor(found.interface(), length)) {
        Ok(moved) => moved,
        Err(f) => {
            line!("exchange {path} report-descriptor failed {f:?}");
            return;
        }
    };
    let bytes = reply(moved);
    dump(path, Dump::ReportDescriptor(found.interface()), bytes);
    let mut count = 0;
    for item in items(bytes) {
        match item {
            Ok(_) => count += 1,
            Err(refusal) => line!("result {path} items refused {refusal:?}"),
        }
    }
    line!("result {path} items ok {count}");
    for item in main_items(bytes) {
        match item {
            Ok(item) => line!("result {path} main_items ok {item:?}"),
            Err(refusal) => line!("result {path} main_items refused {refusal:?}"),
        }
    }
}

/// Both requests are optional for some devices, so a refusal is logged and not obeyed.
fn boot_protocol(host: &mut Host, d: usize, path: Path, what: &str, interface: u8) {
    let set = control(host, d, set_boot_protocol(interface));
    line!("exchange {path} {what} set_protocol {:?}", set.map(|_| ()));
    let set = control(host, d, set_idle_forever(interface));
    line!("exchange {path} {what} set_idle {:?}", set.map(|_| ()));
}

fn interrupt_in(address: u8, packet_size_bytes: u16, interval: u8) -> Endpoint {
    Endpoint {
        address,
        kind: EndpointType::InterruptIn,
        packet_size_bytes,
        interval,
    }
}

/// Listen to an interrupt endpoint for a while, logging each report.
fn window(
    host: &mut Host,
    d: usize,
    path: Path,
    what: &str,
    endpoint: Endpoint,
    mut show: impl FnMut(&[u8]),
) {
    let length = usize::from(endpoint.packet_size_bytes.min(MAXIMUM_REPORT_BYTES));
    let mut pipe = match host.open(d, [endpoint]) {
        Ok([pipe]) => pipe,
        Err(f) => {
            line!("exchange {path} {what} open refused {f:?}");
            return;
        }
    };
    line!("exchange {path} {what} window open: use it now, for ten seconds");
    let end = deadline(WINDOW_MILLISECONDS);
    let mut count = 0;
    while count < WINDOW_REPORTS && !past(end) {
        let left = end.saturating_sub(deadline(0)) / 1_000_000;
        match host.receive(d, &mut pipe, DATA_OFFSET, length, left) {
            Ok(moved) => {
                count += 1;
                let report = buffer(DATA_OFFSET, moved);
                dump(path, Dump::BootReport, report);
                show(report);
            }
            Err(Fail::Timeout) => break,
            Err(f) => {
                line!("exchange {path} {what} report failed {f:?}");
                break;
            }
        }
    }
    line!("exchange {path} {what} window closed reports {count}");
}

fn inquire(host: &mut Host, d: usize, path: Path, storage: MassStorage) {
    match control(host, d, get_maximum_logical_unit(storage.interface())) {
        Ok(moved) => line!(
            "exchange {path} mass_storage get_max_lun {:?}",
            highest_logical_unit(reply(moved))
        ),
        Err(Fail::Code(code)) => {
            line!("exchange {path} mass_storage get_max_lun code {code}: one logical unit");
        }
        Err(f) => {
            line!("exchange {path} mass_storage get_max_lun failed {f:?}");
            return;
        }
    }
    let bulk = |address, kind, packet_size_bytes| Endpoint {
        address,
        kind,
        packet_size_bytes,
        interval: 0,
    };
    let opened = host.open(
        d,
        [
            bulk(
                storage.bulk_in_endpoint(),
                EndpointType::BulkIn,
                storage.bulk_in_maximum_packet_size_bytes(),
            ),
            bulk(
                storage.bulk_out_endpoint(),
                EndpointType::BulkOut,
                storage.bulk_out_maximum_packet_size_bytes(),
            ),
        ],
    );
    let [mut bulk_in, mut bulk_out] = match opened {
        Ok(pipes) => pipes,
        Err(f) => {
            line!("exchange {path} mass_storage open refused {f:?}");
            return;
        }
    };
    let Some(mut exchange) = Inquiry::new() else {
        return;
    };
    let end = loop {
        let wait = INQUIRY_TIMEOUT_MILLISECONDS;
        let (moved, offset) = match exchange.next() {
            Action::Send(command) => {
                let sent = host.send_command(d, &mut bulk_out, command, wait);
                (sent.map(|_| 0), DATA_OFFSET)
            }
            Action::ReceiveData(length) => {
                let moved = host.receive(d, &mut bulk_in, DATA_OFFSET, length, wait);
                if let Ok(moved) = moved {
                    let data = buffer(DATA_OFFSET, moved);
                    dump(path, Dump::Inquiry, data);
                    say(|out| log::inquiry_data(out, path, data));
                }
                (moved, DATA_OFFSET)
            }
            Action::ReceiveStatus(length) => (
                host.receive(d, &mut bulk_in, STATUS_OFFSET, length, wait),
                STATUS_OFFSET,
            ),
        };
        if let Err(f) = moved {
            line!("exchange {path} mass_storage transfer failed {f:?}");
        }
        match exchange.consume(moved.ok().map(|n| buffer(offset, n))) {
            InquiryProgress::Continue(next) => exchange = next,
            InquiryProgress::Ended(end) => break end,
        }
    };
    line!("exchange {path} mass_storage inquiry ended {end:?}");
    if end != End::Passed {
        // It is sent nothing further, so the rest of the exchanges find it gone.
        host.release(d);
    }
}

/// Read the line coding, send the same bytes back, and read it again.
fn line_coding(host: &mut Host, d: usize, path: Path, interface: u8) {
    let Some(before) = get_coding(host, d, path, interface) else {
        return;
    };
    let request = match set_line_coding_back(interface, &before) {
        Ok(request) => request,
        Err(why) => {
            line!("exchange {path} line-coding not sent back: {why:?}");
            return;
        }
    };
    let set = host.transfer(d, request);
    line!("exchange {path} set_line_coding {:?}", set.map(|_| ()));
    if set.is_ok()
        && let Some(after) = get_coding(host, d, path, interface)
    {
        line!("exchange {path} line-coding unchanged {}", before == after);
    }
}

fn get_coding(host: &mut Host, d: usize, path: Path, interface: u8) -> Option<[u8; 7]> {
    match control(host, d, get_line_coding(interface)) {
        Ok(moved) => {
            dump(path, Dump::LineCoding, reply(moved));
            reply(moved).try_into().ok()
        }
        Err(f) => {
            line!("exchange {path} get_line_coding failed {f:?}");
            None
        }
    }
}

/// Read a hub's descriptor, tell the controller, and power its ports (USB 2.0 section 11.12).
fn configure_hub(host: &mut Host, d: usize, path: Path, hub: Hub) -> Option<HubDescriptor> {
    let speed = host.devices[d]?.context.speed;
    line!("hub {path} protocol {}", hub.protocol());
    if context::is_superspeed(speed) {
        let setup = SetupPacket {
            value: u16::from(SUPER_SPEED_HUB_DESCRIPTOR_TYPE) << 8,
            ..get_hub_descriptor(SUPER_SPEED_HUB_DESCRIPTOR_BYTES)
        };
        match control(host, d, setup) {
            Ok(moved) => {
                dump(path, Dump::SuperSpeedHub, reply(moved));
                let refusal = HubDescriptor::parse(reply(moved)).map(|_| ());
                line!("result {path} HubDescriptor {refusal:?}");
            }
            Err(f) => line!("hub {path} descriptor failed {f:?}"),
        }
        line!("hub {path} not descended: SuperSpeed hubs are outside the host crate");
        return None;
    }
    let moved = match control(host, d, get_hub_descriptor(MAXIMUM_HUB_DESCRIPTOR_BYTES)) {
        Ok(moved) => moved,
        Err(f) => {
            line!("hub {path} descriptor failed {f:?}");
            return None;
        }
    };
    dump(path, Dump::Hub, reply(moved));
    let descriptor = match HubDescriptor::parse(reply(moved)) {
        Ok(descriptor) => descriptor,
        Err(refusal) => {
            line!("result {path} HubDescriptor refused {refusal:?}");
            return None;
        }
    };
    // The port bitmaps are in the dump, and whole would not fit the kernel's line.
    line!(
        "result {path} HubDescriptor ok ports {} power-good-milliseconds {} think-time-bit-times {}",
        descriptor.ports(),
        descriptor.power_on_to_power_good_milliseconds(),
        descriptor.transaction_translator_think_time_bit_times()
    );
    let told = host.set_hub(
        d,
        context::Hub {
            ports: descriptor.ports(),
            // Alternate setting 0 runs a hub with a translator per port as one with a single one.
            multiple_transaction_translators: false,
            think_time: TransactionTranslatorThinkTime::from_bit_times(
                descriptor.transaction_translator_think_time_bit_times(),
            )
            .unwrap_or(TransactionTranslatorThinkTime::ThirtyTwoBitTimes),
        },
    );
    if let Err(f) = told {
        line!("hub {path} configure refused {f:?}");
        return None;
    }
    for setup in power_on_all_ports(&descriptor) {
        if let Err(f) = control(host, d, setup) {
            line!("hub {path} power port {} failed {f:?}", setup.index);
        }
    }
    sleep_milliseconds(u64::from(descriptor.power_on_to_power_good_milliseconds()));
    Some(descriptor)
}
