use super::*;

/// **The ranges parser is total.** The property comes from firmware's device tree, which is the
/// same hostile-input class as a device's configuration space: any byte string at all must come
/// back as an answer or a `None`, never a panic. Three entries cover every branch (the loop is
/// per entry with no state across iterations).
/// Falsification: replayable `crates/machine_discovery/falsifications/pci_host_bridge.verification.the_ranges_parse_is_total.patch`
#[kani::proof]
#[kani::unwind(4)]
fn the_ranges_parse_is_total() {
    let bytes: [u8; 3 * 28] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= bytes.len());
    let _ = memory_window_32_bit(&bytes[..len]);
}
