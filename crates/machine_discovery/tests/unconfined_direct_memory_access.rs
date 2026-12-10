//! The owner's opt-in word, the board a proof can name, and the decision between them
//! (`machine_discovery::unconfined_direct_memory_access`).

use machine_discovery::unconfined_direct_memory_access::{
    BENCH_BUILD_MARKER, Board, Driver, Refusal, Verdict, bench_proof_holds,
    board_from_root_compatible, carries_bench_build_marker, decide, driver_named, is_bench_proven,
    is_bench_proven_or_under_test, line, owner_has_opted_in,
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

/// Every driver's word names that driver, and nothing else names one: not a prefix, not a longer
/// word, not the empty word.
#[test]
fn every_word_names_its_driver_and_no_other_word_names_one() {
    for d in Driver::ALL {
        assert_eq!(driver_named(d.word().as_bytes()), Some(d), "{d:?}");
    }
    for word in [
        &b""[..],
        b"usb",
        b"usb_host_",
        b"e1000",
        b"E1000E",
        b"usb_host,e1000e",
    ] {
        assert_eq!(driver_named(word), None, "{word:?}");
    }
}

/// A bench build's driver under test counts as proven on a board a proof can name, and nowhere
/// else; every other driver keeps the table's answer, and a build with no driver under test is
/// the table alone.
#[test]
fn the_driver_under_test_is_proven_only_on_a_known_board() {
    let board = Some(Board::VisionFive2);
    assert!(is_bench_proven_or_under_test(
        PROOFS,
        Some(Driver::UsbHost),
        board,
        Driver::UsbHost
    ));
    assert!(!is_bench_proven_or_under_test(
        PROOFS,
        Some(Driver::UsbHost),
        None,
        Driver::UsbHost
    ));
    assert!(!is_bench_proven_or_under_test(
        PROOFS,
        Some(Driver::UsbHost),
        board,
        Driver::E1000e
    ));
    for d in Driver::ALL {
        for b in [None, board] {
            assert_eq!(
                is_bench_proven_or_under_test(PROOFS, None, b, d),
                bench_proof_holds(PROOFS, b, d),
                "{d:?} {b:?}"
            );
        }
    }
}

/// The release check finds the marker wherever it sits in an image, and an image without it
/// passes, including one holding a prefix of it.
#[test]
fn the_release_check_finds_the_bench_build_marker() {
    let mut image = vec![0u8; 64];
    assert!(!carries_bench_build_marker(&image));
    image.extend_from_slice(&BENCH_BUILD_MARKER.as_bytes()[..BENCH_BUILD_MARKER.len() - 1]);
    assert!(!carries_bench_build_marker(&image));
    image.extend_from_slice(BENCH_BUILD_MARKER.as_bytes());
    image.extend_from_slice(b"usb_host\0");
    assert!(carries_bench_build_marker(&image));
    assert!(!carries_bench_build_marker(b""));
}
