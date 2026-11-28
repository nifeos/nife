# xenon, 2026-11-28 (UTC): the I219 cabled run

One boot of the `network_bench` kernel on xenon's I219-LM (`8086:15e3`), cabled to a switch, run by
[notes/e1000e/the-i219-cabled-run.md](https://github.com/nifeos/record/blob/main/notes/e1000e/the-i219-cabled-run.md).
It is the boot that `e1000e_service::PCH_PROVEN_ON_SILICON` cites.

| item | value |
|---|---|
| nife commit | `4c86f224b39e1c36225aa04e8715b602ba2b49a0` |
| image SHA-256 | `812730dbe71d3569e5dcc7a24f40caa4c24060ebb2adbacfa27744775da16619` |
| booted | about 03:44 UTC |
| log | `i219-cabled-run.log`, SHA-256 `c9e0b784faa726f31ff0a3c0cee269efc415a57e6665ac9becdc68ca6be8935c` |
| verdict | `LEASED-AND-MEASURED`, 104857600 bytes in 22.200 s = 37.785 Mbit/s |

The log is the serial console as captured, with no line changed or removed. It keeps the NIC's MAC
address and the private LAN addresses it printed. Unit-specific details of the bench are kept
off-tree by the maintainers.

The peer, `192.168.8.155:9494`, was the peer host's Wi-Fi interface, so the stream crossed a
router and a radio hop before it reached xenon's cable. The rate is that path's and says nothing
about the I219's ceiling. What the run proves is the PCH path itself: link up at 1000 Mbit/s full
duplex, a lease, and a transfer with 0 CRC errors and 0 missed frames.

## The receive trace run

A boot of the same NIC and cabling with the receive trace that
`crates/network_stack/src/receive_trace.rs` keeps, to find where the received stream's time goes.
The image was built locally from two pull requests' heads merged together. That merge commit is
not on any branch.

| item | value |
|---|---|
| nife commits | `eac7e71692906e60829ee3abbf937c777001cbe1` (#4167) merged with `3fc302d36d076581b6ff89f7e0fe8c266ef491a8` (#4168) |
| image SHA-256 | begins `bf0fc0a7`; the rest was not recorded |
| booted | about 18:00 UTC |
| log | `receive-trace-run.log`, SHA-256 `f9b9190985a5de2f6fbd39fb1492c6753895d00be4f4271b37c68726358f24f7` |
| verdict | `LEASED-AND-MEASURED`, 104857600 bytes in 23.167 s = 36.208 Mbit/s |

The log starts with the last two lines of an earlier boot; the measured boot starts at line 3. It
is otherwise as captured, with the same addresses kept.

Its peer was the same Wi-Fi address as the cabled run's, so its rate is not the I219's ceiling
either. A capture on the peer's wired adapter during a later run on that address saw no packets,
which confirms the path. The receive-side figures below hold whatever the path: they time the
stack against frames as they arrived.

What it shows:

- Nearly all of the 23.1 s is about 16,000 pauses of 128 us to 8 ms, about 1.4 ms on average,
  each between bursts of about 4.5 segments that arrive 8 to 15 us apart, which is wire speed.
- Each pause starts at an acknowledgment the stack has just sent (`ack->data`), while the
  window it advertised still had 8 KiB or more of room (`room`).
- The stack is not where the time goes: no timed sleep, all but 447 of 38 million yields under
  2 us, about 2 us of poll work per frame, and RDTR and RADV at 0.

So something past this machine's stack holds each burst until about 1.4 ms after the
acknowledgment leaves it. With a Wi-Fi hop in the path, the radio is the likeliest place; from
this side it cannot be told apart from a sender holding back.
