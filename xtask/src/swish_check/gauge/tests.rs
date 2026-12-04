//! Tests of the gauge filter, `degauge` and the redraw reader.

use super::*;

/// Feed `chunks` through a [`GaugeFilter`] and return what the checks would read, and the gauges.
fn filtered(chunks: &[&str]) -> (String, Vec<(usize, String)>) {
    let mut f = GaugeFilter::default();
    let (mut out, mut gauges) = (String::new(), Vec::new());
    for c in chunks {
        f.feed(c, &mut out, &mut gauges);
    }
    (out, gauges)
}

#[test]
fn the_stack_gauge_is_taken_out_from_between_a_prompt_and_its_echo() {
    // What aarch64 printed on the first run with the gauge in it, which read as no answer.
    let (out, gauges) = filtered(&[
        "  1 2 12\n$   progenitor stack: 22880 of 32768 bytes at peak, 9888 spare\n",
        "echo hello world > gate.txt\n$ ",
    ]);
    assert_eq!(out, "  1 2 12\n$ echo hello world > gate.txt\n$ ");
    assert_eq!(gauges.len(), 1);
    assert_eq!(gauges[0].0, "  1 2 12\n$ ".len());
    assert!(gauges[0].1.starts_with("progenitor stack: 22880"));
}

#[test]
fn a_gauge_split_across_reads_is_held_back_and_never_emitted() {
    // Every split point, because the reader thread's chunks fall wherever the UART's did.
    let whole = "$   progenitor stack: 19000 of 32768 bytes at peak, 13768 spare\nwc\n";
    for cut in 0..whole.len() {
        let mut f = GaugeFilter::default();
        let (mut out, mut gauges) = (String::new(), Vec::new());
        f.feed(&whole[..cut], &mut out, &mut gauges);
        let first = out.clone();
        f.feed(&whole[cut..], &mut out, &mut gauges);
        assert!(
            out.starts_with(&first),
            "emitted text was taken back at cut {cut}"
        );
        assert_eq!(out, "$ wc\n", "cut {cut}");
        assert_eq!(gauges.len(), 1, "cut {cut}");
    }
}

#[test]
fn a_bare_prompt_is_emitted_whole_although_its_space_could_start_a_gauge() {
    let (out, _) = filtered(&["commands: ...\n$ "]);
    assert!(out.ends_with("$ "));
    // The same prompt, read as two chunks, which is how the third local run with the gauge hung.
    let (out, _) = filtered(&["up 00:00:06\n$", " "]);
    assert!(out.ends_with("$ "));
    let (out, gauges) = filtered(&[
        "$  ",
        " progenitor stack: 1 of 2 bytes at peak, 1 spare\n",
        "wc\n",
    ]);
    assert_eq!(out, "$ wc\n");
    assert_eq!(gauges.len(), 1);
}

#[test]
fn a_question_is_emitted_whole_although_its_space_could_start_a_gauge() {
    // `jig`'s owner prompt reaches the UART in 16-byte messages, the last one the space alone,
    // and the gate answers once it reads the whole prompt. A held space would never be released
    // by an answer that waits for it.
    let (out, _) = filtered(&["  grant these and install? [y/N]", " "]);
    assert!(out.ends_with("[y/N] "), "{out:?}");
    // Cut inside `[y/N]`, as std's 16-byte messages cut `approve these delegations? [y/N] `.
    let (out, _) = filtered(&["  approve these delegations? [y/", "N] "]);
    assert!(out.ends_with("[y/N] "), "{out:?}");
    // A gauge spliced in after the prompt is still taken out, by its own two spaces.
    let (out, gauges) = filtered(&[
        "  ask? [y/N] ",
        "  progenitor stack: 1 of 2 bytes at peak, 1 spare\n",
        "y\n",
    ]);
    assert_eq!(out, "  ask? [y/N] y\n");
    assert_eq!(gauges.len(), 1);
}

#[test]
fn degauge_takes_the_kernels_newline_with_a_spliced_gauge() {
    // #1377's riscv64 swish-check of 2026-10-03, verbatim: the stack gauge landed inside the
    // echo of the first line and its newline split the echo.
    let spliced = "$ echo  progenitor sta hck: 20576 of 49152 bytes at peak, 28576 spare\n\
                   ello world | wc\n  1 2 12\n";
    assert_eq!(degauge(spliced), "$ echo hello world | wc\n  1 2 12\n");
}

#[test]
fn a_slot_gauge_after_the_first_prompt_leaves_the_prompt_last() {
    // Milestone 152's swish-check transcript, verbatim but for the chunking: the slot peak
    // settled after the first prompt, and with only the stack gauge filtered the wait for
    // `$ ` saw the slot line after it and timed out.
    let (out, gauges) = filtered(&[
        "status\n$ ",
        "  capability slots: 24 of 32 at peak\n",
        "  progenitor stack: 20600 of 49152 bytes at peak, 28552 spare\n",
    ]);
    assert!(out.ends_with("$ "), "{out:?}");
    assert_eq!(gauges.len(), 2);
}

/// What the gate reads as `line`'s answer, from the UART's chunks, by the path the run takes.
fn answer_as_the_gate_reads(chunks: &[&str], line: &str) -> Option<String> {
    let (out, gauges) = filtered(chunks);
    let out = without_redraws(&out, &gauges);
    swish_check_answer(&out, 0, line).map(|(a, _)| a.to_string())
}

#[test]
fn a_console_redraw_beneath_a_gauge_is_not_read_as_a_second_prompt() {
    // Run 37167978481 (merge_group, 2026-10-04 UTC), aarch64, verbatim but for the chunking:
    // the 250 ms `OP_FLUSH` fell between the last typed character's echo and Enter's, so the
    // console drew a line end, the gauge and the partial line again, and the answer came under it.
    let chunks = [
        "          'quote a whole word'   and   ;  &&  ||   with  echo $?  for the status\n$ ",
        "packages/noteless/0.1.0/noteless",
        "\n  progenitor stack: 23784 of 49152 bytes at peak, 25368 spare\n",
        "$ packages/noteless/0.1.0/noteless",
        "\n  progenitor stack: 24568 of 49152 bytes at peak, 24584 spare\n",
        "  noteless: installed, and carrying no manifest note\n$ ",
    ];
    let answer = answer_as_the_gate_reads(&chunks, "packages/noteless/0.1.0/noteless");
    assert_eq!(
        answer.as_deref().map(str::trim),
        Some("noteless: installed, and carrying no manifest note")
    );
}

#[test]
fn a_redraw_beneath_two_kernel_lines_is_taken_out_once() {
    // Run 37153714653 (pull_request, 2026-10-03 UTC): the slot gauge and the stack gauge were
    // both queued, so one flush wrote both above the redraw, at one offset.
    let chunks = [
        "for the status\n$ packages/noteless/0.1.0/noteless\n",
        "  capability slots: 24 of 32 at peak\n",
        "  progenitor stack: 23784 of 49152 bytes at peak, 25368 spare\n",
        "$ packages/noteless/0.1.0/noteless\n",
        "  noteless: installed, and carrying no manifest note\n$ ",
    ];
    let (out, gauges) = filtered(&chunks);
    assert_eq!(gauges.len(), 2);
    assert_eq!(
        without_redraws(&out, &gauges),
        "for the status\n$ packages/noteless/0.1.0/noteless\n  noteless: installed, and \
         carrying no manifest note\n$ "
    );
}

#[test]
fn a_redraw_of_half_a_line_and_a_gauge_between_two_commands_are_left_alone() {
    // A flush mid-typing redraws a prefix, which the echo then completes; every reader already
    // finds the whole echo in it, so it stays as the terminal showed it.
    let (out, gauges) = filtered(&[
        "$ pack\n  progenitor stack: 1 of 2 bytes at peak, 1 spare\n$ pack",
        "ages/noteless/0.1.0/noteless\n  noteless\n$ ",
    ]);
    assert_eq!(without_redraws(&out, &gauges), out);
    // A gauge at a line start after a silent command is not a redraw: the next line differs.
    let (out, gauges) =
        filtered(&["$ echo hi > f\n  progenitor stack: 1 of 2 bytes at peak, 1 spare\n$ wc < f\n"]);
    assert_eq!(without_redraws(&out, &gauges), out);
}

#[test]
fn text_that_only_starts_like_the_gauge_is_let_through() {
    let (out, gauges) = filtered(&["$ echo   pro", "gress\n"]);
    assert_eq!(out, "$ echo   progress\n");
    assert!(gauges.is_empty());
}

#[test]
fn degauge_recovers_a_command_echo_the_gauge_was_spliced_into() {
    // #1371's CI failure, verbatim: the gauge landed byte by byte inside the echo of
    // `package install`, so neither `GaugeFilter` nor an exact search could find either.
    let spliced = "package   proinstgenitor sall tack: 31528 of 49152 bytes at peak, 17624 spare";
    let cleaned = degauge(spliced);
    assert!(
        cleaned.contains("package install"),
        "gauge was not cleanly separated from its echo: {cleaned:?}"
    );
    assert!(
        !cleaned.contains("progenitor") && !cleaned.contains("stack:"),
        "gauge text survived: {cleaned:?}"
    );
}

#[test]
fn degauge_removes_a_gauge_that_arrives_whole_between_two_lines() {
    // The ordinary case `GaugeFilter` handles live; `degauge`, a second pass at match time,
    // must not mishandle it.
    let text =
        "$ echo hi\nhi\n  progenitor stack: 22880 of 32768 bytes at peak, 9888 spare\n$ wc\n";
    let cleaned = degauge(text);
    // Newline and all, as `GaugeFilter` drops it (the blank line this left was the kernel's).
    assert_eq!(cleaned, "$ echo hi\nhi\n$ wc\n");
    assert!(cleaned.contains("$ wc\n"));
}

#[test]
fn degauge_takes_out_the_capability_slot_gauge_too() {
    let text = "$   capability slots: 17 of 24 at peak\n$ caps\n";
    let cleaned = degauge(text);
    assert!(!cleaned.contains("capability slots"));
    assert!(cleaned.contains("$ caps\n"));
}

#[test]
fn a_gauge_is_billed_to_the_command_whose_prompt_it_followed() {
    let t = "banner\n$ package install greeting\ninstalled\n$ ";
    assert_eq!(gauge_follows(t, t.len()), "package install greeting");
    assert_eq!(gauge_follows("banner\n$ ", 9), "(boot)");
}

#[test]
fn a_gauge_another_line_is_spliced_into_stays_and_fails_the_run() {
    for spliced in [
        // Two lines sent in 16-byte messages, the second's begun between two of the first's.
        "  progenitor stack: 32328 of 573supervision: roo44 bytes at peak, 25016 spare\n",
        // The word the headroom check reads, cut: at byte 64 here, and for the slot gauge not at
        // a message boundary today.
        "  progenitor stack: 53290 of 57344 bytes at peak, 4054 spare, BEsupervision: rooLOW the \
         8192-byte floor in kernel/src/progenitor_stack.rs\n",
        "  capability slots: 45 of 64 at peak, ABOsupervision: rooVE the 44 recorded in \
         kernel/src/capability_object.rs\n",
        // The needle itself cut, which the filter cannot see.
        "  progenitor stasupervision: roock: 53290 of 57344 bytes at peak, 4054 spare, BELOW the \
         8192-byte floor in kernel/src/progenitor_stack.rs\n",
        "  capability slosupervision: roots: 45 of 64 at peak, ABOVE the 44 recorded in \
         kernel/src/capability_object.rs\n",
        // Text after an otherwise whole gauge.
        "  progenitor stack: 1 of 2 bytes at peak, 1 sparex\n",
    ] {
        let raw = format!("{}\n$ wc\n{spliced}$ ", *crate::install::SHELL_BANNER);
        let (out, gauges) = filtered(&[&raw]);
        assert_eq!(out, raw);
        assert!(gauges.is_empty(), "{gauges:?}");
        assert_eq!(gauge_failures(&raw).len(), 1, "{raw:?}");
    }
}

#[test]
fn whole_gauges_and_a_line_still_arriving_are_not_failures() {
    let raw = "$   progenitor stack: 1 of 2 bytes at peak, 1 spare\n\
               \x20 progenitor stack: 2 of 2 bytes at peak, 0 spare, BELOW the 1-byte floor in \
               kernel/src/progenitor_stack.rs\n\
               \x20 capability slots: 1 of 64 at peak\n\
               \x20 capability slots: 45 of 64 at peak, ABOVE the 44 recorded in \
               kernel/src/capability_object.rs\n\
               an ordinary line\n  progenitor stack: 12";
    assert_eq!(gauge_failures(raw), Vec::<String>::new());
    assert_eq!(filtered(&[raw]).1.len(), 4);
}

#[test]
fn a_splice_before_the_shells_banner_fails_only_when_it_reads_an_alarm() {
    // The kernel may write the UART itself there while the console writes it, byte by byte.
    let plain = "nife: handing the system to the userspace progenitor.\n\
                 \x20 capability slo-ts: 3 of 64 at peak\n\
                 \x20 progenitor stack: 1 of 2 byte-s at peak, 1 spare\n";
    let banner = &**crate::install::SHELL_BANNER;
    let before = format!("{plain}{banner}\n$ ");
    assert_eq!(gauge_failures(&before), Vec::<String>::new());
    // The same line a banner later is judged, so it is the place that differs.
    let after = format!("{banner}\n{plain}$ ");
    assert_eq!(gauge_failures(&after).len(), 1);
    let alarm = format!(
        "  capability slots: 45 of 64 at peak, ABO-VE the 44 recorded in \
         kernel/src/capability_object.rs\n{banner}\n$ "
    );
    assert_eq!(gauge_failures(&alarm).len(), 1);
}

#[test]
fn a_flood_line_is_taken_out_only_when_whole() {
    let mut f = GaugeFilter::with_needles(&[FLOOD_NEEDLE], FLOOD_TEMPLATES);
    let (mut out, mut lines) = (String::new(), Vec::new());
    f.feed(
        "$   kernel flood: 7\nhi  kernel flood: 8x\n",
        &mut out,
        &mut lines,
    );
    assert_eq!(out, "$ hi  kernel flood: 8x\n");
    assert_eq!(lines.len(), 1);
}
