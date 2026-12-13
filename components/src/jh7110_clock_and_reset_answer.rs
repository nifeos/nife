//! **The JH7110 clock and reset server's reply to one request**, on the wire
//! `moho_abi::jh7110_clock_and_reset` defines (§320 (the JH7110 clock and reset wire)): the
//! dispatch `jh7110_clock_and_reset` runs for each call, kept here so host tests drive it against
//! fake windows. The device table and its walk are `jh7110_clock_and_reset_devices`'s; this module
//! adds only the wire's words.
//!
//! Name: provisional, minted 2026-12-12 (UTC) by lane/clock-and-reset-devices-leaves.

use jh7110_clock_and_reset_devices::{Device, RateRefusal, Windows};
use moho_abi::jh7110_clock_and_reset::{self as wire, Request, Status, Summary};
use moho_abi::served_versions::ServedVersions;

/// **Answer one request on the wire** from the device `badge` names: reply word 0's status and
/// reply word 1. A server's whole dispatch, in the order the wire gives: a badge that names no
/// device it serves gets [`Status::UNKNOWN_DEVICE`], an operation it does not serve
/// [`Status::UNKNOWN_OPERATION`], and a request setting a bit its operation gives no meaning
/// [`Status::MALFORMED_REQUEST`], each before anything is read or stored.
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
        return (Status::UNKNOWN_DEVICE, 0);
    };
    let request = match Request::decode(w0, w1) {
        Ok(request) => request,
        Err(refusal) => return (refusal.status(), 0),
    };
    let out_of_range = (Status::INDEX_OUT_OF_RANGE, 0);
    match request {
        Request::VersionQuery => (
            Status::DONE,
            ServedVersions::current_only(wire::VERSION).word(),
        ),
        Request::BringUp => {
            let c = device.bring_up(windows, poll_limit);
            let summary = Summary {
                clocks_in_plan: c.clocks_in_plan,
                clocks_running: c.clocks_running,
                resets_in_plan: c.resets_in_plan,
                resets_released: c.resets_released,
                already_up: c.already_up,
                refused: c.refused,
            };
            (summary.status(), summary.word())
        }
        Request::ReadClock { index } => device
            .read_clock(windows, index)
            .map_or(out_of_range, |word| (Status::DONE, u64::from(word))),
        Request::ReadReset { index } => device
            .read_reset(windows, index)
            .map_or(out_of_range, |released| (Status::DONE, u64::from(released))),
        Request::SetRate { most_hertz } => match device.set_rate(windows, most_hertz) {
            Ok(rate) => (Status::DONE, rate.hertz),
            Err(RateRefusal::NoRatedClock) => (Status::NO_RATED_CLOCK, 0),
            Err(RateRefusal::NoRateAtOrBelow) => (Status::NO_RATE_AT_OR_BELOW, 0),
        },
        // An operation a later version of the module adds, which this server does not serve yet.
        _ => (Status::UNKNOWN_OPERATION, 0),
    }
}

#[cfg(all(test, not(target_os = "none")))]
mod tests;
