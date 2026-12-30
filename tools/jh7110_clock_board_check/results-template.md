# jh7110_clock board check: results

| id | measure | value | criterion | verdict |
|---|---|---|---|---|
| R1 | crate commit the payload was built against | _ | 40 hex digits | _ |
| R2 | model (1 means the QEMU rehearsal) | _ | 0 on the board | _ |
| R3 | nife commit the payload was built from | _ | 40 hex digits | _ |
| R4 | timebase in hertz, and whether the device tree gave it | _ | from_tree=1 | _ |
| R5 | board compatible, first string of the root compatible list | _ | recorded, not unknown | _ |
| R6 | firmware version, if the tree names one | _ | recorded (unknown allowed) | _ |
| R7 | the run reached its end record | _ | complete=1 | _ |
| R8 | how the payload was loaded: the boot script's `payload came from`, or typed at the prompt | _ | recorded | _ |
| R9 | how the board came up before this run (cold power-on, or what) | _ | recorded | _ |
| W1 | windows printed with fallback bases | _ | all 9 windows | _ |
| P1 | PMU powered PD_ISP (bit 5): status word before and after | _ | on=1 after | _ |
| P2 | ISP window answers after power-on | _ | at least one clock word neither zero nor all ones | _ |
| P3 | PMU powered PD_VOUT (bit 4): status word before and after | _ | on=1 after | _ |
| P4 | VOUT window answers after power-on | _ | at least one clock word neither zero nor all ones | _ |
| G1 | gmac0 bring-up 1, from a gated start (issue 32) | _ | 8 steps taken, was_already_up=0 | _ |
| G2 | gmac0 teardown (issue 33) | _ | 8 steps taken, was_already_down=0 | _ |
| G3 | gmac0 bring-up 2, after the teardown (issue 33) | _ | 8 steps taken, was_already_up=0 | _ |
| G4 | gmac0 readbacks after the two bring-ups: every clock enabled, every reset released | _ | 16 records, all in the up state | _ |
| G5 | gmac0 readbacks after the teardown: every clock gated, every reset asserted | _ | 8 records, all in the down state | _ |
| S1 | SD/MMC slot 0 bring-up, from a gated start (issue 32) | _ | 3 steps taken, up readbacks | _ |
| S2 | SD/MMC slot 1 bring-up, from a gated start (issue 32) | _ | 3 steps taken, up readbacks | _ |
| S3 | PCIe system bring-up, from a gated start (issue 32) | _ | 2 steps taken, up readbacks | _ |
| I1 | ISP system bring-up 1 over SYS, from a gated start (issue 49) | _ | 6 steps taken, up readbacks | _ |
| I2 | VOUT system bring-up 1 over SYS, from a gated start (issue 49) | _ | 7 steps taken, up readbacks | _ |
| I3 | camera receiver bring-up 1 over the ISP window, from a gated start (issue 49) | _ | 11 steps taken, up readbacks | _ |
| I4 | display controller bring-up 1 over the VOUT window, from a gated start (issue 49) | _ | 8 steps taken, up readbacks | _ |
| I5 | camera receiver teardown over the ISP window (issue 33) | _ | 11 steps taken, down readbacks | _ |
| I6 | ISP system teardown over SYS (issue 33) | _ | 5 steps taken (network-on-chip reset left released), down readbacks | _ |
| I7 | display controller teardown over the VOUT window (issue 33) | _ | 8 steps taken, down readbacks | _ |
| I8 | VOUT system teardown over SYS (issue 33) | _ | 7 steps taken, down readbacks | _ |
| I9 | ISP system bring-up 2 over SYS, after the teardown (issue 33) | _ | 6 steps taken, up readbacks | _ |
| I10 | VOUT system bring-up 2 over SYS, after the teardown (issue 33) | _ | 7 steps taken, up readbacks | _ |
| I11 | camera receiver bring-up 2 over the ISP window, after the teardown (issue 33) | _ | 11 steps taken, up readbacks | _ |
| I12 | display controller bring-up 2 over the VOUT window, after the teardown (issue 33) | _ | 8 steps taken, up readbacks | _ |
| N1 | ISP ungated dividers bit 31 (clocks 0, 1, 7: DOM4_APB_FUNC, MIPI_RX0_PXL, VIN_SYS) | _ | bit31=0 each | _ |
| N2 | ISP no-gate readings printed for clocks 0-5, 7, 12 | _ | 8 readings | _ |
| N3 | VOUT ungated divider bit 31 (clock 1: DC8200_PIX) | _ | bit31=0 | _ |
| N4 | VOUT no-gate readings printed for clocks 0-3 | _ | 4 readings | _ |
| D1 | camera receiver first word at 0x1980_0000 | _ | neither zero nor all ones | _ |
| D2 | display controller first word at 0x2940_0000 | _ | neither zero nor all ones | _ |
| T1 | PLL2 rate computed from its syscon words (issue 36) | _ | greater than zero | _ |
| T2 | clocks priced by clock_hertz with the oscillator and PLL2 supplied (issue 36) | _ | at least 3 of the 14 candidates (SYS 5, 6, 7, 8, 9, 11; ISP 0, 1, 6, 8; VOUT 0, 1, 4, 5; SYS 4 and 121 when the `clock_rate_probe` feature is built) | _ |
| T3 | every rate or rate_error record carries the raw word, divider and mux | _ | all priced records carry all three fields, with 14 records, or 16 when the `begin` record reports the `clock_rate_probe` feature | _ |
| E1 | walk refusals (plan_error records) | _ | none | _ |
| E2 | refused readbacks and gated starts that fell short | _ | none | _ |
| A1 | walk writes logged as access records | _ | at least one, count recorded | _ |
