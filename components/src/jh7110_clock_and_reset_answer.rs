//! **The JH7110 clock and reset server's reply to one request**, on the wire
//! `jh7110_clock_and_reset_contract` defines (§320 (the JH7110 clock and reset wire)): the
//! dispatch `jh7110_clock_and_reset` runs for each call, kept here so host tests drive it against
//! fake windows. The device table and its walk are `jh7110_clock_and_reset_devices`'s; this module
//! adds only the wire's words.
//!
//! Name: provisional, minted 2026-12-12 (UTC) by lane/clock-and-reset-devices-leaves.

use jh7110_clock_and_reset_contract::{self as wire, Status, Summary};
use jh7110_clock_and_reset_devices::{Device, RateRefusal, Windows};
use moho_abi::served_versions::ServedVersions;

/// **Answer one request on the wire** from the device `badge` names: reply word 0's status and
/// reply word 1. A server's whole dispatch, in the order the wire gives: a badge that names no
/// device it serves gets [`Status::UnknownDevice`], an operation it does not serve
/// [`Status::UnknownOperation`], and a request setting a bit its operation gives no meaning
/// [`Status::MalformedRequest`], each before anything is read or stored.
///
/// Name: provisional.
pub fn answer(
    windows: &mut impl Windows,
    badge: u64,
    w0: u64,
    w1: u64,
    poll_limit: u32,
) -> (Status, u64) {
    let Some(device) = Device::at(badge).filter(|d| d.is_served_by(windows)) else {
        return (Status::UnknownDevice, 0);
    };
    let operation = wire::operation(w0);
    if !matches!(
        operation,
        wire::VERSION_QUERY | wire::BRING_UP | wire::READ_CLOCK | wire::READ_RESET | wire::SET_RATE
    ) {
        return (Status::UnknownOperation, 0);
    }
    if !wire::is_well_formed(w0, w1) {
        return (Status::MalformedRequest, 0);
    }
    let index = wire::index(w0);
    let out_of_range = (Status::IndexOutOfRange, 0);
    match operation {
        wire::VERSION_QUERY => (
            Status::Done,
            ServedVersions::current_only(wire::VERSION).word(),
        ),
        wire::BRING_UP => {
            let c = device.bring_up(windows, poll_limit);
            let summary = Summary {
                clocks_in_plan: c.clocks_in_plan,
                clocks_running: c.clocks_running,
                resets_in_plan: c.resets_in_plan,
                resets_released: c.resets_released,
                already_up: c.already_up,
                refused: c.refused,
            };
            (summary.status(), summary.pack())
        }
        wire::READ_CLOCK => device
            .read_clock(windows, index)
            .map_or(out_of_range, |word| (Status::Done, u64::from(word))),
        wire::READ_RESET => device
            .read_reset(windows, index)
            .map_or(out_of_range, |released| (Status::Done, u64::from(released))),
        _ => match device.set_rate(windows, w1) {
            Ok(rate) => (Status::Done, rate.hertz),
            Err(RateRefusal::NoRatedClock) => (Status::NoRatedClock, 0),
            Err(RateRefusal::NoRateAtOrBelow) => (Status::NoRateAtOrBelow, 0),
        },
    }
}

#[cfg(all(test, not(target_os = "none")))]
mod tests;
