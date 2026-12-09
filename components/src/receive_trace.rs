//! **The network bench build's receive trace**: `network_stack::receive_trace`'s distributions,
//! fed from the ring, the transmit token, the poll loop and both waits, and sent to the
//! kernel when a TCP socket closes. Only a build with `NIFE_NETWORK_BENCH_PEER` set traces, which
//! is the image `cargo xtask network-bench` builds; in every other build each hook is an empty
//! function the compiler removes.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by lane/e1000e-rx-latency.

//! # BUGS
//! - A tracing server blocks on its report endpoint at the first TCP close until the kernel reads
//!   it, so the trace build is for the bench boot only, whose kernel reads it after the drain.

use driver_process_contract::network_bench_report::Report;
use network_stack::receive_trace::{Receiver, Text, WaitDeadline, tcp_segment};

use super::*;

/// Whether this build traces: the bench image's, and no other.
pub(crate) const ON: bool = option_env!("NIFE_NETWORK_BENCH_PEER").is_some();

/// The server's slot 0, its report endpoint to the kernel.
const REPORT: u64 = 0;

/// **The server's trace**: the distributions, and whether the connection's first data segment has
/// arrived. `Nic` holds it, so every hook reaches it through the device the server already owns.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/receive-trace-owned.
pub(crate) struct Trace {
    receiver: Receiver,
    /// The trace starts at the first data segment, since the wait for a peer to begin sending
    /// (15 s under QEMU's slirp) is not part of the stream.
    streaming: bool,
}

/// The counter, in microseconds.
pub(crate) fn microseconds() -> u64 {
    if !ON {
        return 0;
    }
    (u128::from(counter_ticks()) * 1_000_000 / u128::from(counter_hertz())) as u64
}

impl Trace {
    /// An empty trace, waiting for a connection's first data segment.
    pub(crate) const fn new() -> Self {
        Self {
            receiver: Receiver::new(),
            streaming: false,
        }
    }

    /// A TCP socket is connecting: the trace waits for its first data segment.
    pub(crate) fn connecting(&mut self) {
        if ON {
            self.streaming = false;
        }
    }

    pub(crate) fn received(&mut self, frame: &[u8]) {
        if !ON {
            return;
        }
        if !self.streaming {
            if !tcp_segment(frame).is_some_and(|s| s.payload_length_bytes > 0) {
                return;
            }
            self.streaming = true;
            self.receiver = Receiver::new();
        }
        self.receiver.received(microseconds(), frame);
    }

    pub(crate) fn transmitted(&mut self, frame: &[u8]) {
        if ON {
            self.receiver.transmitted(microseconds(), frame);
        }
    }

    pub(crate) fn polled(&mut self, started: u64) {
        if ON {
            self.receiver.polled(started, microseconds());
        }
    }

    pub(crate) fn yielded(&mut self, started: u64) {
        if ON {
            self.receiver.waited(true, started, microseconds());
        }
    }

    pub(crate) fn slept(&mut self, started: u64) {
        if ON {
            self.receiver.waited(false, started, microseconds());
        }
    }

    /// A wait on the NIC's interrupt, begun at `started` and armed to end at `deadline` too, has
    /// ended; `timer_fired` says whether that deadline's timer had fired by then.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/1181-e1000e-receives-by-interrupt.
    pub(crate) fn interrupted(&mut self, started: u64, deadline: WaitDeadline, timer_fired: bool) {
        if ON {
            self.receiver
                .waited_on_interrupt(started, microseconds(), deadline, timer_fired);
        }
    }

    pub(crate) fn requested(&mut self) -> u64 {
        let now = microseconds();
        if ON {
            self.receiver.requested(now);
        }
        now
    }

    pub(crate) fn replied(&mut self, asked: u64) {
        if ON {
            self.receiver.replied(asked, microseconds());
        }
    }

    /// A TCP socket closed: send the summary to the kernel, one text report at a time. The send
    /// blocks until the kernel takes each report.
    pub(crate) fn closed(&mut self) {
        if !ON {
            return;
        }
        let mut text = Text::<4096>::new();
        let _ = self.receiver.write_summary(microseconds(), &mut text);
        for r in Report::text(text.as_bytes()) {
            let [a, b, c] = r.pack();
            send(REPORT, a, b, c);
        }
        let [a, b, c] = Report::End {
            server_follows: false,
        }
        .pack();
        send(REPORT, a, b, c);
    }
}
