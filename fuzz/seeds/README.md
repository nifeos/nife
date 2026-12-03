# Fuzz seeds

Inputs a fuzz target starts from, committed on purpose. See [notes/fuzzing.md](https://github.com/nifeos/record/blob/main/notes/fuzzing.md)
for the whole discipline; this file is the part a reader meets when they open the directory and find
almost nothing in it.

**Almost nothing is the point.** A fuzzer starting from `[]` spends its first minutes rediscovering
that a device tree begins `d0 0d fe ed`, which with a sixty-second CI budget means it never gets past
the magic check. So seeds matter. But the seeds this project needs mostly **already exist in the
tree**, committed for their own reasons and tested by their own tests:

| Target | Seeds from | What they are |
|---|---|---|
| `globally_unique_identifier_partition_table` | `crates/globally_unique_identifier_partition_table/tests/fixtures/` | two real disks, formatted by `sgdisk` and by Apple's Disk Utility |
| `device_tree_patch_initial_ramdisk` | `crates/machine_discovery/tests/fixtures/`, and here | the same three device trees; and `no_root_node.dtb`, the input that found a tree accepted with no root node, which `crates/device_tree_patch/tests/fuzz_seed.rs` holds refused |
| `machine_description_from_device_tree` | `crates/machine_discovery/tests/fixtures/` | the real and hand-built device trees the CPU, ISA, PLIC, interrupt and JH7110 tests read |
| `acpi_firmware_tables` | here | eight table bodies, each behind a selector byte: four IVRS, a GTDT, an SPCR, and two FADT readings. `make-acpi-tables.py` beside the directory rebuilds them, and `crates/machine_discovery/tests/fuzz_seed.rs` holds each to decoding |
| `http_response_feed` | here | two responses, a `200` with a body and a bare `404`; the first byte of each is the read size the target splits at |
| `capability_manifest_note_decode` | here | fourteen descriptors the crate encodes: version 1, 2 and 3 manifests (up to eight zones, and the longest zone), a scope, and verb tables; `crates/capability_manifest_note/tests/fuzz_seed.rs` holds them to the encoders and regenerates them |
| `package_index_text` | here | seven small files: valid stand-in indexes (`<stem> sha256:<hex>`, with and without locations and a root name), the rebinding case from the sixth outsider pass with a public and a private resolution after a NUL, private and non-canonical hosts, an image's sources text, and a row of versions |
| `grant_plan_line` | here | a manifest selector byte, a holdings selector byte, then a line (the target's own comment says what each selector bit picks): an option with a file operand and an output redirection, a two-stage pipeline with a diagnostics redirection, both quote forms with an input redirection, a memory grant with a pattern and a directory operand, an unclosed quote, and a redirection on an empty line |
| `video_terminal_feed` | here, written by `make-video-terminal-seeds.py` | three header bytes (grid size, two cuts) then a stream: hand-written colors, cursor motion, alternate screen, scroll regions, UTF-8, string sequences and ripgrep-style output, and the output halves of two recordings from `crates/video_terminal/recordings` |
| `block_roster_read`, `block_roster_write` | `fuzz/seeds/` in the pinned `moho_abi` checkout | `moho_abi`'s own targets, run from that checkout; its `fuzz/seeds/README.md` says what each seed is |
| `nifefs_roundtrip` | nothing | the input is a *structure*, not bytes; the fuzzer builds file sets from scratch and reaches the interesting shapes immediately |

`script/fuzz` passes those fixture directories to libFuzzer as read-only corpora. Copying them here
would make a second copy of bytes that already have one, and a second copy drifts.

## What does not go here

**The working corpus.** libFuzzer writes every input that reaches a new edge into
`fuzz/corpus/<target>/`, which grows without limit and is machine-specific. Gitignored.

**Crash artifacts.** When a target finds a crash, the input becomes a host test in the crate that
owns the bug, where it runs in milliseconds forever and where a reader meets it next to the code.
the `device_tree_blob` package's `tests/hostile.rs` is the worked example. A hand-built blob with a docstring saying what
it attacks is worth more than a 7,642-byte file named after its SHA-1.
