//! The workload of milestone 37 (RedoxFS crash consistency), as `ext4_oracle_crash` runs it through
//! `rsext4`, written once as data: the guest runs these operations through Linux system calls and
//! the host derives from the same list every state a crash may leave.
//!
//! The model is `ext4_oracle_crash`'s: `S(p)` is the state after the first `p` operations, and an
//! overwrite caught with its data landed and its commit not (the new bytes, or a leading part of
//! them, under the old size) counts as real, which Linux's `data=ordered` mode allows. So does a
//! shrinking truncate caught in flight: ext4 writes the zeroed tail of the last block that stays
//! (ordered with the transaction, as `ext4_block_zero_eof` does) before the commit that shrinks
//! the size, so the file may read as the new bytes followed by zeros, still at the old length.
//!
//! Name: provisional, minted 2026-11-29 (UTC) by lane/997-linux-lying-device. calef names files.

/// The names the workload touches, in the order a [`State`] holds them.
pub(super) const NAMES: [&str; 4] = ["motd", "scratch", "made", "renamed"];

/// The bytes of `motd` and `scratch` before the first operation, those of `ext4_oracle_crash`.
pub(super) const MOTD: &[u8] = b"rsext4 wrote this volume and e2fsprogs judges it\n";
pub(super) const PLACEHOLDER: &[u8] = b"(placeholder overwritten by the crash test)";

/// One name's observable state: its bytes and its user attributes, sorted by name.
pub(super) type Entry = (Vec<u8>, Vec<(String, Vec<u8>)>);
/// Every name in [`NAMES`] and its entry, or `None` if it does not exist.
pub(super) type State = Vec<Option<Entry>>;

/// A tagged, position-dependent payload, byte for byte `ext4_oracle_crash`'s: a stale, shifted or
/// misplaced block cannot match one by accident.
pub(super) fn tagged(tag: u8, length: usize) -> Vec<u8> {
    let mut v = vec![0u8; length];
    let mut x = 0x243f_6a88_85a3_08d3u64 ^ u64::from(tag);
    for b in v.iter_mut() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = x as u8;
    }
    v[..8].copy_from_slice(b"CRK997__");
    v[7] = tag;
    v
}

/// One operation of the workload. Each is followed by a `sync`.
pub(super) enum Op {
    /// Write `data` at offset 0 of the file `name`.
    Write { name: &'static str, data: Vec<u8> },
    /// Truncate the file `name` to `length` bytes.
    Truncate { name: &'static str, length: usize },
    /// Create the empty regular file `name`, mode 0644.
    Create { name: &'static str },
    /// Rename `from` to `to`.
    Rename {
        from: &'static str,
        to: &'static str,
    },
    /// Set the attribute `attribute` of `name` to `value`.
    SetAttribute {
        name: &'static str,
        attribute: &'static str,
        value: Vec<u8>,
    },
    /// Remove the attribute `attribute` of `name`.
    RemoveAttribute {
        name: &'static str,
        attribute: &'static str,
    },
}

/// The twelve operations, in `ext4_oracle_crash`'s order: overwrites, a truncate, a create, a
/// 160 KiB write, a shrink, a rename, and attributes interleaved with a write to the same file.
pub(super) fn operations() -> Vec<Op> {
    vec![
        Op::Write {
            name: "scratch",
            data: tagged(b'1', 64),
        },
        Op::Write {
            name: "scratch",
            data: tagged(b'2', 61),
        },
        Op::Truncate {
            name: "scratch",
            length: 61,
        },
        Op::Create { name: "made" },
        Op::Write {
            name: "made",
            data: tagged(b'5', 160 * 1024),
        },
        Op::Truncate {
            name: "made",
            length: 100 * 1024,
        },
        Op::Write {
            name: "scratch",
            data: tagged(b'7', 200),
        },
        Op::Rename {
            from: "made",
            to: "renamed",
        },
        Op::SetAttribute {
            name: "scratch",
            attribute: "user.DOSATTRIB",
            value: b"0x20".to_vec(),
        },
        Op::Write {
            name: "scratch",
            data: tagged(b'a', 300),
        },
        Op::SetAttribute {
            name: "scratch",
            attribute: "user.com.apple.FinderInfo",
            value: vec![7u8; 32],
        },
        Op::RemoveAttribute {
            name: "scratch",
            attribute: "user.DOSATTRIB",
        },
    ]
}

fn slot(name: &str) -> usize {
    NAMES
        .iter()
        .position(|n| *n == name)
        .expect("a name the workload touches")
}

/// The states a crash may leave: `states[p]` is `S(p)`, and `in_place` holds the operations caught
/// in flight (an overwrite caught in place, or a shrinking truncate whose zeroed tail landed before
/// its size), each with the `p` of the `S(p)` it grows from.
pub(super) struct Model {
    pub(super) states: Vec<State>,
    pub(super) in_place: Vec<(usize, State)>,
}

impl Model {
    /// Where `state` falls in the workload: the `p` of the `S(p)` it is or grows from, and whether
    /// it is an overwrite caught in place.
    pub(super) fn place(&self, state: &State) -> Option<(usize, bool)> {
        if let Some(p) = self.states.iter().position(|s| s == state) {
            return Some((p, false));
        }
        self.in_place
            .iter()
            .find(|(_, s)| s == state)
            .map(|(p, _)| (*p, true))
    }

    /// Every 4,096-byte block a file of the workload holds in some state the model allows, the
    /// last one of a file padded with zeros: what a data block write carries.
    pub(super) fn data_blocks(&self) -> std::collections::HashSet<Vec<u8>> {
        let mut out = std::collections::HashSet::new();
        let all = self
            .states
            .iter()
            .chain(self.in_place.iter().map(|(_, s)| s));
        for state in all {
            for (bytes, _) in state.iter().flatten() {
                for chunk in bytes.chunks(4096) {
                    let mut block = chunk.to_vec();
                    block.resize(4096, 0);
                    out.insert(block);
                }
            }
        }
        out
    }
}

/// A shrinking truncate to `length` caught after the zeroed tail of its last block landed and
/// before the size commit: the bytes to `length`, zeros to the end of that block (or of the
/// file), the old bytes beyond it, and the old size. `None` when the truncate grows the file or
/// leaves it as it was.
fn truncate_in_flight(now: &State, slot: usize, length: usize) -> Option<State> {
    let old = &now[slot].as_ref()?.0;
    if length >= old.len() {
        return None;
    }
    let end = length.next_multiple_of(4096).min(old.len());
    let mut state = now.clone();
    state[slot].as_mut()?.0[length..end].fill(0);
    (state != *now).then_some(state)
}

/// The model, from the operations: the initial state, then each operation's change.
pub(super) fn model() -> Model {
    let mut now: State = vec![
        Some((MOTD.to_vec(), vec![])),
        Some((PLACEHOLDER.to_vec(), vec![])),
        None,
        None,
    ];
    let mut states = vec![now.clone()];
    let mut in_place = Vec::new();
    for op in operations() {
        match op {
            Op::Write { name, data } => {
                let s = slot(name);
                let p = states.len() - 1;
                for k in 1..=data.len() {
                    let mut state = now.clone();
                    let (bytes, _) = state[s].as_mut().unwrap();
                    let n = k.min(bytes.len());
                    bytes[..n].copy_from_slice(&data[..n]);
                    if state != now && !in_place.iter().any(|(_, x)| *x == state) {
                        in_place.push((p, state));
                    }
                }
                let bytes = &mut now[s].as_mut().unwrap().0;
                if bytes.len() < data.len() {
                    bytes.resize(data.len(), 0);
                }
                bytes[..data.len()].copy_from_slice(&data);
            }
            Op::Truncate { name, length } => {
                let s = slot(name);
                let p = states.len() - 1;
                if let Some(state) = truncate_in_flight(&now, s, length)
                    && !in_place.iter().any(|(_, x)| *x == state)
                {
                    in_place.push((p, state));
                }
                now[s].as_mut().unwrap().0.resize(length, 0);
            }
            Op::Create { name } => now[slot(name)] = Some((vec![], vec![])),
            Op::Rename { from, to } => now[slot(to)] = now[slot(from)].take(),
            Op::SetAttribute {
                name,
                attribute,
                value,
            } => {
                let attributes = &mut now[slot(name)].as_mut().unwrap().1;
                attributes.retain(|(n, _)| n != attribute);
                attributes.push((attribute.into(), value));
                attributes.sort();
            }
            Op::RemoveAttribute { name, attribute } => {
                now[slot(name)]
                    .as_mut()
                    .unwrap()
                    .1
                    .retain(|(n, _)| n != attribute);
            }
        }
        states.push(now.clone());
    }
    assert_eq!(states.len(), 13, "twelve operations plus the initial state");
    for w in states.windows(2) {
        assert_ne!(
            w[0], w[1],
            "an operation that changed nothing proves nothing"
        );
    }
    Model { states, in_place }
}

/// How many bytes of `got` differ from `want`, counting each byte of the longer one past the
/// shorter as different.
fn bytes_apart(got: &[u8], want: &[u8]) -> usize {
    got.iter().zip(want).filter(|(a, b)| a != b).count() + got.len().abs_diff(want.len())
}

/// How `state` differs from the model state it is closest to, for a report line. Closeness is the
/// number of names that differ, then the number of bytes that differ, so a state one byte away
/// is named before one that differs everywhere (a tie on names alone once named `S(0)` for every
/// wrong point). The candidates are every `S(p)` and every state caught in flight.
pub(super) fn nearest(state: &State, model: &Model) -> String {
    let differences = |s: &State| -> (Vec<String>, usize) {
        let mut out = Vec::new();
        let mut apart = 0;
        for ((name, got), want) in NAMES.iter().zip(state).zip(s) {
            match (got, want) {
                (None, None) => {}
                (Some(_), None) => out.push(format!("{name} exists")),
                (None, Some(_)) => out.push(format!("{name} is missing")),
                (Some((bytes, attributes)), Some((want_bytes, want_attributes))) => {
                    if bytes != want_bytes {
                        let count = bytes_apart(bytes, want_bytes);
                        apart += count;
                        let at = bytes.iter().zip(want_bytes).position(|(a, b)| a != b);
                        out.push(format!(
                            "{name} holds {} bytes, want {}; {count} bytes differ, first at {at:?}",
                            bytes.len(),
                            want_bytes.len()
                        ));
                    }
                    if attributes != want_attributes {
                        let names: Vec<&str> = attributes.iter().map(|(n, _)| n.as_str()).collect();
                        out.push(format!("{name} has attributes {names:?}"));
                    }
                }
            }
        }
        (out, apart)
    };
    let candidates = model
        .states
        .iter()
        .enumerate()
        .map(|(p, s)| (format!("S({p})"), s))
        .chain(
            model
                .in_place
                .iter()
                .map(|(p, s)| (format!("S({p}) caught in flight"), s)),
        );
    let (label, d, _) = candidates
        .map(|(label, s)| {
            let (d, apart) = differences(s);
            (label, d, apart)
        })
        .min_by_key(|(_, d, apart)| (d.len(), *apart))
        .unwrap();
    format!("nearest {label}: {}", d.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The state a crash leaves when it cuts operation 3, `Truncate scratch 61`, after the zeroed
    /// tail landed and before the size commit: the 61 bytes of write 2, then zeros to 64.
    fn cut_truncate() -> State {
        let m = model();
        let mut got = m.states[2].clone();
        got[1].as_mut().unwrap().0[61..].fill(0);
        got
    }

    #[test]
    fn a_truncate_cut_midway_is_a_state_of_the_model() {
        let m = model();
        let got = cut_truncate();
        assert_eq!(got[1].as_ref().unwrap().0.len(), 64);
        assert_eq!(m.place(&got), Some((2, true)));
    }

    #[test]
    fn a_truncate_cut_midway_does_not_excuse_other_bytes() {
        let m = model();
        let mut got = cut_truncate();
        got[1].as_mut().unwrap().0[10] ^= 1;
        assert_eq!(m.place(&got), None);
        let mut got = cut_truncate();
        got[1].as_mut().unwrap().0[62] = 1;
        assert_eq!(m.place(&got), None);
    }

    #[test]
    fn nearest_names_the_state_the_files_are_closest_to() {
        let m = model();
        let mut got = cut_truncate();
        got[1].as_mut().unwrap().0[10] ^= 1;
        let line = nearest(&got, &m);
        assert!(line.starts_with("nearest S(2) caught in flight:"), "{line}");
        let mut got = m.states[5].clone();
        got[1].as_mut().unwrap().0[0] ^= 1;
        let line = nearest(&got, &m);
        assert!(line.starts_with("nearest S(5):"), "{line}");
    }
}
