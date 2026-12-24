//! **What `usb_keyboard_driver` decides about a hub and its ports, of either generation**, kept
//! here so host tests drive it without a hub: the descriptor request and the hub match for the
//! bus speed, the slot and status endpoint contexts, the port plan and its failures, and the
//! report words they carry.
//!
//! The USB 2 path reads the same bytes and sends the same requests as before USB 3 hubs were
//! served; the `SuperSpeed` path adds the hub descriptor type `0x2a`, `SET_HUB_DEPTH` and the warm
//! reset and hot reset steps of a USB 3 port (nifeos/record:notes/usb.md).
//!
//! Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.

use core::num::NonZeroU8;

use driver_process_contract::extensible_host_controller_interface::BringUpStep;
use extensible_host_controller_interface::PortSpeed;
use extensible_host_controller_interface::context::{
    self, RouteString, TransactionTranslatorThinkTime,
};
use universal_serial_bus_host::descriptor::{self, DeviceDescriptor};
use universal_serial_bus_host::hub::{
    HighSpeedPort, HighSpeedPortConnection, HighSpeedPortProgress, Hub, HubDescriptors, HubError,
    LinkState, MAXIMUM_HUB_DESCRIPTOR_BYTES, PortAction, PortConnectionError,
    SUPER_SPEED_HUB_DESCRIPTOR_BYTES, StatusReplyError, SuperSpeedPort, SuperSpeedPortConnection,
    SuperSpeedPortProgress, clear_port_enable, find_hub, find_super_speed_hub, get_hub_descriptor,
    get_port_status, get_super_speed_hub_descriptor, set_hub_depth, set_port_link_state,
};
use universal_serial_bus_host::request::SetupPacket;

/// The report detail of a hub port that took longer than the driver's port timeout, beside
/// [`port_detail`]'s.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/1209-usb-hubs.
pub const HUB_PORT_TIMED_OUT: u32 = 21;

/// The report detail of a USB 3 hub port whose link did not warm up
/// ([`PortConnectionError::WarmResetTimedOut`]).
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
pub const HUB_PORT_WARM_RESET_TIMED_OUT: u32 = 22;

/// **The `GetHubDescriptor` request for a hub on `bus`**: USB 2.0's descriptor type `0x29` at
/// [`MAXIMUM_HUB_DESCRIPTOR_BYTES`] for Low, Full and High speed, and USB 3's type `0x2a` at
/// [`SUPER_SPEED_HUB_DESCRIPTOR_BYTES`] for `SuperSpeed`.
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
pub fn hub_descriptor_request(bus: descriptor::Speed) -> SetupPacket {
    match bus {
        descriptor::Speed::Super => {
            get_super_speed_hub_descriptor(SUPER_SPEED_HUB_DESCRIPTOR_BYTES as u16)
        }
        _ => get_hub_descriptor(MAXIMUM_HUB_DESCRIPTOR_BYTES),
    }
}

/// **Find the hub function in `configuration` for a device on `bus`**: a `SuperSpeed` device must
/// name a class-9 protocol-3 hub function in its device descriptor ([`find_super_speed_hub`]),
/// and every USB 2 bus speed uses [`find_hub`], which reads the configuration alone.
///
/// # Errors
///
/// What [`find_super_speed_hub`] and [`find_hub`] return: a refused configuration, no hub
/// interface, no interrupt `IN` endpoint, and for `SuperSpeed` a device descriptor that is not
/// a `SuperSpeed` hub function.
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
pub fn hub_on_bus(
    bus: descriptor::Speed,
    device: &DeviceDescriptor,
    configuration: &[u8],
) -> Result<Hub, HubError> {
    match bus {
        descriptor::Speed::Super => find_super_speed_hub(device, configuration),
        _ => find_hub(configuration),
    }
}

/// **How long a hub waits after powering its ports before their status is read**, in
/// milliseconds: its `bPwrOn2PwrGood` twice, for a descriptor of either generation.
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
pub fn hub_power_good_milliseconds(descriptor: &HubDescriptors) -> u16 {
    match descriptor {
        HubDescriptors::HighSpeed(descriptor) => descriptor.power_on_to_power_good_milliseconds(),
        HubDescriptors::SuperSpeed(descriptor) => descriptor.power_on_to_power_good_milliseconds(),
    }
}

/// **The hub fields of a slot context** (xHCI 1.2 section 6.2.2): the port count of `descriptor`,
/// no multiple-translator mode (alternate setting 0 runs a hub with a translator per port as one
/// with a single translator), and the think time a high-speed hub's characteristics give, with
/// `ThirtyTwoBitTimes` for a value outside 8 to 32 and for a `SuperSpeed` hub (which
/// [`context::SlotContext::double_words`] ignores because the slot is not high speed).
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
pub fn slot_context_hub(descriptor: &HubDescriptors) -> context::Hub {
    match descriptor {
        HubDescriptors::HighSpeed(descriptor) => context::Hub {
            port_count: descriptor.ports(),
            multiple_transaction_translators: false,
            think_time: TransactionTranslatorThinkTime::from_bit_times(
                descriptor.transaction_translator_think_time_bit_times(),
            )
            .unwrap_or(TransactionTranslatorThinkTime::ThirtyTwoBitTimes),
        },
        HubDescriptors::SuperSpeed(descriptor) => context::Hub {
            port_count: descriptor.ports(),
            multiple_transaction_translators: false,
            think_time: TransactionTranslatorThinkTime::ThirtyTwoBitTimes,
        },
    }
}

/// **The `SetHubDepth` a USB 3 hub owes the controller** (USB 3.2 section 10.16.2.9):
/// `Ok(Some(request))` for a `SuperSpeed` descriptor with the route's depth, `Ok(None)` for a USB
/// 2.0 descriptor, which has no such request, and `Err(route)` when the route passes through five
/// hub tiers, past the depth field's maximum of 4.
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
pub fn hub_depth_request(
    descriptor: &HubDescriptors,
    route: RouteString,
) -> Result<Option<SetupPacket>, RouteString> {
    match descriptor {
        HubDescriptors::HighSpeed(_) => Ok(None),
        HubDescriptors::SuperSpeed(_) => set_hub_depth(route.tier_count()).map(Some).ok_or(route),
    }
}

/// **The status change endpoint context of `hub`**: an interrupt `IN` endpoint whose packet size
/// is the endpoint descriptor's `wMaxPacketSize` ([`Hub::maximum_packet_size_bytes`]), whose
/// interval is [`extensible_host_controller_interface::interrupt_interval`] of `speed` and
/// `hub.interval()`, whose average TRB length is the status change bitmap's size in bytes
/// ([`HubDescriptors::status_change_bitmap_size_bytes`]), and whose maximum service interval
/// payload is the packet size.
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
pub fn hub_status_endpoint_context(
    hub: &Hub,
    descriptor: &HubDescriptors,
    speed: PortSpeed,
    dequeue: u64,
) -> [u32; 8] {
    context::endpoint(
        context::EndpointType::InterruptIn,
        hub.maximum_packet_size_bytes(),
        extensible_host_controller_interface::interrupt_interval(speed, hub.interval()),
        dequeue,
        descriptor.status_change_bitmap_size_bytes() as u16,
    )
}

/// **The xHCI speed id of a device a hub port reports** (xHCI 1.2 Table 7-13's defaults): Low,
/// Full, High or `SuperSpeed`. `None` for a speed no default id names.
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
pub fn port_speed(speed: descriptor::Speed) -> Option<PortSpeed> {
    match speed {
        descriptor::Speed::Full => Some(PortSpeed::FULL),
        descriptor::Speed::Low => Some(PortSpeed::LOW),
        descriptor::Speed::High => Some(PortSpeed::HIGH),
        descriptor::Speed::Super => Some(PortSpeed::SUPER),
        _ => None,
    }
}

/// **The request that deliberately disables `port` of a hub with `descriptor`**, as when a
/// keyboard is already served: `ClearPortFeature(PORT_ENABLE)` for a USB 2.0 port, and
/// `SetPortFeature(PORT_LINK_STATE, Disabled)` for a USB 3 port, which has no `PORT_ENABLE` the
/// host may clear. `None` when the crate refuses the link state (never for `Disabled`), which the
/// caller ignores.
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
pub fn disable_port_request(descriptor: &HubDescriptors, port: NonZeroU8) -> Option<SetupPacket> {
    match descriptor {
        HubDescriptors::HighSpeed(_) => Some(clear_port_enable(port)),
        HubDescriptors::SuperSpeed(_) => set_port_link_state(port, LinkState::Disabled),
    }
}

/// **What a failed USB 3 port bring-up does to the port's link** (ruling option D): suspend a
/// trained link in `U3`, or leave every other state alone.
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuperSpeedPortFailure {
    /// The link trained (`U0`, `U1` or `U2`): put the port in `U3` so the device stays quiet and
    /// the hub keeps reporting a link change when the device leaves.
    Suspend,
    /// The link is `U3` already or is untrained: leave it alone, so the hub keeps reporting
    /// attach and detach, where `Disabled` stops both.
    Leave,
}

impl SuperSpeedPortFailure {
    /// **Decide what to do with a USB 3 port whose bring-up failed**, from its parsed link state
    /// (`None` when the status read failed): `U0`, `U1` and `U2` suspend the port, and every
    /// other state leaves it alone.
    ///
    /// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
    pub const fn from_link_state(link_state: Option<LinkState>) -> SuperSpeedPortFailure {
        match link_state {
            Some(LinkState::U0 | LinkState::U1 | LinkState::U2) => Self::Suspend,
            _ => Self::Leave,
        }
    }
}

/// **The request that reads the port's status after a failed bring-up**:
/// `Some(GetPortStatus)` for a `SuperSpeed` hub, whose failure request depends on the link state,
/// and `None` for a USB 2.0 hub, which always clears `PORT_ENABLE`.
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
pub fn port_failure_status_request(
    descriptor: &HubDescriptors,
    port: NonZeroU8,
) -> Option<SetupPacket> {
    match descriptor {
        HubDescriptors::HighSpeed(_) => None,
        HubDescriptors::SuperSpeed(_) => Some(get_port_status(port)),
    }
}

/// **The request a hub port needs after a failed bring-up** (ruling option D): for a USB 2.0 hub
/// `Some(clear_port_enable(port))`; for a USB 3 hub, from the link state read back after the
/// failure, `Some(SetPortFeature(PORT_LINK_STATE, U3))` for `U0`, `U1` or `U2` and `None` for
/// every other state, which leaves the port's link state alone.
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
pub fn port_failure_request(
    descriptor: &HubDescriptors,
    port: NonZeroU8,
    link_state: Option<LinkState>,
) -> Option<SetupPacket> {
    match descriptor {
        HubDescriptors::HighSpeed(_) => Some(clear_port_enable(port)),
        HubDescriptors::SuperSpeed(_) => match SuperSpeedPortFailure::from_link_state(link_state) {
            SuperSpeedPortFailure::Suspend => set_port_link_state(port, LinkState::U3),
            SuperSpeedPortFailure::Leave => None,
        },
    }
}

/// **Why a hub port could not be brought up, as one report detail word**: a refused status reply
/// as 10 (`Truncated`) or 11 (`ReservedBits`), and 15 otherwise; `NotPowered` 17,
/// `ConnectionUnstable` 18, `ResetTimedOut` 19, `NotEnabled` 20, and `WarmResetTimedOut` 22
/// ([`HUB_PORT_WARM_RESET_TIMED_OUT`]).
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
pub fn port_detail(error: PortConnectionError) -> u32 {
    match error {
        PortConnectionError::StatusReply(reply) => match reply {
            StatusReplyError::Truncated { .. } => 10,
            StatusReplyError::ReservedBits { .. } => 11,
            _ => 15,
        },
        PortConnectionError::NotPowered => 17,
        PortConnectionError::ConnectionUnstable => 18,
        PortConnectionError::ResetTimedOut => 19,
        PortConnectionError::WarmResetTimedOut => HUB_PORT_WARM_RESET_TIMED_OUT,
        PortConnectionError::NotEnabled => 20,
        _ => 15,
    }
}

/// **Where and why a hub port's plan refused `error`**, as a step and detail word: for a USB 2.0
/// port every refusal is `HubFailed` with [`port_detail`]; for a USB 3 port the three link
/// failures name `HubPortWarmResetTimeout` with 22, `HubPortHotResetTimeout` with 19, and
/// `HubPortResetRecoveryFailed` with 20, and status, power and connection refusals stay under
/// `HubFailed`.
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
pub fn port_failure(super_speed: bool, error: PortConnectionError) -> (BringUpStep, u32) {
    let detail = port_detail(error);
    if !super_speed {
        return (BringUpStep::HubFailed, detail);
    }
    match error {
        PortConnectionError::WarmResetTimedOut => (BringUpStep::HubPortWarmResetTimeout, detail),
        PortConnectionError::ResetTimedOut => (BringUpStep::HubPortHotResetTimeout, detail),
        PortConnectionError::NotEnabled => (BringUpStep::HubPortResetRecoveryFailed, detail),
        _ => (BringUpStep::HubFailed, detail),
    }
}

/// **One hub port's status as a hub of either generation reports it**.
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HubPortStatus {
    /// A USB 2.0 port's status, with power at bit 8.
    HighSpeed(HighSpeedPort),
    /// A USB 3 port's status, with the link state at bits 8:5 and power at bit 9.
    SuperSpeed(SuperSpeedPort),
}

impl HubPortStatus {
    /// Whether a device is plugged into the port.
    ///
    /// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
    pub const fn is_connected(&self) -> bool {
        match self {
            Self::HighSpeed(status) => status.is_connected(),
            Self::SuperSpeed(status) => status.is_connected(),
        }
    }

    /// Whether the port is enabled and carries traffic.
    ///
    /// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
    pub const fn is_enabled(&self) -> bool {
        match self {
            Self::HighSpeed(status) => status.is_enabled(),
            Self::SuperSpeed(status) => status.is_enabled(),
        }
    }

    /// Whether the port is powered: bit 8 of a USB 2.0 status, bit 9 of a USB 3 status.
    ///
    /// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
    pub const fn is_powered(&self) -> bool {
        match self {
            Self::HighSpeed(status) => status.is_powered(),
            Self::SuperSpeed(status) => status.is_powered(),
        }
    }
}

/// **One hub port's plan, for a hub of either generation**: the crate's USB 2.0 plan for a USB
/// 2.0 descriptor and its USB 3 plan for a `SuperSpeed` descriptor, driven through one enum so the
/// host keeps one loop over both.
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HubPortConnection {
    /// A USB 2.0 port's plan.
    HighSpeed(HighSpeedPortConnection),
    /// A USB 3 port's plan.
    SuperSpeed(SuperSpeedPortConnection),
}

impl HubPortConnection {
    /// The plan for `port` of a hub with `descriptor` just powered on.
    ///
    /// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
    pub fn new(descriptor: &HubDescriptors, port: NonZeroU8) -> HubPortConnection {
        match descriptor {
            HubDescriptors::HighSpeed(_) => Self::HighSpeed(HighSpeedPortConnection::new(port)),
            HubDescriptors::SuperSpeed(_) => Self::SuperSpeed(SuperSpeedPortConnection::new(port)),
        }
    }

    /// The plan for `port` of a hub with `descriptor` after the status change endpoint named it.
    ///
    /// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
    pub fn after_status_change(descriptor: &HubDescriptors, port: NonZeroU8) -> HubPortConnection {
        match descriptor {
            HubDescriptors::HighSpeed(_) => {
                Self::HighSpeed(HighSpeedPortConnection::after_status_change(port))
            }
            HubDescriptors::SuperSpeed(_) => {
                Self::SuperSpeed(SuperSpeedPortConnection::after_status_change(port))
            }
        }
    }

    /// The port this plan drives.
    ///
    /// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
    pub const fn port(&self) -> NonZeroU8 {
        match self {
            Self::HighSpeed(plan) => plan.port(),
            Self::SuperSpeed(plan) => plan.port(),
        }
    }

    /// What the host does next.
    ///
    /// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
    pub fn action(&self) -> PortAction {
        match self {
            Self::HighSpeed(plan) => plan.action(),
            Self::SuperSpeed(plan) => plan.action(),
        }
    }

    /// Whether this is a USB 3 port's plan.
    ///
    /// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
    pub const fn is_super_speed(&self) -> bool {
        matches!(self, Self::SuperSpeed(_))
    }

    /// **Take the reply to [`HubPortConnection::action`]**: the matching crate plan's advance,
    /// with its ending mapped into [`HubPortProgress`].
    ///
    /// # Errors
    ///
    /// What the crate plan's `advance` returns: a refused status reply, no power, an unstable
    /// connection, a reset or warm reset that timed out, or a reset that ended with the port
    /// disabled.
    ///
    /// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
    pub fn advance(self, reply: &[u8]) -> Result<HubPortProgress, PortConnectionError> {
        match self {
            Self::HighSpeed(plan) => match plan.advance(reply)? {
                HighSpeedPortProgress::Continue(next) => {
                    Ok(HubPortProgress::Continue(Self::HighSpeed(next)))
                }
                HighSpeedPortProgress::Enabled { speed } => Ok(HubPortProgress::Enabled { speed }),
                HighSpeedPortProgress::Empty => Ok(HubPortProgress::Empty),
                HighSpeedPortProgress::OtherChange(status) => Ok(HubPortProgress::OtherChange(
                    HubPortStatus::HighSpeed(status),
                )),
                // The progress types are non-exhaustive; an ending this driver does not know
                // stops the port as one whose reset did not enable it.
                _ => Err(PortConnectionError::NotEnabled),
            },
            Self::SuperSpeed(plan) => match plan.advance(reply)? {
                SuperSpeedPortProgress::Continue(next) => {
                    Ok(HubPortProgress::Continue(Self::SuperSpeed(next)))
                }
                SuperSpeedPortProgress::Enabled { speed } => Ok(HubPortProgress::Enabled { speed }),
                SuperSpeedPortProgress::Empty => Ok(HubPortProgress::Empty),
                SuperSpeedPortProgress::OtherChange(status) => Ok(HubPortProgress::OtherChange(
                    HubPortStatus::SuperSpeed(status),
                )),
                // As above, for the USB 3 plan.
                _ => Err(PortConnectionError::NotEnabled),
            },
        }
    }
}

/// **What [`HubPortConnection::advance`] answers**: the plan with its next action, or how the
/// port ended.
///
/// Name: provisional, minted 2026-12-19 (UTC) by lane/5094-usb3-hubs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HubPortProgress {
    /// Carry out the returned plan's [`HubPortConnection::action`].
    Continue(HubPortConnection),
    /// The port is reset and enabled: a device at `speed` answers at address 0.
    Enabled {
        /// The device's speed, as the port's status reports it.
        speed: descriptor::Speed,
    },
    /// Nothing is plugged into the port, or the device left before it was enabled.
    Empty,
    /// A status change that was not a connection change, with the status the hub reported.
    OtherChange(HubPortStatus),
}

#[cfg(all(test, not(target_os = "none")))]
mod tests {
    extern crate std;

    use core::num::NonZeroU8;
    use std::vec::Vec;

    use extensible_host_controller_interface::context::{EndpointType, SlotContext};
    use extensible_host_controller_interface::{PortNumber, SlotId};
    use universal_serial_bus_host::descriptor::Speed;
    use universal_serial_bus_host::hub::{
        PortChange, SuperSpeedPortChange, clear_port_change, clear_super_speed_port_change,
        get_port_status, parse_hub_descriptor, set_port_reset, set_port_warm_reset,
    };

    use super::*;

    /// QEMU's eight-port `usb-hub` configuration, as it sent it.
    const QEMU_USB_HUB_CONFIGURATION: [u8; 25] = [
        9, 2, 25, 0, 1, 1, 0, 0xe0, 0, // configuration 1, 25 bytes, one interface
        9, 4, 0, 0, 1, 9, 0, 0, 0, // interface 0: hub, one endpoint
        7, 5, 0x81, 3, 2, 0, 0xff, // endpoint 1 IN, interrupt, 2 bytes, every 255 frames
    ];

    /// The captured Realtek `0bda:0411` `SuperSpeed` hub configuration.
    const SUPER_SPEED_HUB_CONFIGURATION: [u8; 31] = [
        9, 2, 31, 0, 1, 1, 0, 0xe0, 0, // configuration 1, 31 bytes, one interface
        9, 4, 0, 0, 1, 9, 0, 0, 0, // interface 0: hub, one endpoint
        7, 5, 0x81, 3, 2, 0, 8, // endpoint 1 IN, interrupt, 2 bytes, every 8 frames
        6, 0x30, 0, 0, 2, 0, // SuperSpeed endpoint companion, 2 bytes per interval
    ];

    /// The captured Realtek `0bda:0411` `SuperSpeed` hub descriptor.
    const SUPER_SPEED_HUB_DESCRIPTOR: [u8; 12] = [12, 0x2a, 4, 0x09, 0, 50, 2, 2, 0xc8, 0, 0, 0];

    /// QEMU's eight-port `usb-hub` descriptor, as it sent it.
    const QEMU_USB_HUB_DESCRIPTOR: [u8; 10] = [10, 0x29, 8, 0x0a, 0, 1, 0, 0, 0, 0xff];

    /// A four-port high-speed hub descriptor whose `wHubCharacteristics` `0x00a9` names 16 bit
    /// times of think time.
    const HIGH_SPEED_HUB_DESCRIPTOR: [u8; 9] = [9, 0x29, 4, 0xa9, 0, 50, 0, 0, 0xff];

    /// The captured Realtek `0bda:0411` `SuperSpeed` hub device descriptor.
    const SUPER_SPEED_DEVICE_DESCRIPTOR: [u8; 18] = [
        18, 1, 0, 3, 9, 0, 3, 9, 0xda, 0x0b, 0x11, 0x04, 0, 0, 0, 0, 0, 1,
    ];

    fn device_descriptor(class: u8, subclass: u8, protocol: u8) -> DeviceDescriptor {
        DeviceDescriptor::parse(&[
            18, 1, 0, 3, class, subclass, protocol, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1,
        ])
        .unwrap()
    }

    fn high_speed_hub() -> HubDescriptors {
        parse_hub_descriptor(Speed::High, &HIGH_SPEED_HUB_DESCRIPTOR).unwrap()
    }

    fn super_speed_hub() -> HubDescriptors {
        parse_hub_descriptor(Speed::Super, &SUPER_SPEED_HUB_DESCRIPTOR).unwrap()
    }

    fn port(number: u8) -> NonZeroU8 {
        NonZeroU8::new(number).unwrap()
    }

    /// Drive `plan` against a hub that answers each `GetPortStatus` with the next reply in
    /// `replies` and every other request with no data. Records each request and wait.
    fn drive(
        mut plan: HubPortConnection,
        replies: &[[u8; 4]],
        packets: &mut Vec<SetupPacket>,
        waits: &mut Vec<u16>,
    ) -> Result<HubPortProgress, PortConnectionError> {
        let status_request = get_port_status(plan.port());
        let mut replies = replies.iter();
        loop {
            let action = plan.action();
            let reply: &[u8] = match action {
                PortAction::Request(packet) => {
                    packets.push(packet);
                    if packet == status_request {
                        replies.next().map_or(&[][..], |reply| &reply[..])
                    } else {
                        &[]
                    }
                }
                PortAction::Wait { milliseconds } => {
                    waits.push(milliseconds);
                    &[]
                }
            };
            match plan.advance(reply)? {
                HubPortProgress::Continue(next) => plan = next,
                end => return Ok(end),
            }
        }
    }

    #[test]
    fn the_descriptor_request_and_hub_match_follow_the_bus_speed() {
        let usb2 = get_hub_descriptor(MAXIMUM_HUB_DESCRIPTOR_BYTES);
        for bus in [Speed::Low, Speed::Full, Speed::High] {
            assert_eq!(hub_descriptor_request(bus), usb2);
            assert_eq!(
                hub_descriptor_request(bus).to_le_bytes(),
                [0xa0, 6, 0, 0x29, 0, 0, 71, 0]
            );
        }
        let super_speed = hub_descriptor_request(Speed::Super);
        assert_eq!(
            super_speed,
            get_super_speed_hub_descriptor(SUPER_SPEED_HUB_DESCRIPTOR_BYTES as u16)
        );
        assert_eq!(super_speed.to_le_bytes(), [0xa0, 6, 0, 0x2a, 0, 0, 12, 0]);

        // A USB 2 bus ignores the device descriptor and reads only the configuration.
        let non_hub = device_descriptor(0, 0, 0);
        let hub = hub_on_bus(Speed::High, &non_hub, &QEMU_USB_HUB_CONFIGURATION).unwrap();
        assert_eq!(
            (
                hub.configuration_value(),
                hub.interface(),
                hub.endpoint(),
                hub.maximum_packet_size_bytes(),
                hub.interval()
            ),
            (1, 0, 0x81, 2, 0xff)
        );
        // SuperSpeed checks the device descriptor for a class-9 protocol-3 hub function.
        assert!(matches!(
            hub_on_bus(
                Speed::Super,
                &device_descriptor(9, 0, 0),
                &SUPER_SPEED_HUB_CONFIGURATION
            ),
            Err(HubError::NotSuperSpeedHub { protocol: 0, .. })
        ));
        assert!(matches!(
            hub_on_bus(
                Speed::Super,
                &device_descriptor(0, 0, 3),
                &SUPER_SPEED_HUB_CONFIGURATION
            ),
            Err(HubError::NoHub)
        ));
        let super_device = DeviceDescriptor::parse(&SUPER_SPEED_DEVICE_DESCRIPTOR).unwrap();
        let hub = hub_on_bus(Speed::Super, &super_device, &SUPER_SPEED_HUB_CONFIGURATION).unwrap();
        assert_eq!(
            (
                hub.configuration_value(),
                hub.interface(),
                hub.endpoint(),
                hub.maximum_packet_size_bytes(),
                hub.interval()
            ),
            (1, 0, 0x81, 2, 8)
        );

        let qemu = parse_hub_descriptor(Speed::Full, &QEMU_USB_HUB_DESCRIPTOR).unwrap();
        assert_eq!(
            (qemu.ports(), qemu.status_change_bitmap_size_bytes()),
            (8, 2)
        );
        assert_eq!(hub_power_good_milliseconds(&qemu), 2);
        let hub = slot_context_hub(&qemu);
        assert_eq!(
            (
                hub.port_count,
                hub.multiple_transaction_translators,
                hub.think_time
            ),
            (8, false, TransactionTranslatorThinkTime::EightBitTimes)
        );

        let realtek = parse_hub_descriptor(Speed::Super, &SUPER_SPEED_HUB_DESCRIPTOR).unwrap();
        assert_eq!(
            (realtek.ports(), realtek.status_change_bitmap_size_bytes()),
            (4, 1)
        );
        assert_eq!(hub_power_good_milliseconds(&realtek), 100);
        let hub = slot_context_hub(&realtek);
        assert_eq!(
            (
                hub.port_count,
                hub.multiple_transaction_translators,
                hub.think_time
            ),
            (4, false, TransactionTranslatorThinkTime::ThirtyTwoBitTimes)
        );
    }

    #[test]
    fn the_port_report_codes_keep_the_usb_2_words_and_name_the_usb_3_link_failures() {
        assert_eq!(HUB_PORT_TIMED_OUT, 21);
        assert_eq!(HUB_PORT_WARM_RESET_TIMED_OUT, 22);

        let truncated =
            PortConnectionError::StatusReply(HighSpeedPort::parse(&[0, 0, 0]).unwrap_err());
        let reserved =
            PortConnectionError::StatusReply(HighSpeedPort::parse(&[0, 0, 0x80, 0]).unwrap_err());
        let reserved_link = PortConnectionError::StatusReply(
            SuperSpeedPort::parse(&[0xe0, 0x01, 0, 0]).unwrap_err(),
        );

        for (error, detail) in [
            (truncated, 10),
            (reserved, 11),
            (reserved_link, 15),
            (PortConnectionError::NotPowered, 17),
            (PortConnectionError::ConnectionUnstable, 18),
            (PortConnectionError::ResetTimedOut, 19),
            (PortConnectionError::NotEnabled, 20),
        ] {
            assert_eq!(port_detail(error), detail);
            assert_eq!(port_failure(false, error), (BringUpStep::HubFailed, detail));
        }
        assert_eq!(port_detail(PortConnectionError::WarmResetTimedOut), 22);
        assert_eq!(
            port_failure(false, PortConnectionError::WarmResetTimedOut),
            (BringUpStep::HubFailed, 22)
        );

        assert_eq!(
            port_failure(true, PortConnectionError::WarmResetTimedOut),
            (BringUpStep::HubPortWarmResetTimeout, 22)
        );
        assert_eq!(
            port_failure(true, PortConnectionError::ResetTimedOut),
            (BringUpStep::HubPortHotResetTimeout, 19)
        );
        assert_eq!(
            port_failure(true, PortConnectionError::NotEnabled),
            (BringUpStep::HubPortResetRecoveryFailed, 20)
        );
        for (error, detail) in [
            (truncated, 10),
            (reserved, 11),
            (reserved_link, 15),
            (PortConnectionError::NotPowered, 17),
            (PortConnectionError::ConnectionUnstable, 18),
        ] {
            assert_eq!(port_failure(true, error), (BringUpStep::HubFailed, detail));
        }
    }

    #[test]
    fn the_usb_2_plan_matches_high_speed_port_connection() {
        let port = port(3);
        let descriptor = high_speed_hub();
        let replies = [
            [0x01, 0x01, 0x01, 0x00],
            [0x01, 0x01, 0x00, 0x00],
            [0x03, 0x01, 0x10, 0x00],
        ];
        let mut wrapped = HubPortConnection::new(&descriptor, port);
        let mut bare = HighSpeedPortConnection::new(port);
        let mut next = replies.iter();
        let mut packets = Vec::new();
        let mut waits = Vec::new();
        loop {
            let action = wrapped.action();
            assert_eq!(action, bare.action());
            let reply: &[u8] = match action {
                PortAction::Request(packet) => {
                    packets.push(packet);
                    if packet == get_port_status(port) {
                        next.next().map_or(&[][..], |reply| &reply[..])
                    } else {
                        &[]
                    }
                }
                PortAction::Wait { milliseconds } => {
                    waits.push(milliseconds);
                    &[]
                }
            };
            match (
                wrapped.advance(reply).unwrap(),
                bare.advance(reply).unwrap(),
            ) {
                (HubPortProgress::Continue(a), HighSpeedPortProgress::Continue(b)) => {
                    wrapped = a;
                    bare = b;
                }
                (
                    HubPortProgress::Enabled { speed: a },
                    HighSpeedPortProgress::Enabled { speed: b },
                ) => {
                    assert_eq!((a, b), (Speed::Full, Speed::Full));
                    break;
                }
                _ => panic!("the wrapped and bare USB 2 plans ended differently"),
            }
        }
        assert_eq!(
            packets.as_slice(),
            &[
                get_port_status(port),
                clear_port_change(port, PortChange::Connection),
                get_port_status(port),
                set_port_reset(port),
                get_port_status(port),
                clear_port_change(port, PortChange::Reset),
            ]
        );
        assert_eq!(waits.as_slice(), &[100u16, 10, 250]);
    }

    #[test]
    fn a_super_speed_u3_port_warms_then_hot_resets_and_recovers() {
        let port = port(1);
        let descriptor = super_speed_hub();
        let replies = [
            [0x61, 0x02, 0x01, 0x00],
            [0x61, 0x02, 0x00, 0x00],
            [0x03, 0x02, 0x20, 0x00],
            [0x03, 0x02, 0x10, 0x00],
        ];
        let mut packets = Vec::new();
        let mut waits = Vec::new();
        let end = drive(
            HubPortConnection::new(&descriptor, port),
            &replies,
            &mut packets,
            &mut waits,
        )
        .unwrap();
        assert_eq!(
            end,
            HubPortProgress::Enabled {
                speed: Speed::Super
            }
        );
        assert_eq!(
            packets.as_slice(),
            &[
                get_port_status(port),
                clear_super_speed_port_change(port, SuperSpeedPortChange::Connection),
                get_port_status(port),
                set_port_warm_reset(port),
                get_port_status(port),
                clear_super_speed_port_change(port, SuperSpeedPortChange::WarmReset),
                set_port_reset(port),
                get_port_status(port),
                clear_super_speed_port_change(port, SuperSpeedPortChange::Reset),
            ]
        );
        assert_eq!((packets[3].request, packets[3].value), (3, 28));
        assert_eq!((packets[5].request, packets[5].value), (1, 29));
        assert_eq!((packets[6].request, packets[6].value), (3, 4));
        assert_eq!((packets[8].request, packets[8].value), (1, 20));
        assert_eq!(waits.as_slice(), &[100u16, 10, 10, 250]);
    }

    #[test]
    fn a_super_speed_u0_port_skips_the_warm_reset() {
        let port = port(2);
        let descriptor = super_speed_hub();
        let replies = [
            [0x03, 0x02, 0x01, 0x00],
            [0x03, 0x02, 0x00, 0x00],
            [0x03, 0x02, 0x10, 0x00],
        ];
        let mut packets = Vec::new();
        let mut waits = Vec::new();
        let end = drive(
            HubPortConnection::after_status_change(&descriptor, port),
            &replies,
            &mut packets,
            &mut waits,
        )
        .unwrap();
        assert_eq!(
            end,
            HubPortProgress::Enabled {
                speed: Speed::Super
            }
        );
        assert_eq!(
            packets.as_slice(),
            &[
                get_port_status(port),
                clear_super_speed_port_change(port, SuperSpeedPortChange::Connection),
                get_port_status(port),
                set_port_reset(port),
                get_port_status(port),
                clear_super_speed_port_change(port, SuperSpeedPortChange::Reset),
            ]
        );
        assert!(packets.iter().all(|p| p.value != 28 && p.value != 29));
        assert_eq!(waits.as_slice(), &[100u16, 10, 250]);
    }

    #[test]
    fn port_status_reads_each_generations_power_bit_and_other_change_keeps_the_status() {
        let bit8_only = [0x03, 0x01, 0x00, 0x00];
        let bit9 = [0x03, 0x02, 0x00, 0x00];
        let high = HighSpeedPort::parse(&bit8_only).unwrap();
        let super_bit8 = SuperSpeedPort::parse(&bit8_only).unwrap();
        let super_bit9 = SuperSpeedPort::parse(&bit9).unwrap();
        assert_eq!(super_bit8.link_state(), LinkState::Recovery);
        assert!(HubPortStatus::HighSpeed(high).is_powered());
        assert!(!HubPortStatus::SuperSpeed(super_bit8).is_powered());
        assert!(HubPortStatus::SuperSpeed(super_bit9).is_powered());
        assert!(HubPortStatus::SuperSpeed(super_bit8).is_connected());
        assert!(HubPortStatus::SuperSpeed(super_bit8).is_enabled());

        let descriptor = super_speed_hub();
        let port = port(4);
        let reply = [0x03, 0x02, 0x00, 0x00];
        let mut packets = Vec::new();
        let mut waits = Vec::new();
        let end = drive(
            HubPortConnection::after_status_change(&descriptor, port),
            &[reply],
            &mut packets,
            &mut waits,
        )
        .unwrap();
        assert_eq!(
            end,
            HubPortProgress::OtherChange(HubPortStatus::SuperSpeed(
                SuperSpeedPort::parse(&reply).unwrap()
            ))
        );
        assert_eq!(packets.as_slice(), &[get_port_status(port)]);
        assert!(waits.is_empty());
    }

    #[test]
    fn a_super_speed_port_is_disabled_by_link_state() {
        let port = port(2);
        let high = high_speed_hub();
        let super_speed = super_speed_hub();
        assert_eq!(
            disable_port_request(&high, port),
            Some(clear_port_enable(port))
        );
        assert_eq!(
            disable_port_request(&super_speed, port),
            Some(set_port_link_state(port, LinkState::Disabled).unwrap())
        );
        assert_eq!(
            disable_port_request(&super_speed, port)
                .unwrap()
                .to_le_bytes(),
            [0x23, 3, 5, 0, 2, 4, 0, 0]
        );
        assert_ne!(
            disable_port_request(&super_speed, port),
            Some(clear_port_enable(port))
        );
    }

    #[test]
    fn a_failed_super_speed_port_suspends_only_a_trained_link() {
        let port = port(4);
        let super_speed = super_speed_hub();
        for state in [LinkState::U0, LinkState::U1, LinkState::U2] {
            assert_eq!(
                SuperSpeedPortFailure::from_link_state(Some(state)),
                SuperSpeedPortFailure::Suspend
            );
            let request = port_failure_request(&super_speed, port, Some(state)).unwrap();
            assert_eq!(request.to_le_bytes(), [0x23, 3, 5, 0, 4, 3, 0, 0]);
            assert_eq!(request, set_port_link_state(port, LinkState::U3).unwrap());
        }
        for state in [
            LinkState::U3,
            LinkState::Disabled,
            LinkState::ReceiveDetect,
            LinkState::Inactive,
            LinkState::Polling,
            LinkState::Recovery,
            LinkState::HotReset,
            LinkState::Loopback,
            LinkState::ComplianceMode,
        ] {
            assert_eq!(
                SuperSpeedPortFailure::from_link_state(Some(state)),
                SuperSpeedPortFailure::Leave
            );
            assert_eq!(port_failure_request(&super_speed, port, Some(state)), None);
        }
        assert_eq!(
            SuperSpeedPortFailure::from_link_state(None),
            SuperSpeedPortFailure::Leave
        );
        assert_eq!(port_failure_request(&super_speed, port, None), None);
    }

    #[test]
    fn the_failed_port_path_keeps_usb_2_and_reads_status_only_for_super_speed() {
        let port = port(2);
        let high = high_speed_hub();
        let super_speed = super_speed_hub();
        assert_eq!(port_failure_status_request(&high, port), None);
        assert_eq!(
            port_failure_status_request(&super_speed, port),
            Some(get_port_status(port))
        );
        for link_state in [None, Some(LinkState::U0), Some(LinkState::U3)] {
            assert_eq!(
                port_failure_request(&high, port, link_state),
                Some(clear_port_enable(port))
            );
        }
        assert_eq!(
            port_failure_request(&high, port, None)
                .unwrap()
                .to_le_bytes(),
            [0x23, 1, 1, 0, 2, 0, 0, 0]
        );
    }

    #[test]
    fn a_super_speed_connect_change_from_u3_or_inactive_plans_a_warm_reset() {
        let port = port(1);
        let descriptor = super_speed_hub();
        for status in [[0x61u8, 0x02], [0xc1, 0x02]] {
            let replies = [
                [status[0], status[1], 0x01, 0x00],
                [status[0], status[1], 0x00, 0x00],
                [0x03, 0x02, 0x20, 0x00],
                [0x03, 0x02, 0x10, 0x00],
            ];
            let mut packets = Vec::new();
            let mut waits = Vec::new();
            let end = drive(
                HubPortConnection::after_status_change(&descriptor, port),
                &replies,
                &mut packets,
                &mut waits,
            )
            .unwrap();
            assert_eq!(
                end,
                HubPortProgress::Enabled {
                    speed: Speed::Super
                }
            );
            assert_eq!(packets[3], set_port_warm_reset(port));
            assert_eq!((packets[3].request, packets[3].value), (3, 28));
            assert_eq!(packets[6], set_port_reset(port));
            assert_eq!(waits.as_slice(), &[100u16, 10, 10, 250]);
        }
    }

    #[test]
    fn the_super_speed_status_endpoint_and_slot_context_carry_the_captured_hub_fields() {
        let device = DeviceDescriptor::parse(&SUPER_SPEED_DEVICE_DESCRIPTOR).unwrap();
        let hub = hub_on_bus(Speed::Super, &device, &SUPER_SPEED_HUB_CONFIGURATION).unwrap();
        let descriptor = parse_hub_descriptor(Speed::Super, &SUPER_SPEED_HUB_DESCRIPTOR).unwrap();
        let dequeue = 0x9001;
        let endpoint = hub_status_endpoint_context(&hub, &descriptor, PortSpeed::SUPER, dequeue);
        assert_eq!((endpoint[0] >> 16) & 0xff, 7);
        assert_eq!((endpoint[1] >> 3) & 0x7, EndpointType::InterruptIn as u32);
        assert_eq!(endpoint[1] >> 16, 2);
        assert_eq!(endpoint[2], dequeue as u32);
        assert_eq!(endpoint[3], (dequeue >> 32) as u32);
        assert_eq!(endpoint[4] & 0xffff, 1);
        assert_eq!(endpoint[4] >> 16, 2);

        let dci = context::endpoint_index(hub.endpoint());
        assert_eq!(dci.get(), 3);
        let slot = SlotContext {
            context_entries: dci,
            hub: Some(slot_context_hub(&descriptor)),
            ..SlotContext::on_root_port(PortSpeed::SUPER, PortNumber::new(23).unwrap(), dci)
        };
        let words = slot.double_words();
        assert_eq!((words[0] >> 20) & 0xf, 4);
        assert_eq!((words[0] >> 25) & 1, 0);
        assert_eq!((words[0] >> 26) & 1, 1);
        assert_eq!(words[0] >> 27, 3);
        assert_eq!((words[1] >> 16) & 0xff, 23);
        assert_eq!(words[1] >> 24, 4);
        assert_eq!(words[2], 0);

        // The high-speed hub's think time comes from characteristics 0x00a9: 16 bit times.
        let high = parse_hub_descriptor(Speed::High, &HIGH_SPEED_HUB_DESCRIPTOR).unwrap();
        assert_eq!(high.ports(), 4);
        assert_eq!(high.status_change_bitmap_size_bytes(), 1);
        assert_eq!(hub_power_good_milliseconds(&high), 100);
        let hub = slot_context_hub(&high);
        assert_eq!(hub.port_count, 4);
        assert!(!hub.multiple_transaction_translators);
        assert_eq!(
            hub.think_time,
            TransactionTranslatorThinkTime::SixteenBitTimes
        );
        let slot = SlotContext {
            context_entries: dci,
            hub: Some(hub),
            ..SlotContext::on_root_port(PortSpeed::HIGH, PortNumber::new(2).unwrap(), dci)
        };
        let words = slot.double_words();
        assert_eq!((words[0] >> 26) & 1, 1);
        assert_eq!((words[0] >> 25) & 1, 0);
        assert_eq!(words[1] >> 24, 4);
        assert_eq!((words[2] >> 16) & 0x3, 1);
        assert_eq!(words[2] & 0xffff, 0);
    }

    #[test]
    fn a_slow_child_below_a_high_speed_hub_uses_its_translator_and_a_super_speed_parent_none() {
        let control = context::endpoint_index(0);
        let dci = context::endpoint_index(0x81);
        let high_descriptor =
            parse_hub_descriptor(Speed::High, &HIGH_SPEED_HUB_DESCRIPTOR).unwrap();
        let high_hub = SlotContext {
            context_entries: dci,
            hub: Some(slot_context_hub(&high_descriptor)),
            ..SlotContext::on_root_port(PortSpeed::HIGH, PortNumber::new(2).unwrap(), dci)
        };
        let hub_slot = SlotId::new(1).unwrap();
        for (port_number, speed) in [(3u8, PortSpeed::FULL), (2u8, PortSpeed::LOW)] {
            let child = high_hub
                .behind_hub(hub_slot, port_number, speed, control)
                .unwrap();
            let words = child.double_words();
            assert_eq!(
                words[2] & 0xffff,
                u32::from(hub_slot.get()) | u32::from(port_number) << 8
            );
            assert_eq!(child.route.get(), u32::from(port_number));
            assert_eq!((words[0] >> 25) & 1, 0);
        }

        let super_descriptor =
            parse_hub_descriptor(Speed::Super, &SUPER_SPEED_HUB_DESCRIPTOR).unwrap();
        let super_hub = SlotContext {
            context_entries: dci,
            hub: Some(slot_context_hub(&super_descriptor)),
            ..SlotContext::on_root_port(PortSpeed::SUPER, PortNumber::new(23).unwrap(), dci)
        };
        let child = super_hub
            .behind_hub(hub_slot, 4, PortSpeed::SUPER, control)
            .unwrap();
        let words = child.double_words();
        assert_eq!(words[2], 0);
        assert_eq!((words[0] >> 25) & 1, 0);
    }

    #[test]
    fn port_speed_names_every_bus_speed_and_hub_depth_follows_the_route() {
        assert_eq!(port_speed(Speed::Low), Some(PortSpeed::LOW));
        assert_eq!(port_speed(Speed::Full), Some(PortSpeed::FULL));
        assert_eq!(port_speed(Speed::High), Some(PortSpeed::HIGH));
        assert_eq!(port_speed(Speed::Super), Some(PortSpeed::SUPER));

        let super_descriptor = super_speed_hub();
        let root = RouteString::ROOT;
        let depth_zero = hub_depth_request(&super_descriptor, root).unwrap().unwrap();
        assert_eq!(depth_zero.to_le_bytes(), [0x20, 12, 0, 0, 0, 0, 0, 0]);
        let one_tier = RouteString::new(0x3).unwrap();
        let depth_one = hub_depth_request(&super_descriptor, one_tier)
            .unwrap()
            .unwrap();
        assert_eq!(depth_one, set_hub_depth(1).unwrap());
        assert_eq!(depth_one.to_le_bytes(), [0x20, 12, 1, 0, 0, 0, 0, 0]);
        let five_tiers = RouteString::new(0x1_1111).unwrap();
        assert_eq!(
            hub_depth_request(&super_descriptor, five_tiers),
            Err(five_tiers)
        );

        let high_descriptor = high_speed_hub();
        assert_eq!(hub_depth_request(&high_descriptor, root), Ok(None));
        assert_eq!(hub_depth_request(&high_descriptor, five_tiers), Ok(None));
    }
}
