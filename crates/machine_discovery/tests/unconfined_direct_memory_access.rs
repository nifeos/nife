//! The owner's opt-in word, the board a proof can name, and the decision between them
//! (`machine_discovery::unconfined_direct_memory_access`).

use machine_discovery::unconfined_direct_memory_access::{
    Board, Driver, Refusal, Verdict, bench_proof_holds, board_from_root_compatible, decide,
    is_bench_proven, line, owner_has_opted_in,
};

/// The proofs the kernel holds today: the GMAC and the SD/MMC host on the VisionFive 2.
const PROOFS: &[(Board, Driver)] = &[
    (Board::VisionFive2, Driver::DesignwareEthernet),
    (Board::VisionFive2, Driver::DesignwareMobileStorage),
];

/// A line with no opt-in word opts in nothing, whatever else it says.
#[test]
fn a_command_line_without_the_word_opts_in_no_driver() {
    let line = b"nife.progenitor=ab nife.base=cd screen-hold";
    for d in Driver::ALL {
        assert!(!owner_has_opted_in(line, d), "{d:?}");
        assert!(!owner_has_opted_in(b"", d), "{d:?}");
    }
}

/// The word names exactly the drivers it lists, in any number of words.
#[test]
fn the_word_opts_in_exactly_the_drivers_it_names() {
    let line = b"nife.base=cd nife.unconfined=designware_ethernet,e1000e\tquiet";
    assert!(owner_has_opted_in(line, Driver::DesignwareEthernet));
    assert!(owner_has_opted_in(line, Driver::E1000e));
    assert!(!owner_has_opted_in(line, Driver::UsbHost));
    assert!(!owner_has_opted_in(line, Driver::NonVolatileMemoryExpress));
    let two = b"nife.unconfined=usb_host nife.unconfined=non_volatile_memory_express";
    assert!(owner_has_opted_in(two, Driver::UsbHost));
    assert!(owner_has_opted_in(two, Driver::NonVolatileMemoryExpress));
    let storage = b"nife.unconfined=designware_mobile_storage,virtual_io_mmio";
    assert!(owner_has_opted_in(storage, Driver::DesignwareMobileStorage));
    assert!(owner_has_opted_in(storage, Driver::VirtualIoMmio));
    assert!(!owner_has_opted_in(storage, Driver::DesignwareEthernet));
}

/// Only a whole entry matches: a prefix, a suffix, a key with no `nife.` and an empty value all
/// opt in nothing.
#[test]
fn only_a_whole_entry_after_the_whole_key_opts_in() {
    for line in [
        &b"nife.unconfined=e1000e_extra"[..],
        b"nife.unconfined=xe1000e",
        b"unconfined=e1000e",
        b"xnife.unconfined=e1000e",
        b"nife.unconfined=",
        b"nife.unconfined",
        b"nife.unconfined= e1000e",
        b"nife.unconfined=E1000E",
    ] {
        assert!(
            !owner_has_opted_in(line, Driver::E1000e),
            "{}",
            String::from_utf8_lossy(line)
        );
    }
}

/// Both of the VisionFive 2's root strings name it; another JH7110 board and QEMU name nothing.
#[test]
fn the_board_comes_from_the_root_compatible() {
    assert_eq!(
        board_from_root_compatible(b"starfive,visionfive-v2\0starfive,jh7110\0"),
        Some(Board::VisionFive2)
    );
    assert_eq!(
        board_from_root_compatible(b"starfive,visionfive-2-v1.3b\0starfive,jh7110\0"),
        Some(Board::VisionFive2)
    );
    assert_eq!(
        board_from_root_compatible(b"starfive,visionfive-2-v1.2a\0starfive,jh7110\0"),
        None
    );
    assert_eq!(board_from_root_compatible(b"starfive,jh7110\0"), None);
    assert_eq!(board_from_root_compatible(b"riscv-virtio\0"), None);
    assert_eq!(board_from_root_compatible(b"linux,dummy-virt\0"), None);
    assert_eq!(board_from_root_compatible(b""), None);
}

/// A proof names one driver on one board; no board carries none.
#[test]
fn a_proof_covers_only_its_own_driver_and_board() {
    for d in [Driver::DesignwareEthernet, Driver::DesignwareMobileStorage] {
        assert!(
            is_bench_proven(PROOFS, Some(Board::VisionFive2), d),
            "{d:?}"
        );
    }
    for d in [
        Driver::UsbHost,
        Driver::E1000e,
        Driver::NonVolatileMemoryExpress,
        Driver::VirtualIoMmio,
    ] {
        assert!(
            !is_bench_proven(PROOFS, Some(Board::VisionFive2), d),
            "{d:?}"
        );
    }
    for d in Driver::ALL {
        assert!(!is_bench_proven(PROOFS, None, d), "{d:?}");
    }
}

/// A virtio-mmio device needs no proof, on any machine or none; every other driver needs its own.
#[test]
fn only_virtual_io_mmio_runs_on_the_owners_word_without_a_proof() {
    for d in Driver::ALL {
        let needs = d != Driver::VirtualIoMmio;
        assert_eq!(d.needs_bench_proof(), needs, "{d:?}");
        assert_eq!(bench_proof_holds(&[], None, d), !needs, "{d:?}");
        assert_eq!(
            bench_proof_holds(&[], Some(Board::VisionFive2), d),
            !needs,
            "{d:?}"
        );
        assert_eq!(
            bench_proof_holds(PROOFS, Some(Board::VisionFive2), d),
            is_bench_proven(PROOFS, Some(Board::VisionFive2), d) || !needs,
            "{d:?}"
        );
    }
}

/// The three cases the ruling names, for every driver: refused without the word, refused with the
/// word and no proof, run with both. A confined device runs on neither.
#[test]
fn every_driver_runs_unconfined_only_with_both_the_proof_and_the_word() {
    for d in Driver::ALL {
        assert_eq!(
            decide(false, true, false),
            Verdict::Refused(Refusal::NoOwnerOptIn),
            "{d:?}"
        );
        assert_eq!(
            decide(false, false, false),
            Verdict::Refused(Refusal::NoOwnerOptIn),
            "{d:?}"
        );
        assert_eq!(
            decide(false, false, true),
            Verdict::Refused(Refusal::NoBenchProof),
            "{d:?}"
        );
        assert_eq!(
            decide(false, true, true),
            Verdict::UnconfinedByOwner,
            "{d:?}"
        );
        for (p, o) in [(false, false), (false, true), (true, false), (true, true)] {
            assert_eq!(decide(true, p, o), Verdict::Confined, "{d:?}");
        }
    }
}

/// The refusal names the device and tells the owner the word; the unconfined line says what the
/// owner accepted; a confined device prints nothing here.
#[test]
fn each_line_names_the_device_and_what_the_owner_may_do() {
    let refused = line(
        Driver::DesignwareEthernet,
        Verdict::Refused(Refusal::NoOwnerOptIn),
    );
    assert_eq!(
        refused.map(|l| l.to_string()).as_deref(),
        Some(
            "network: REFUSED, no IOMMU confines the GMAC; the owner may opt in \
             (nife.unconfined=designware_ethernet)"
        )
    );
    let unproven = line(Driver::UsbHost, Verdict::Refused(Refusal::NoBenchProof)).unwrap();
    assert!(
        unproven
            .to_string()
            .starts_with("usb: REFUSED, no IOMMU confines the USB host")
    );
    let run = line(Driver::NonVolatileMemoryExpress, Verdict::UnconfinedByOwner).unwrap();
    assert!(
        run.to_string()
            .starts_with("disk: UNCONFINED, no IOMMU confines the NVMe controller")
    );
    let card = line(
        Driver::DesignwareMobileStorage,
        Verdict::Refused(Refusal::NoOwnerOptIn),
    );
    assert_eq!(
        card.map(|l| l.to_string()).as_deref(),
        Some(
            "disk: REFUSED, no IOMMU confines the SD/MMC host; the owner may opt in \
             (nife.unconfined=designware_mobile_storage)"
        )
    );
    let mmio = line(
        Driver::VirtualIoMmio,
        Verdict::Refused(Refusal::NoOwnerOptIn),
    );
    assert_eq!(
        mmio.map(|l| l.to_string()).as_deref(),
        Some(
            "virtio: REFUSED, no IOMMU confines the virtio-mmio device; the owner may opt in \
             (nife.unconfined=virtual_io_mmio)"
        )
    );
    for d in Driver::ALL {
        assert!(line(d, Verdict::Confined).is_none());
    }
}

/// The whole table for an image that may be a bench probe: proof, word and probe marker, on a
/// device nothing confines. Only the probe marker changes an answer, and only where the proof is
/// the one thing missing; the owner's word is never waived, and an IOMMU's confinement is never
/// reported as unproven.
#[test]
fn a_probe_image_waives_only_the_proof_and_says_so() {
    use machine_discovery::unconfined_direct_memory_access::decide_in_probe_image as decide_probe;
    for proven in [false, true] {
        for word in [false, true] {
            for probe in [false, true] {
                let want = match (proven, word, probe) {
                    (false, true, true) => Verdict::UnconfinedUnproven,
                    _ => decide(false, proven, word),
                };
                assert_eq!(decide_probe(false, proven, word, probe), want);
            }
        }
    }
    assert_eq!(
        decide_probe(false, false, false, true),
        Verdict::Refused(Refusal::NoOwnerOptIn)
    );
    assert_eq!(
        decide_probe(false, false, true, false),
        Verdict::Refused(Refusal::NoBenchProof)
    );
    assert_eq!(
        decide_probe(false, true, true, true),
        Verdict::UnconfinedByOwner
    );
    for (p, o, probe) in [
        (false, true, true),
        (false, false, true),
        (true, true, true),
    ] {
        assert_eq!(decide_probe(true, p, o, probe), Verdict::Confined);
    }
}

#[test]
fn an_unproven_run_is_logged_as_unproven() {
    let text = line(Driver::UsbHost, Verdict::UnconfinedUnproven)
        .unwrap()
        .to_string();
    assert!(
        text.contains("UNPROVEN") && text.contains("UNCONFINED"),
        "{text}"
    );
}
