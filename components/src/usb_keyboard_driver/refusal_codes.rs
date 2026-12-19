//! What a refused descriptor, hub or port is called in the bring-up report's detail word.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by lane/1060-xhci-bench-probe.

use super::*;

/// A refused configuration as one report word: 1 to 3, 7 for a configuration read short of its total length, and 15 for a refusal this driver does not
/// know.
pub(super) fn descriptor_code(r: DescriptorError) -> u32 {
    match r {
        DescriptorError::Truncated => 1,
        DescriptorError::NotThatDescriptor => 2,
        DescriptorError::Malformed { .. } => 3,
        DescriptorError::Incomplete { .. } => 7,
        _ => 15,
    }
}

/// Why a configuration had no boot keyboard, as one report word: a refused configuration as
/// [`descriptor_code`] says, then 4 to 6.
pub(super) fn boot_keyboard_code(r: BootKeyboardError) -> u32 {
    match r {
        BootKeyboardError::Descriptor(d) => descriptor_code(d),
        BootKeyboardError::NoBootKeyboard => 4,
        BootKeyboardError::NoInterruptIn { .. } => 5,
        BootKeyboardError::PacketTooSmall { .. } => 6,
        _ => 15,
    }
}

/// Why a hub was refused, as one report word: a refused configuration as [`descriptor_code`]
/// says, then 9, 14 and 16. `configure_hub` returns the USB 3 hub refusal with 8;
/// [`status_code`] holds 10 and 11.
pub(super) fn hub_code(r: HubError) -> u32 {
    match r {
        HubError::Descriptor(d) => descriptor_code(d),
        HubError::NoPorts => 9,
        HubError::NoHub => 14,
        HubError::NoInterruptIn { .. } => 16,
        _ => 15,
    }
}

/// Why a hub's status reply was refused, as one report word: 10 or 11, beside [`hub_code`]'s.
pub(super) fn status_code(r: StatusReplyError) -> u32 {
    match r {
        StatusReplyError::Truncated { .. } => 10,
        StatusReplyError::ReservedBits { .. } => 11,
        _ => 15,
    }
}

/// Why a hub port could not be brought up, as one report word: a refused status as
/// [`status_code`] says, then 17 to 20.
pub(super) fn port_code(r: PortConnectionError) -> u32 {
    match r {
        PortConnectionError::StatusReply(r) => status_code(r),
        PortConnectionError::NotPowered => 17,
        PortConnectionError::ConnectionUnstable => 18,
        PortConnectionError::ResetTimedOut => 19,
        PortConnectionError::NotEnabled => 20,
        _ => 15,
    }
}
