//! **The name resolver, end to end, and the grant that bounds what a client may ask** (milestone 384
//! (in a capability system the resolver is a grant); §248 (the name resolver is its own confined
//! program)).
//!
//! The kernel plays the spawner. It starts `net_stack` over the `e1000e`, which every runner
//! attaches (milestone 494 (a driver for the network card a PC actually has)), so one module serves
//! all three architectures; then `domain_name_resolver` as its client, and
//! `name_resolver_test_client` holding nothing of the resolver but a badge granted `nife.test`. The
//! client reports a reply for each name in `fixture::CASES`, and this file judges them. The name
//! server is `helpers/name-server-peer` at 10.0.2.9:53, over TCP: slirp forwards nothing else.

//! # What a pass is not
//!
//! A claim about the UDP path. The resolver's UDP exchange is the same `Query` bytes and the same
//! `accept`, proved on the host in the `domain_name_stub_resolver` crate (`partsfoundry/domain_name_stub_resolver`); a UDP name server a test owned
//! would have to bind a host port (nifeos/record:notes/name-resolution.md, "Why DNS over TCP in the test").

use domain_name_resolution_contract::{
    MAXIMUM_GRANTS, MAXIMUM_IPV4_ADDRESSES, Outcome, Refusal, control_answer, endowment,
    forget_message, grant_messages, status,
};
use domain_name_resolution_fixture::{self as fixture, CASES};

use super::*;
use crate::capability_object::{
    Rights, memory_region_lending_capability, rendezvous_capability, rendezvous_capability_badged,
};
use crate::sched::RendezvousId;
use crate::user::holding::Holding;

/// The badge the granted client's capability carries, and the one the second client's carries,
/// which nobody grants anything.
const GRANTED: u32 = 0x384;
const UNGRANTED: u32 = 0x385;

/// Budget pages: each program mints at most two pages and pays for their page tables, and the
/// resolver maps up to `MAXIMUM_GRANTS` client pages besides.
const BUDGET_PAGES: u64 = 16;
/// Extra stack pages for the client, the margin `network_time_client` gets.
const CLIENT_STACK_PAGES: u64 = 3;
/// Extra stack pages for the resolver. Measured rather than chosen: with three, the debug build
/// faulted below its stack on its first resolve (2026-10-06 UTC, aarch64), because an unoptimized
/// `Query::accept` and the `Name`s around it keep several 256-byte copies live at once.
const RESOLVER_STACK_PAGES: u64 = 8;
/// The larger of the two, which sizes the one array `stack_pages` fills.
const STACK_PAGES_MAXIMUM: usize = RESOLVER_STACK_PAGES as usize;

/// Bounded by wall clock, as `ntp_tests`' is, so a client that never reports fails with a sentence
/// rather than the 60 s watchdog. Twenty seconds, because one case is a TCP connection to a host
/// process slirp starts, and the slowest leg is riscv64 under TCG.
fn wait_for(mut cond: impl FnMut() -> bool) -> bool {
    let deadline = crate::arch::timer::now() + 20 * crate::arch::timer::frequency();
    while crate::arch::timer::now() < deadline {
        if cond() {
            return true;
        }
        crate::sched::yield_now();
    }
    cond()
}

fn image(name: &str) -> &'static [u8] {
    program(name).unwrap_or_else(|| panic!("no {name} program in the initial ramdisk"))
}

/// The entropy service's request endpoint, from whichever source this machine has: virtio-rng on
/// the two `virt` boards, the instruction on x86_64's `q35`. The first `ensure` is handed the
/// service's readiness report and must drain it, or the service parks in its own startup
/// (`ntp_tests`' `machine_has_no_entropy` has the story).
pub(super) fn entropy() -> Option<RendezvousId> {
    let image = image("entropy");
    for bus in [entropy_service::Bus::Pci, entropy_service::Bus::Instruction] {
        if let Some(w) = entropy_service::ensure(image, bus) {
            if let Some(report) = w.wait_for_ready() {
                assert_eq!(
                    report[0],
                    moho_abi::entropy::READY,
                    "the entropy service did not come up (it reported {:#x})",
                    report[0],
                );
            }
            return Some(w.request);
        }
    }
    None
}

/// `pages` zeroed pages below the stack top, from a region `held` hands back once the program is
/// dead. The array is the largest size; only the first `pages` entries are mappings.
fn stack_pages(pages: u64, held: &mut Holding) -> [Mapping; STACK_PAGES_MAXIMUM] {
    let region = crate::memory_region::create(pages).expect("no stack region");
    let mut maps = [Mapping {
        va: 0,
        phys: 0,
        flags: Flags::user_data(),
    }; STACK_PAGES_MAXIMUM];
    for (k, m) in maps.iter_mut().take(pages as usize).enumerate() {
        m.phys = crate::memory_region::retype_page(region).expect("no stack page");
        m.va = USER_STACK_VA - (k as u64 + 1) * FRAME_BYTES;
    }
    held.add_region_after_death(region);
    maps
}

/// **Start the resolver on `stack`**, told to ask `fixture::SERVER` on port 53 over TCP. Returns its
/// endpoint, from a region of its own in `held`: the resolver blocks there between requests, and
/// reclaiming that region is what wakes it to die at release. It holds its own address space at
/// `endowment::OWN_SPACE_SLOT`, as the progenitor's resolver does, so a forget can unmap.
pub(super) fn start_resolver(
    stack: RendezvousId,
    entropy: RendezvousId,
    held: &mut Holding,
) -> RendezvousId {
    let region = crate::memory_region::create(1).expect("no endpoint region for the resolver");
    let service = crate::sched::create_rendezvous_from(region).expect("no resolver endpoint");
    let budget = crate::memory_region::create(BUDGET_PAGES).expect("no untyped for the resolver");
    let maps = stack_pages(RESOLVER_STACK_PAGES, held);
    let image = image("domain_name_resolver");
    let tid = crate::sched::spawn(move || {
        run_with_own_space(
            image,
            Spawn {
                arg0: endowment::server(fixture::SERVER),
                arg1: endowment::port_and_transport(
                    domain_name_stub_resolver::PORT,
                    endowment::TRANSPORT_TCP,
                ),
                // Unused since the resolver's sockets became capabilities (§255 (each socket is its
                // own capability)).
                arg2: 0,
                grants: &[
                    rendezvous_capability(service, Rights::READ), // slot 0: grants and requests
                    rendezvous_capability(stack, Rights::WRITE),  // slot 1: the network
                    memory_region_lending_capability(budget),     // slot 2: the pages
                    rendezvous_capability(entropy, Rights::WRITE), // slot 3: transaction ids
                ],
                maps: &maps[..RESOLVER_STACK_PAGES as usize],
                windows: &[],
            },
            endowment::OWN_SPACE_SLOT, // slot 4: its own space, for a forget's UNMAP
        )
    })
    .expect("could not spawn domain_name_resolver");
    held.add_thread(tid);
    held.add_region(region);
    held.add_region_after_death(budget);
    service
}

/// Play the spawner's half of a grant: the messages, through the unbadged capability (a kernel
/// `SEND` carries badge 0).
pub(super) fn grant(service: RendezvousId, badge: u32, zone: &str) {
    for (w0, w1) in grant_messages(badge, zone.as_bytes()).expect("a grantable zone") {
        crate::sched::ipc_send(service, [w0, w1, 0]);
    }
}

/// Play the spawner's half of a forget, once `badge`'s client has ended.
pub(super) fn forget(service: RendezvousId, badge: u32) {
    let (w0, w1) = forget_message(badge).expect("a forgettable badge");
    crate::sched::ipc_send(service, [w0, w1, 0]);
}

/// Spawn the test client holding `badge` on the resolver and, if `stack` is given, the network.
/// Returns its report endpoint.
fn start_client(
    service: RendezvousId,
    badge: u32,
    stack: Option<RendezvousId>,
    held: &mut Holding,
) -> RendezvousId {
    let region = crate::memory_region::create(1).expect("no endpoint region for the client");
    let report = crate::sched::create_rendezvous_from(region).expect("no client report endpoint");
    let budget = crate::memory_region::create(BUDGET_PAGES).expect("no untyped for the client");
    let maps = stack_pages(CLIENT_STACK_PAGES, held);
    let image = image("name_resolver_test_client");
    let tid = crate::sched::spawn(move || {
        let grants = [
            rendezvous_capability(report, Rights::WRITE), // slot 0
            rendezvous_capability_badged(service, Rights::WRITE, badge as u64), // slot 1
            memory_region_lending_capability(budget),     // slot 2
            rendezvous_capability(stack.unwrap_or(report), Rights::WRITE), // slot 3
        ];
        run(
            image,
            Spawn {
                arg0: if stack.is_some() {
                    fixture::WITH_NETWORK
                } else {
                    0
                },
                arg1: 0,
                arg2: 0,
                // No stack, no slot 3: the client is then a program that cannot reach the network
                // at all, rather than one holding a capability it was told not to use.
                grants: if stack.is_some() {
                    &grants[..]
                } else {
                    &grants[..3]
                },
                maps: &maps[..CLIENT_STACK_PAGES as usize],
                windows: &[],
            },
        )
    })
    .expect("could not spawn name_resolver_test_client");
    held.add_thread(tid);
    held.add_region(region);
    held.add_region_after_death(budget);
    report
}

/// The client's next report, or a failure that says which case it was stuck on.
fn next_report(report: RendezvousId, expecting: usize) -> [u64; 3] {
    assert!(
        wait_for(|| crate::sched::rendezvous_waiting_senders(report) > 0),
        "the test client never reported case {expecting}: it, the resolver or the stack is blocked",
    );
    let m = crate::sched::ipc_receive(report);
    assert_ne!(
        m[0],
        u64::MAX,
        "the test client could not attach its page to the resolver"
    );
    assert_eq!(
        m[0], expecting as u64,
        "the test client reported out of order"
    );
    [m[0], m[1], m[2]]
}

/// **A client granted `nife.test` gets exactly what the zone's name server says, refuses every lie
/// for its own reason, is denied every name outside the zone without a query, and connects to what
/// it resolved; a client with no grant gets nothing.**
///
/// First half, milestone 384's gate: a confined resolver (stack and entropy endpoints), a client
/// holding a stack endpoint and a badged one to it, and the badge's zone deciding what it may ask.
/// `example.com` and `evilnife.test` get `DENIED`, not the peer's `REFUSED` (`SERVER_ERROR`), so
/// "never asked" shows. Second half, the confinement claim: an ungranted badge is denied all names.
///
/// Falsification: replayable `system_tests/falsifications/user.name_resolver_tests.a_granted_client_resolves_inside_its_zone_and_nothing_outside_it.patch`
#[test_case]
fn a_granted_client_resolves_inside_its_zone_and_nothing_outside_it() {
    let Some(entropy) = entropy() else {
        crate::testing::skip!(
            "no entropy source on this machine, and the resolver asks nothing without one"
        );
    };
    let mut w = wired_or_skip!(e1000e_service::start_net_server(
        image("net_stack"),
        socket_contract::NO_PORT_GRANT,
    ));
    // The lease, drained so `net_stack` enters its serve loop. Its second word is the name server
    // DHCP named (slirp's 10.0.2.3, which forwards to the host's resolver); the resolver here is
    // pointed at the runners' own peer instead, because that is the zone the cases are written
    // against. Which server to ask is the spawner's decision either way.
    let [_lease, nameserver, ..] = crate::sched::ipc_receive(w.report);
    assert_eq!(
        socket_contract::lease::Ipv4::decode(nameserver)
            .ok()
            .map(|address| address.octets()),
        Some([10, 0, 2, 3]),
        "the lease did not name slirp's name server, so a spawner would have nothing to hand on",
    );

    let service = start_resolver(w.stack, entropy, &mut w.held);
    grant(service, GRANTED, fixture::ZONE);
    let report = start_client(service, GRANTED, Some(w.stack), &mut w.held);

    for (i, case) in CASES.iter().enumerate() {
        let [_, word, address] = next_report(report, i);
        let got = Outcome::from_word(word)
            .unwrap_or_else(|| panic!("{}: the resolve call failed with {word:#x}", case.name));
        assert_eq!(
            (got.status, got.detail),
            (case.status, case.detail),
            "{}: the resolver answered status {} detail {} (domain_name_resolution_contract::status)",
            case.name,
            got.status,
            got.detail,
        );
        if case.status == status::OK {
            // A reply of nine addresses is cut to the eight the client's page holds.
            let count = if case.name == fixture::CROWDED {
                MAXIMUM_IPV4_ADDRESSES
            } else {
                1
            };
            assert_eq!(usize::from(got.count), count, "{}: addresses", case.name);
            assert_eq!(
                endowment::server_octets(address),
                fixture::SERVER,
                "{}: resolved to the wrong address",
                case.name,
            );
        }
    }
    let [_, echo, _] = next_report(report, CASES.len());
    assert_eq!(
        echo,
        fixture::ECHO_OK,
        "the client resolved packages.nife.test and could not connect to it (verdict {echo})",
    );

    let report = start_client(service, UNGRANTED, None, &mut w.held);
    for (i, case) in CASES.iter().enumerate() {
        let [_, word, _] = next_report(report, i);
        assert_eq!(
            Outcome::from_word(word).map(|o| o.status),
            Some(status::DENIED),
            "{}: a client with no grant was not denied (reply {word:#x})",
            case.name,
        );
    }
    let [_, echo, _] = next_report(report, CASES.len());
    assert_eq!(echo, fixture::ECHO_SKIPPED);

    w.held
        .release_or_fail("net_stack, domain_name_resolver and its clients");
}

/// **A forgotten badge is denied every name, and the window it held serves the next client**
/// (milestone 892 (a std program at the prompt holds the network and a resolver)).
///
/// The progenitor at the prompt outlives its clients: each `jig` gets a fresh badge, and the
/// resolver has [`MAXIMUM_GRANTS`] windows for life. Every window but the first holds an unused
/// grant, so the second client lands where the first one's page was mapped, and resolves only if
/// the forget freed the grant (else `Full`, every name `DENIED`) and the page (else
/// `NOT_ATTACHED`). The first badge, given to a new client, is denied every name.
///
/// Falsification: replayable `system_tests/falsifications/user.name_resolver_tests.a_forgotten_badge_is_denied_and_its_window_serves_the_next_client.patch`
#[test_case]
fn a_forgotten_badge_is_denied_and_its_window_serves_the_next_client() {
    const FIRST: u32 = 0x892;
    const SECOND: u32 = 0x893;
    const UNUSED: u32 = 0x8920;
    let Some(entropy) = entropy() else {
        crate::testing::skip!(
            "no entropy source on this machine, and the resolver asks nothing without one"
        );
    };
    let mut w = wired_or_skip!(e1000e_service::start_net_server(
        image("net_stack"),
        socket_contract::NO_PORT_GRANT,
    ));
    let _ = crate::sched::ipc_receive(w.report);
    let service = start_resolver(w.stack, entropy, &mut w.held);
    grant(service, FIRST, fixture::ZONE);
    for k in 1..MAXIMUM_GRANTS as u32 {
        grant(service, UNUSED + k, fixture::ZONE);
    }

    // Each client's first case is the zone's own host; what it answers is the claim.
    let first_case = |badge: u32, held: &mut Holding| {
        let report = start_client(service, badge, None, held);
        let mut first = 0;
        for i in 0..=CASES.len() {
            let [_, word, _] = next_report(report, i);
            if i == 0 {
                first = word;
            }
        }
        Outcome::from_word(first).map(|o| o.status)
    };
    assert_eq!(
        first_case(FIRST, &mut w.held),
        Some(status::OK),
        "the first client could not resolve its zone, so nothing after this means anything",
    );
    forget(service, FIRST);
    // The first client's budget stays in `w.held` until the end, so its page is never revoked out
    // from under the resolver: only the forget's own `UNMAP` can have emptied the window. The two
    // clients after it have holdings of their own, because one holding has room for so many.
    let mut denied = Holding::new();
    assert_eq!(
        first_case(FIRST, &mut denied),
        Some(status::DENIED),
        "a forgotten badge still resolved",
    );
    denied.release_or_fail("the client holding a forgotten badge");
    grant(service, SECOND, fixture::ZONE);
    let mut second = Holding::new();
    let answered = first_case(SECOND, &mut second);
    second.release_or_fail("the client in the forgotten window");
    assert_eq!(
        answered,
        Some(status::OK),
        "the next badge did not resolve in the forgotten window (DENIED: the grant was refused as \
         Full; NOT_ATTACHED: the old page was still mapped there)",
    );

    w.held
        .release_or_fail("net_stack, domain_name_resolver and its forgotten clients");
}

/// Play the spawner's half of a grant as the progenitor does: every piece a `SEND` but the last,
/// which is a `CALL`, and the resolver's answer to it.
fn grant_answered(service: RendezvousId, badge: u32, zone: &[u8]) -> Result<(), Option<Refusal>> {
    let mut pieces = grant_messages(badge, zone)
        .expect("a zone short enough to send")
        .peekable();
    let mut answer = Err(None);
    while let Some((w0, w1)) = pieces.next() {
        if pieces.peek().is_some() {
            crate::sched::ipc_send(service, [w0, w1, 0]);
        } else {
            answer = control_answer(crate::sched::ipc_call(service, [w0, w1])[0]);
        }
    }
    answer
}

/// **A spawner that `CALL`s a grant's last piece learns whether the grant took, and why not**: the
/// resolver accepts a good zone, refuses a zone that is not a host name as `BadZone`, and refuses a
/// forget for a badge that holds nothing as `NoSuchGrant`. The version query, operation 0, is
/// answered on the same unbadged capability with the versions the resolver serves.
///
/// No network and no entropy service: a grant asks neither, so one endpoint nobody serves stands
/// in for both, and the test runs on every machine.
///
/// Falsification: replayable `system_tests/falsifications/user.name_resolver_tests.a_refused_grant_is_answered_with_its_reason.patch`
#[test_case]
fn a_refused_grant_is_answered_with_its_reason() {
    const GOOD: u32 = 0x1086;
    const BAD: u32 = 0x1087;
    const NEVER: u32 = 0x1088;
    let mut held = Holding::new();
    let region = crate::memory_region::create(1).expect("no endpoint region for the stand-in");
    let nobody = crate::sched::create_rendezvous_from(region).expect("no stand-in endpoint");
    held.add_region(region);
    let service = start_resolver(nobody, nobody, &mut held);

    let served = moho_abi::served_versions::ServedVersions::current_only(
        domain_name_resolution_contract::VERSION,
    );
    assert_eq!(
        crate::sched::ipc_call(service, [0, 0])[..2],
        [Outcome::of(status::OK).word(), served.word()],
        "the version query was not answered with the versions the resolver serves",
    );
    assert_eq!(
        grant_answered(service, GOOD, b"a.long.example.test"),
        Ok(()),
        "a grant of a good zone, in three pieces, was not accepted",
    );
    assert_eq!(
        grant_answered(service, BAD, b"example..test"),
        Err(Some(Refusal::BadZone)),
        "a zone with an empty label was not refused as BadZone",
    );
    let (w0, w1) = forget_message(NEVER).expect("a forgettable badge");
    assert_eq!(
        control_answer(crate::sched::ipc_call(service, [w0, w1])[0]),
        Err(Some(Refusal::NoSuchGrant)),
        "a forget for a badge that holds nothing was not refused as NoSuchGrant",
    );
    let (w0, w1) = forget_message(GOOD).expect("a forgettable badge");
    assert_eq!(
        control_answer(crate::sched::ipc_call(service, [w0, w1])[0]),
        Ok(()),
        "a forget for a granted badge was not accepted",
    );

    held.release_or_fail("domain_name_resolver and its stand-in endpoint");
}

/// The badge `std_resolve`'s capability carries, granted the same zone as the native client's.
const GRANTED_STD: u32 = 0x801;

/// What `std_resolve` prints with a grant, in order. The addresses and kinds are std's own
/// spelling of the fixture's cases: the zone's address on the echo port, NXDOMAIN as `NotFound`,
/// and a name outside the zone as `PermissionDenied`, which only the grant can produce.
const STD_GRANTED: &[&str] = &[
    "std_resolve start",
    "lookup packages.nife.test: 10.0.2.9:7777",
    "lookup nosuch.nife.test: NotFound",
    "lookup example.com: PermissionDenied",
    "echo by name ok",
    "std_resolve done",
];

/// And with no resolver at `RESOLVER_SLOT`: every name is `Unsupported`, including the connect.
const STD_UNGRANTED: &[&str] = &[
    "std_resolve start",
    "lookup packages.nife.test: Unsupported",
    "lookup nosuch.nife.test: Unsupported",
    "lookup example.com: Unsupported",
    "echo by name: Unsupported",
    "std_resolve done",
];

/// Run `std_resolve` over `stack`, with `resolver` at its slot or none, and check its transcript.
fn std_resolve_prints(
    program_image: &'static [u8],
    stack: RendezvousId,
    resolver: Option<(RendezvousId, &'static [u32])>,
    want: &[&str],
) {
    use core::sync::atomic::Ordering;

    use crate::arch::exceptions::USER_FAULTS;

    let faults_before = USER_FAULTS.load(Ordering::Relaxed);
    let spawned = std_service::start_networked_resolving(
        program_image,
        image("clock"),
        image("entropy"),
        stack,
        resolver,
    );
    let run = &spawned.run;
    let mut got = [0u8; 1024];
    let len = super::std_tests::drain_sink(run.report, &mut got, "std_resolve");
    let text = core::str::from_utf8(&got[..len]).unwrap_or("<not utf-8>");
    crate::println!("    std_resolve printed:\n{text}");
    let mut from = 0;
    for line in want {
        match text[from..].find(line) {
            Some(at) => from += at + line.len(),
            None => panic!("std_resolve never printed `{line}` (after what came before it)"),
        }
    }
    assert!(
        super::wait_for(|| !crate::sched::is_thread_present(run.thread)),
        "std_resolve never left",
    );
    assert_eq!(
        USER_FAULTS.load(Ordering::Relaxed),
        faults_before,
        "std_resolve trapped instead of exiting",
    );
    let _ = crate::sched::reclaim_region(spawned.frames);
    run.give_back("std_resolve");
}

/// **A `std` program's `ToSocketAddrs` resolves exactly the zone its resolver badge was granted,
/// and nothing at all without one** (milestone 801 (packages over the internet), item 3).
///
/// The same resolver, zone and peer as above, through the std PAL's `lookup_host`. With the badge,
/// the name resolves and a connection by name echoes; NXDOMAIN is `NotFound`; `example.com` is
/// `PermissionDenied`, which only the grant can say (the peer says `REFUSED`). Without it, the PAL
/// finds the slot empty and answers `Unsupported` before minting a page. A port slirp holds in
/// `TIME_WAIT` would stall it; ports follow the boot clock (nifeos/record:notes/net/the-outbound-gates.md).
///
/// Falsification: replayable `system_tests/falsifications/user.name_resolver_tests.a_std_program_resolves_its_granted_zone_and_nothing_without_a_grant.patch`
#[test_case]
fn a_std_program_resolves_its_granted_zone_and_nothing_without_a_grant() {
    let Some(std_resolve) = program("std_resolve") else {
        crate::testing::skip!(std_service::NO_STD_EXERCISER);
    };
    let Some(entropy) = entropy() else {
        crate::testing::skip!("no entropy source on this machine, and the resolver needs one");
    };
    let mut w = wired_or_skip!(e1000e_service::start_net_server(
        image("net_stack"),
        socket_contract::NO_PORT_GRANT,
    ));
    let _ = crate::sched::ipc_receive(w.report);
    let service = start_resolver(w.stack, entropy, &mut w.held);
    grant(service, GRANTED_STD, fixture::ZONE);

    std_resolve_prints(
        std_resolve,
        w.stack,
        Some((service, &[GRANTED_STD])),
        STD_GRANTED,
    );
    std_resolve_prints(std_resolve, w.stack, None, STD_UNGRANTED);

    w.held
        .release_or_fail("net_stack and domain_name_resolver, for std_resolve");
}

/// The badges of [`a_std_program_asks_each_badge_in_order_until_one_holds_the_name`]: one granted a
/// zone that holds none of the fixture's names, at slot 9, then the fixture's zone, at slot 22.
const ELSEWHERE_THEN_ZONE: &[u32] = &[0x802, 0x803];

/// **A `std` program with two resolver badges asks the second when the first answers that the name
/// is outside its zone** (milestone 892 (a std program at the prompt holds the network and a
/// resolver); calef, 2026-10-19 (UTC), on #2405: "First zone at slot 9, the rest at fixed slots
/// above 12, probed in order."). The first badge's zone, `elsewhere.test`, holds none of
/// `std_resolve`'s names, so every lookup is the resolver's local `DENIED` there; the transcript can
/// match the one-badge test's only if the PAL then lent its page to the badge at slot 22 and asked
/// again. `example.com` is outside both zones and still reads `PermissionDenied`.
///
/// Falsification: replayable `system_tests/falsifications/user.name_resolver_tests.a_std_program_asks_each_badge_in_order_until_one_holds_the_name.patch`
#[test_case]
fn a_std_program_asks_each_badge_in_order_until_one_holds_the_name() {
    let Some(std_resolve) = program("std_resolve") else {
        crate::testing::skip!(std_service::NO_STD_EXERCISER);
    };
    let Some(entropy) = entropy() else {
        crate::testing::skip!("no entropy source on this machine, and the resolver needs one");
    };
    let mut w = wired_or_skip!(e1000e_service::start_net_server(
        image("net_stack"),
        socket_contract::NO_PORT_GRANT,
    ));
    let _ = crate::sched::ipc_receive(w.report);
    let service = start_resolver(w.stack, entropy, &mut w.held);
    grant(service, ELSEWHERE_THEN_ZONE[0], "elsewhere.test");
    grant(service, ELSEWHERE_THEN_ZONE[1], fixture::ZONE);

    std_resolve_prints(
        std_resolve,
        w.stack,
        Some((service, ELSEWHERE_THEN_ZONE)),
        STD_GRANTED,
    );

    w.held
        .release_or_fail("net_stack and domain_name_resolver, for std_resolve's two badges");
}
