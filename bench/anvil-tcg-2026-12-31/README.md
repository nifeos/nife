# anvil under plain TCG, 2026-12-31 (UTC): the EL0 call/reply round trip

Five boots of `NIFE_ACCEL=tcg script/bench --real --release` on anvil, an x86_64 host, with QEMU
11.1.2. The guest is aarch64 under plain TCG on one hart. The tree is `74c9a2fbd9`; its code is that
of `f16d174672`, and the later commit changes only the two baselines' `why` lines.

The table header says `HVF`. That word is the `--real` command's default label; `NIFE_ACCEL=tcg`
made these boots run plain TCG. The guest counter ticks at `cntfrq 62500000`, the `at cntfrq` part
of each log's `probe: cycles_per_tick` line. The figures below are the `ns/iter` column.

## The five boots

Each log holds the load line first, then the boot's output. The load column gives the 1, 5 and 15
minute averages from `/proc/loadavg` before the boot.

| boot | load before boot | `null_system_call` | `ctx_switch` | `ipc_rtt_el0` | `call_reply_el0` |
|---|---|---|---|---|---|
| 1, `nife-bench-1.log` | 27.60 41.03 49.99 | 5379 | 57398 | 148421 | 79387 |
| 2, `nife-bench-2.log` | 26.34 37.54 48.02 | 3955 | 52680 | 124544 | 73780 |
| 3, `nife-bench-3.log` | 24.50 35.11 46.59 | 4885 | 71791 | 155137 | 79175 |
| 4, `nife-bench-4.log` | 23.62 33.46 45.49 | 5999 | 63867 | 142708 | 112714 |
| 5, `nife-bench-5.log` | 25.69 32.22 44.36 | 4460 | 79711 | 147509 | 85136 |

Every log holds a `call_reply_el0` row with `iters` 5000, beside `ipc_rtt_el0`,
`null_system_call` and `ctx_switch`.

| row | median ns/iter | range ns/iter |
|---|---|---|
| `null_system_call` | 4885 | 3955 to 5999 |
| `ctx_switch` | 63867 | 52680 to 79711 |
| `ipc_rtt_el0` | 147509 | 124544 to 155137 |
| `call_reply_el0` | 79387 | 73780 to 112714 |

## The division of the call/reply round trip (emulated)

From the medians:

| part | ns | how |
|---|---|---|
| the three system call entries | 14655 | three times the median `null_system_call` (3 times 4885) |
| the two address-space switches | 54097 | the median `ctx_switch` less two times the median `null_system_call` (63867 minus 2 times 4885); the `ctx_switch` row also pays two yield entries |
| the rest | 10635 | what remains of the median `call_reply_el0` (79387 minus 14655 minus 54097) |

These figures come from the emulator.

## Refused boots

One boot refused its own measurement before these five. Its load line was
`70.68 68.48 58.20 55/2573 1991620` (the 1, 5 and 15 minute averages, then running and total
tasks). Its `ipc_rtt_el0` timed window crossed the 1 Hz bench tick, so the kernel panicked on
`1 preemption tick(s) landed in ipc_rtt_el0's timed window`. The five logs in this directory are the
passing boots.

## Caveats

QEMU emulates the guest on an x86_64 host, so these figures are emulator wall-clock nanoseconds,
comparable only with other TCG runs. This directory claims nothing about another machine. It states
no ratio between a TCG figure and seL4's 96 ns, and it makes no claim to measure the matched
comparison; those wait for nifeos/nife#5589.

## What one system call fewer would save

The number the Revisit of milestone 467 (ReplyRecv fusion: the IPC round trip in two system calls
instead of three) asks for is the recorded HVF `null_system_call`. That figure is 30 ns, with a
range of 27 to 33 ns, from `nifeos/record:notes/arm-plan-under-hvf.md`, 2026-10-21, on patagonia
under HVF. One system call fewer in each round trip would save that number; the TCG
`null_system_call` in the table above is not that saving.
