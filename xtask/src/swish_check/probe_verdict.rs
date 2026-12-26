//! **What a probe's boot must show**: the verdicts only a probe run reaches, read from the
//! console of its one boot (the panic, lost-reschedule and restart probes) or the leg's (the flood
//! probes). `swish_check_boot` calls them; the rest of the transcript checks stay beside it.
//!
//! Name: provisional, minted 2026-12-09 (UTC) by lane/file-service-restart-probe-readback.

use std::sync::Mutex;
use std::time::Instant;

use super::*;

/// **The panic probe's verdict**: the probe's message reached the UART, and the panic handler's
/// with it, counting the flood lines before it.
pub(super) fn panic_probe_verdict(arch: &str, console: &Console, failed: &mut Vec<String>) {
    if console.wait_after(0, "kernel log panic probe", 120) {
        let raw_now = console.raw.lock().expect("transcript lock").clone();
        let (whole, spliced) = flood_counts(&raw_now);
        eprintln!(
            "swish-check ({arch}): panic probe: the panic reached the UART with the log \
             service attached; {whole} whole flood lines before it, {spliced} spliced"
        );
        if !raw_now.contains("[PANIC]") {
            failed.push("the probe's message arrived without the panic handler's".into());
        }
    } else {
        failed.push("the panic probe never reached the UART".to_string());
    }
}

/// **The lost-reschedule probe's verdict**: the kernel said it lost a reschedule, and the stall
/// report reached the UART within [`LOST_RESCHEDULE_REPORT_SECONDS`], naming a stranded thread and
/// followed by a whole thread dump.
pub(super) fn lost_reschedule_verdict(arch: &str, console: &Console, failed: &mut Vec<String>) {
    if !console.wait_after(
        0,
        "lost_reschedule_test: dropping",
        SWISH_CHECK_BOOT_SECONDS,
    ) {
        failed.push(format!(
            "no reschedule was lost within {SWISH_CHECK_BOOT_SECONDS}s: the probe's kernel never \
             placed a thread on another core"
        ));
        return;
    }
    let lost = Instant::now();
    if !console.wait_after(0, "STALL: core", LOST_RESCHEDULE_REPORT_SECONDS) {
        failed.push(format!(
            "no stall report within {LOST_RESCHEDULE_REPORT_SECONDS}s of the lost reschedule"
        ));
        return;
    }
    let reported = lost.elapsed();
    if !console.wait_after(0, "  stranded: tid=", 30) {
        failed.push("the stall report named no stranded thread".into());
        return;
    }
    if !console.wait_after(0, "--- end thread dump ---", 30) {
        failed.push("the stall report printed but its thread dump never finished".into());
        return;
    }
    eprintln!(
        "swish-check ({arch}): lost reschedule: the stall report printed {:.1}s after the first \
         lost reschedule, and its thread dump finished",
        reported.as_secs_f64()
    );
}

/// What the progenitor says when a supervised program is ready. Spelled here rather than imported,
/// as [`JOB_DID_NOT_RUN`] is: a phrase is enough for a transcript.
const SUPERVISED_READY: &str = "supervision: a supervised program is ready";

/// **A restart probe's verdict**: a program reported ready after `crashing_line`, which only a
/// rebuilt one does.
/// That the read after it answered is the script's own check. The death report is not required:
/// it races the kernel's own fault lines on the console and can arrive cut in pieces, while the
/// rebuild cannot happen without it. A failure line when the ready report is missing.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
pub(super) fn restart_failure(transcript: &str, crashing_line: &str) -> Option<String> {
    let Some(at) = transcript.find(crashing_line) else {
        return Some(format!("the restart probe never ran {crashing_line:?}"));
    };
    (!transcript[at..].contains(SUPERVISED_READY)).then(|| {
        format!(
            "the program that died was not rebuilt: no {SUPERVISED_READY:?} after {crashing_line:?}"
        )
    })
}

/// **The fault probe's verdict** (nifeos/nife#4772): exactly two kernel kills, one for each
/// faulting line, both after [`FAULT_RELAY_LINE`]. Passes when both lines ran and each has one
/// line holding the kill report's first two tokens, in order, with none before the first.
/// Failures: a line never ran; a line with no kill after it; a kill before the first line, or a
/// different number of kills in all. The child's fault sentence, its `failed` and the prompt's
/// answer are the script's wanted phrases, read by `answer_failures`.
///
/// Name: provisional, minted 2026-12-13 (UTC) by lane/swish-check-fault-relay.
pub(super) fn fault_relay_failure(transcript: &str) -> Option<String> {
    let Some(at) = transcript.find(FAULT_RELAY_LINE) else {
        return Some(format!("the fault probe never ran {FAULT_RELAY_LINE:?}"));
    };
    let Some(stage_at) = transcript.find(FAULTING_STAGE_LINE) else {
        return Some(format!(
            "the fault probe never ran the held head stage line {FAULTING_STAGE_LINE:?}"
        ));
    };
    let kills: Vec<(usize, &str)> = transcript
        .lines()
        .scan(0usize, |offset, line| {
            let start = *offset;
            *offset += line.len() + 1;
            Some((start, line))
        })
        .filter(|(_, line)| {
            line.find(KERNEL_FAULT_TOKENS[0])
                .is_some_and(|first| line[first..].contains(KERNEL_FAULT_TOKENS[1]))
        })
        .collect();
    let before = kills.iter().filter(|(start, _)| *start < at).count();
    let first = kills
        .iter()
        .filter(|(start, _)| *start >= at && *start < stage_at)
        .count();
    let second = kills.iter().filter(|(start, _)| *start >= stage_at).count();
    if first != 1 || second != 1 || before > 0 || kills.len() != 2 {
        let extra = if before > 0 {
            kills.first().map(|(_, line)| line.trim_end())
        } else if first > 1 {
            kills
                .iter()
                .filter(|(start, _)| *start >= at && *start < stage_at)
                .nth(1)
                .map(|(_, line)| line.trim_end())
        } else if second > 1 {
            kills
                .iter()
                .filter(|(start, _)| *start >= stage_at)
                .nth(1)
                .map(|(_, line)| line.trim_end())
        } else {
            None
        };
        let mut failure = format!(
            "the fault probe's held job and held head stage did not both fault: the boot killed \
             {} user threads ({} after the redirected job, {} after the held head stage); the \
             fault probe expects exactly two, one for each faulting line",
            kills.len(),
            first,
            second
        );
        if let Some(extra) = extra {
            failure.push_str(&format!(": {extra:?}"));
        }
        return Some(failure);
    }
    None
}

/// **Milestone 342's flood verdict** (milestone 342 (the kernel and the `console` server drive one
/// UART from two address spaces, and nothing arbitrates)): every kernel flood line on a line of its
/// own, or, for the detached control, how many were not. `None` when no flood probe is running.
pub(super) fn flood_failure(arch: &str, raw: &Mutex<String>) -> Option<String> {
    if !matches!(probe(), Probe::Flood | Probe::FloodDetached) {
        return None;
    }
    let (whole, spliced) = flood_counts(&raw.lock().expect("transcript lock"));
    eprintln!(
        "swish-check ({arch}): flood: {whole} kernel lines whole, {spliced} spliced into \
         other output{}",
        if probe() == Probe::FloodDetached {
            " (the detached control: the kernel printing for itself, as before milestone 342)"
        } else {
            ""
        }
    );
    (probe() == Probe::Flood && (spliced > 0 || whole == 0)).then(|| {
        format!(
            "the flood spliced {spliced} kernel lines into other output ({whole} whole); with \
             the log service attached it must splice none"
        )
    })
}

#[cfg(test)]
mod tests;
