//! The entry point: bring-up, the one report to the kernel, then the interrupt loop.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by lane/1060-xhci-bench-probe.

use super::*;

user_mode_runtime::program_entry!(start);

pub(super) fn start(arg0: u64, arg1: u64, arg2: u64) -> ! {
    let Some(h) = Handoff::unpack([arg0, arg1, arg2]) else {
        send(
            REPORT,
            report::BRING_UP_FAILED,
            report::failure_report(BringUpStep::BadHandoff, 0, 0),
            arg1,
        );
        exit();
    };
    let mut host = match Host::bring_up(h) {
        Ok(host) => host,
        Err((step, detail)) => {
            send(
                REPORT,
                report::BRING_UP_FAILED,
                report::failure_report(step, 0, detail),
                0,
            );
            exit();
        }
    };
    #[cfg(feature = "xhci_port_probe")]
    host.probe_bring_up();
    let settled = host.settle_ports();
    let connected = host.scan();
    let keyboard = host
        .keyboard
        .and_then(|k| Some((k, host.devices[k.device]?.context)));
    match (keyboard, host.found) {
        (Some((k, at)), Some((vendor, product, speed))) => send(
            REPORT,
            report::KEYBOARD_FOUND,
            report::keyboard_report(at.root_hub_port.get(), speed, vendor, product),
            report::keyboard_route(k.dci.get(), at.route.get()),
        ),
        _ => send(
            REPORT,
            report::NO_KEYBOARD_FOUND,
            report::ports_report(host.capabilities.maximum_ports(), connected, settled),
            host.refused,
        ),
    };

    // **The attach handshake, first and alone**: the progenitor's `SEND_CAPABILITY` waits for this
    // receive, so nothing that could fail goes before it. What arrives is `WRITE` on the line
    // discipline's endpoint, and it is the only destination this program ever names.
    let (_, out, _) = receive_capability(ATTACH);
    // Status reads that completed during the walk: until each is looked at, its hub has no read
    // queued, and no change it makes raises the interrupt this loop waits for.
    host.service(out);

    loop {
        host.arm_repeat();
        interrupt_wait(INTERRUPT);
        // Clear the pending bits before draining, so an event that lands after the drain raises
        // the interrupt again rather than waiting for the next one.
        host.set_reg(
            host.capabilities
                .interrupter(registers::INTERRUPTER_MANAGEMENT_REGISTER),
            registers::INTERRUPTER_MANAGEMENT_ENABLE | registers::INTERRUPTER_MANAGEMENT_PENDING,
        );
        host.set_reg(
            host.op(registers::USB_STATUS_REGISTER),
            registers::STATUS_EVENT_INTERRUPT | registers::STATUS_PORT_CHANGE,
        );
        // The service takes its events off the ring whether the line is acknowledged yet or not,
        // and one that lands after it raises the interrupt again.
        interrupt_acknowledge(INTERRUPT);
        host.service(out);
        host.repeat_held_key(out);
    }
}
