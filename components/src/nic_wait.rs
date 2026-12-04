//! **Waiting for the NIC between polls**, for `net_stack`'s `service_until` and its DHCP bring-up.
//!
//! Name: provisional, the riscv-cpu-net-flake lane, 2026-10-13 (UTC). Moved out of `net_stack.rs`
//! when the wait learned its caller's deadline, because §282 (when a file is split, the parent
//! becomes an index) lets `net_stack.rs` only shrink. Named for what it does.

use core::sync::atomic::{AtomicU64, Ordering};

use network_stack::polled_wait;
use network_stack::receive_trace::WaitDeadline;
use smoltcp::time::Duration;

use super::*;

/// When a polled NIC last handed `net_stack` a frame, on the counter. One server thread reads and
/// writes it; an atomic only because a `static` must be `Sync`.
static LAST_FRAME: AtomicU64 = AtomicU64::new(0);

/// Note that a polled NIC just handed over a frame, which starts [`poll_without_interrupt`]'s
/// tick of looking instead of sleeping.
pub(super) fn frame_taken() {
    LAST_FRAME.store(counter_ticks(), Ordering::Relaxed);
}

/// **Wait for the NIC to need attention again, without stalling smoltcp's timers or the caller's
/// bound.**
///
/// The wait ends at the earliest of a frame, smoltcp's next timer and `deadline_milliseconds` (the caller's
/// bound, on `instant`'s clock), and blocks on the interrupt alone only when neither exists. On the
/// interrupt alone, an exchange waiting on one of smoltcp's own timers (a retransmit whose ACK was
/// dropped) deadlocks, because no frame is coming; without the deadline, a listener nobody connects
/// to never lets `service_until`'s 15 s bound expire. A polled NIC sleeps at most
/// `e1000e_transport::POLL_MILLISECONDS` instead. See nifeos/record:notes/net/the-outbound-gates.md, "The wait ends at the
/// caller's deadline".
pub(super) fn wait_for_nic(
    iface: &mut Interface,
    dev: &mut Nic,
    sockets: &mut SocketSet,
    deadline_milliseconds: Option<i64>,
) {
    let frame_waiting = match &dev.transport {
        // No look at the ring first: a frame that landed since the last cause read has raised a
        // signal the wait takes at once, and a return that skipped it would leave the signal
        // pending to end a later wait with nothing to read.
        NicTransport::Gigabit(nic) if nic.has_interrupt() => None,
        NicTransport::Gigabit(nic) => Some(nic.frame_waiting()),
        NicTransport::DesignWare(nic) => Some(nic.frame_waiting()),
        NicTransport::VirtualIo(_) => None,
    };
    // A polled NIC sleeps at most `e1000e_transport::POLL_MILLISECONDS`, so the caller's bound holds.
    if let Some(frame_waiting) = frame_waiting {
        return poll_without_interrupt(iface, frame_waiting, sockets, &mut dev.trace);
    }
    let at = instant();
    let left = deadline_milliseconds
        .map(|end| Duration::from_millis((end - at.total_millis()).max(0) as u64));
    // The trace names whose deadline the wait's timer is, for the bench's idle window.
    let (delay, deadline) = match (iface.poll_delay(at, sockets), left) {
        (Some(timer), Some(left)) if left < timer => (Some(left), WaitDeadline::Caller),
        (Some(timer), _) => (Some(timer), WaitDeadline::Stack(timer.total_micros())),
        (None, Some(left)) => (Some(left), WaitDeadline::Caller),
        (None, None) => (None, WaitDeadline::None),
    };
    let Some(delay) = delay else {
        let started = receive_trace::microseconds();
        interrupt_wait(INTERRUPT);
        dev.trace.interrupted(started, deadline, false);
        dev.acknowledge_interrupt();
        return;
    };
    // Wait for a frame **or** that deadline, whichever comes first: the notification in `WAKE` is
    // bound to this thread, so `Interrupt::WAIT` ends on either and the hart is idle in between.
    let microseconds = delay.total_micros();
    let ticks = moho_abi::timer::counter_ticks_for(
        microseconds / 1_000_000,
        ((microseconds % 1_000_000) * 1000) as u32,
        counter_hertz(),
    );
    if timer_arm(RETRANSMIT, counter_ticks().saturating_add(ticks), WAKE, 1) == 0 {
        let started = receive_trace::microseconds();
        interrupt_wait(INTERRUPT); // 1: a frame; BOUND: the deadline
        // Whichever ended the wait, leave nothing behind: disarm, and clear a fire that raced the
        // frame, so a stale deadline never ends the next `receive_capability(STACK)` as a bound delivery.
        let fired = timer_cancel(RETRANSMIT) == 0;
        if fired {
            notification_poll(WAKE);
        }
        dev.trace.interrupted(started, deadline, fired);
    } else {
        // No timer granted (a spawner that predates milestone 106): the old yield, so the caller
        // re-polls and smoltcp's timer still fires, at a hart's cost.
        user_mode_runtime::yield_now();
    }
    dev.acknowledge_interrupt();
}

/// **A polled NIC's wait** (milestone 494 (a driver for the network card a PC actually has)): the
/// `e1000e` server's where the kernel routed it no interrupt (a GIC with no ITS, and the PLIC), and
/// since milestone 53 (the board's own peripherals: network and storage on real silicon) radon's
/// Ethernet port's. Neither holds an interrupt there (`kernel/src/user/e1000e_service.rs` says why
/// for the `e1000e`). A frame already waiting returns at once. Within
/// a scheduler tick of the last frame taken, the wait is a yield, because a sleep could not end
/// before that tick and a stream's next segment comes sooner (`network_stack::polled_wait` has
/// the argument and its measurements). After that it sleeps until smoltcp's own deadline or
/// `e1000e_transport::POLL_MILLISECONDS`, whichever is sooner, and the timer rounds that up to a tick. The
/// timer and notification are the same pair the virtio server's retransmit wait uses (slots 5
/// and 6).
fn poll_without_interrupt(
    iface: &mut Interface,
    frame_waiting: bool,
    sockets: &mut SocketSet,
    trace: &mut receive_trace::Trace,
) {
    if frame_waiting {
        return;
    }
    // `counter_hertz`'s discipline: a process that cannot know the tick dies saying so, rather than
    // guessing one and silently paying a tick per round trip again.
    let tick_hertz = user_mode_runtime::tick_hertz()
        .expect("the scheduler tick is unknown: this thread's current-CPU page carries none");
    let tick = counter_hertz() / tick_hertz;
    let due = iface
        .poll_delay(instant(), sockets)
        .map(|d| d.total_micros());
    let microseconds = match polled_wait::next(
        counter_ticks(),
        LAST_FRAME.load(Ordering::Relaxed),
        tick,
        due,
        e1000e_transport::POLL_MILLISECONDS * 1000,
    ) {
        polled_wait::Next::Look => {
            let started = receive_trace::microseconds();
            user_mode_runtime::yield_now();
            trace.yielded(started);
            return;
        }
        polled_wait::Next::SleepMicroseconds(0) => return,
        polled_wait::Next::SleepMicroseconds(microseconds) => microseconds,
    };
    let ticks =
        moho_abi::timer::counter_ticks_for(0, (microseconds * 1000) as u32, counter_hertz());
    let started = receive_trace::microseconds();
    if sleep_until(RETRANSMIT, WAKE, counter_ticks().saturating_add(ticks)) < 0 {
        user_mode_runtime::yield_now();
    }
    trace.slept(started);
}
