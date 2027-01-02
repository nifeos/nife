use memory_address_kinds::{PhysicalMemoryAddress, VirtualCpuAddress};

use super::test_programs::{lay_out_program, segment_pages};
use super::*;
use crate::capability_object::{
    Rights, memory_region_root_capability, page_frame_capability, rendezvous_capability,
};
use crate::sched::RendezvousId;

/// The timetable's budget. Every scheduled instance is 48 pages of it (`INSTANCE_PAGES` in
/// `components/src/timetable.rs`) plus the loader's own scratch page tables, and the pages come home when
/// a corpse is reaped, so this covers a handful of live instances rather than one per fire.
const TIMETABLE_BUDGET_PAGES: u64 = 768;

/// How many fires to ask for before the timetable summarises and exits.
///
/// **Four is a count of fires, not a duration**, and that distinction is the whole of why this test
/// is safe on a loaded machine (nifeos/record:notes/load-sensitive-assertions.md). Nothing here asserts that a
/// fire happened *within* any interval; the test waits for the fires to arrive and the harness's
/// per-test ceiling is the only backstop. A slow host makes this test slower and never makes it
/// red.
const FIRES: u64 = 4;

/// A jobs budget that fills during an eight-fire run of the compiled-in document with two
/// heartbeats outstanding on an ordinary build, so a fire after it fills must collect every
/// outstanding child before its retry can be backed.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5544-aarch64-coverage-image.
const TIGHT_BUDGET_PAGES: u64 = 176;

/// Four fires never leave two children outstanding at a refused fire, because the `--mem` entry
/// drains.
///
/// Name: provisional, minted 2026-12-30 (UTC) by lane/5544-aarch64-coverage-image.
const TIGHT_BUDGET_FIRES: u64 = 8;

/// Stack pages for the timetable, tracking `timetable::contract::STACK_PAGES`, which carries the
/// measurement.
///
/// A number a spawn site **states** rather than inherits, which is `supervision_contract`'s own rule
/// (`CHILD_STACK_PAGES`: "a builder that silently inherits somebody else's stack size finds faults
/// that builder does not have"). The timetable's working set is the plan itself, a kilobyte of
/// `grant_plan::Endowment` per `timetable::Registry` entry. Eight pages died with a data abort at the
/// stack pointer, a stack overflow that reads like a wild pointer. See
/// nifeos/record:notes/scheduled-execution/the-guest-tests.md.
const TIMETABLE_STACK_PAGES: u64 = 104;

/// The line `components/src/timetable.rs` prints when the plan is complete and it is about to arm. The
/// test reads the plan up to it, which is what lets one endpoint carry the plan, the summary and
/// the end of the stream without the reader having to guess where each stops.
const ARMED: &str = "timetable: armed";

/// **The programs the timetable's document will ever build**, and the whole of what this spawn site
/// hands over: the archive below holds exactly these, not the whole initial ramdisk (milestone
/// 129's second stratum).
///
/// A written list rather than a computation, because computing it means
/// `timetable::Registry::register`, whose stack frame `script/stack-frame-check` refuses in the
/// kernel. The host test
/// `timetable::tests::the_archive_a_timetable_holds_is_measured_against_what_it_will_build` holds
/// it equal to the plan for `components/timetable.conf`, and the program's own audit line fails
/// the assertions below as well. See nifeos/record:notes/scheduled-execution/archive-narrowing.md.
const PLANNED_PROGRAMS: [&str; 2] = ["least_authority_demo", "memory_grant_depleter"];

/// **What `at-boot memory_grant_depleter --mem 4` grants**, mirrored from
/// `components/timetable.conf` and `timetable::SHIPPED_HELD.mem_pages`, whose 4 pages admit the
/// line. Written rather than computed for [`PLANNED_PROGRAMS`]' reason (this test does not depend
/// on the `timetable` crate, because of `script/stack-frame-check`), and held by the same host
/// test. Used as a range below: how many of the 4 pages `memory_grant_depleter` manages to map is
/// page-table overhead, which this milestone makes no claim about and which may differ between
/// aarch64 and riscv64.
const MEM_GRANT_PAGES: u64 = 4;

/// **Room for the archive this spawn site builds**, which is not the initial ramdisk.
///
/// Sized for a handful of debug-build user programs (each is under a megabyte) plus nifefs's six
/// directory blocks. It is a fixed buffer because the kernel has no heap: `alloc` is not linked
/// here, deliberately, and a test that needed one would be the first. Overflowing it is a loud
/// `Error::OutOfBounds` from `nifefs::write_image` rather than a corrupt archive.
///
/// It is a `static`, not a local, for the reason the list above is a list: four megabytes on the
/// stack is four megabytes past the guard page.
const NARROWED_ARCHIVE_BYTES: usize = 4 << 20;

/// The narrowed archive itself. `#[cfg(test)]` reaches this module, so this costs nothing in a
/// shipping kernel; it is `.bss`, so it costs no image bytes either.
static mut NARROWED_ARCHIVE: [u8; NARROWED_ARCHIVE_BYTES] = [0; NARROWED_ARCHIVE_BYTES];

/// **Build an archive holding exactly [`PLANNED_PROGRAMS`], and nothing else.**
///
/// The timetable is handed this instead of the initial ramdisk, so a process whose document admits
/// one program cannot load the other fifty-six. It copies images out of the initial ramdisk into a
/// fresh archive; the initial ramdisk is untouched.
fn narrowed_archive(programs: &[&'static str]) -> &'static [u8] {
    let mut files: [(&str, &[u8]); PLANNED_PROGRAMS.len()] = [("", &[]); PLANNED_PROGRAMS.len()];
    for (i, name) in programs.iter().enumerate() {
        let bytes = program(name).expect("a planned program is not in the initial ramdisk");
        files[i] = (name, bytes);
    }
    let files = &files[..programs.len()];

    // SAFETY: single-threaded test setup; this is the only reference taken to the buffer, and the
    // slice returned below is read-only from here on.
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(NARROWED_ARCHIVE) };
    let len = nifefs::write_image(files, buf).expect("the narrowed archive does not fit");
    &buf[..len]
}

/// **Spawn the timetable the way a boot would**, and hand back the three endpoints it is wired to.
///
/// Deliberately the same endowment shape `spawn_elf_child_builder` and
/// `c_seam_tests::spawn_confiner` use (the archive read-only at `INITIAL_RAMDISK_VIRTUAL_ADDRESS`, capabilities
/// in numbered slots, nothing privileged), so what is under test is the scheduler rather than a
/// shortcut. Its complete authority is the four slots below, which is the same list
/// `components/src/timetable.rs`'s header states and the reason a scheduled `date` in the shipped
/// document is refused.
fn spawn_timetable(fires: u64) -> Spawned {
    spawn_timetable_with(
        &PLANNED_PROGRAMS,
        fires,
        false,
        false,
        false,
        TIMETABLE_BUDGET_PAGES,
    )
}

/// **One spawned timetable**: the endpoints it is wired to, the registration page when it has one,
/// and the three regions the spawn site made for it, which [`Spawned::reclaim`] hands back.
struct Spawned {
    out: RendezvousId,
    reports: RendezvousId,
    page: Option<&'static mut [u8]>,
    /// The page's exit word, kept apart from `page` so [`report`] can look at it while the test
    /// holds the page itself.
    exit_word: Option<&'static core::sync::atomic::AtomicU64>,
    budget: u64,
    tcb_region: u64,
    /// The region every endpoint above was carved from, reclaimed last.
    endpoints: u64,
    /// The clock page's frame, when the spawn granted one: the kernel's handle for publishing to it.
    clock: Option<u64>,
}

impl Spawned {
    /// **Give back the three regions the spawn site made**, once the timetable has finished. The
    /// kernel's region table is finite, and `reclaim_region` refuses a region with a child still
    /// carved out of it, so the budget's success is also the statement that every scheduled
    /// instance was collected.
    fn reclaim(self) {
        // The timetable may still be on its way out of `exit` when the test has read its last word,
        // and a region with a running resident refuses (and arms the kill that ends it), so each
        // reclaim is retried until the thread has gone. Not a timing assertion: the deadline is
        // `wait_for`'s, far past the few scheduler passes an exit takes.
        let tcb = self.tcb_region;
        assert!(
            super::wait_for(|| crate::sched::reclaim_region(tcb).is_ok()),
            "the timetable's TCB region would not reclaim"
        );
        let budget = self.budget;
        assert!(
            super::wait_for(|| crate::sched::reclaim_region(budget).is_ok()),
            "the timetable's budget would not reclaim: an instance region is still carved out"
        );
        crate::sched::reclaim_region(self.endpoints)
            .expect("the timetable's endpoint region would not reclaim");
    }
}

/// The exit code a registrar-mode timetable left in its page, once it has stopped.
fn exited(t: &Spawned) -> Option<u64> {
    let word = t.exit_word?.load(core::sync::atomic::Ordering::Acquire);
    (word & timetable::registration::EXITED != 0).then_some(word & !timetable::registration::EXITED)
}

/// **The next scheduled child's report, or the timetable's own reason there will not be one.**
///
/// A plain `RECEIVE` on the report endpoint turned every fire failure into the 60-second hang
/// watchdog: the timetable says "the budget cannot back one instance" on its output endpoint and
/// stops, while the test waits on a report that is never coming. So this looks at both endpoints
/// and, if the timetable speaks first, fails with its sentence. No deadline: a slow host makes this
/// slower and never red (nifeos/record:notes/load-sensitive-assertions.md).
fn report(t: &Spawned) -> u64 {
    report_until(t, u64::MAX).expect("no deadline, so a report or a panic")
}

/// **[`report`], or `None` once the counter passes `deadline`** (monotonic nanoseconds).
///
/// For a caller that has something better to do than wait when a report is late, never for a
/// verdict: `None` must lead to a retry, not to a red, or this is a timed assertion again.
fn report_until(t: &Spawned, deadline: u64) -> Option<u64> {
    loop {
        if crate::sched::rendezvous_waiting_senders(t.reports) > 0 {
            return Some(crate::sched::ipc_receive(t.reports)[0]);
        }
        if super::clock_service::monotonic_nanoseconds() > deadline {
            return None;
        }
        if let Some(code) = exited(t) {
            panic!("waiting for a scheduled child's report, the timetable exited with {code:#x}");
        }
        if crate::sched::rendezvous_waiting_senders(t.out) > 0 {
            let mut buf = [0u8; 256];
            let said = match line(t.out, &mut buf) {
                Some(n) => core::str::from_utf8(&buf[..n]).unwrap_or("(not UTF-8)"),
                None => "(its output ended)",
            };
            panic!("waiting for a scheduled child's report, the timetable said instead: {said}");
        }
        crate::sched::yield_now();
    }
}

/// Where a registrar-mode timetable finds its registration page. The spawn site's choice, passed
/// in `a2`; clear of the loader's scratch window (above 4 GiB), the archive at
/// [`INITIAL_RAMDISK_VIRTUAL_ADDRESS`] and the stack below [`USER_STACK_VA`].
const REGISTRATION_VA: u64 = 0x0600_0000;

/// [`spawn_timetable`], with the archive's program list chosen by the caller and, when
/// `registration` is set, a registration page mapped at [`REGISTRATION_VA`] and handed back as the
/// kernel's own view of the same frame. That view is the registrar's half of the page.
fn spawn_timetable_with(
    programs: &[&'static str],
    fires: u64,
    registration: bool,
    run_unvouched: bool,
    clock: bool,
    budget_pages: u64,
) -> Spawned {
    // **Not the initial ramdisk.** The archive this process is handed holds exactly the programs
    // its own document will ever build; see [`narrowed_archive`] for why the spawn site is the only
    // place that decision can be made.
    let archive = narrowed_archive(programs);
    let archive_len = archive.len() as u64;
    let archive_pages = archive_len.div_ceil(FRAME_BYTES);
    let bytes = program("timetable").expect("no timetable program in the initial ramdisk");
    let elf = Elf::parse(bytes).expect("timetable is not loadable");

    let content: u64 = segment_pages(&elf)
        + 1
        // Copied, not shared with the initial ramdisk's pages: no capability names "these blocks
        // of that archive", so a narrower endowment costs a page per archive page.
        + archive_pages
        + archive_pages / 512
        + TIMETABLE_STACK_PAGES
        + 9; // one more than before: the registration page, when there is one
    let mut space = AddressSpace::new(content).expect("no memory for the timetable");
    lay_out_program(&mut space, &elf, TIMETABLE_STACK_PAGES, "the timetable");
    map_the_archive(&mut space, archive, archive_pages);
    let page = registration.then(|| {
        space
            .map_new(VirtualCpuAddress::new(REGISTRATION_VA), Flags::user_data())
            .expect("could not map the registration page")
    });
    // The clock page, when granted: a fresh frame the kernel initialises as UNKNOWN and publishes to
    // later, mapped read-only where `timetable::contract` says, exactly as `date`'s tests do.
    let clock_phys = clock.then(|| map_a_clock_page(&mut space));
    let aspace = readopt_user_address_space(space).expect("register the timetable aspace");

    // Four pages: the three endpoints below and the run-unvouched stand-in, when there is one.
    let endpoints = crate::memory_region::create(4).expect("no endpoint region");
    let out = crate::sched::create_rendezvous_from(endpoints).expect("no out rendezvous");
    let child_report =
        crate::sched::create_rendezvous_from(endpoints).expect("no child report rendezvous");
    let deaths = crate::sched::create_rendezvous_from(endpoints).expect("no deaths rendezvous");
    let budget = crate::memory_region::create(budget_pages).expect("no budget");
    let thread_control_block_region = crate::memory_region::create(2).expect("no tcb region");
    let tid =
        crate::sched::create_thread_control_block(thread_control_block_region).expect("no tcb");

    install_the_fixed_slots(tid, out, budget, child_report, deaths);

    if let Some(phys) = clock_phys {
        // `READ` to read it and `GRANT` to hand it to a job whose manifest declares a clock.
        crate::sched::thread_control_block_insert_capability(
            tid,
            page_frame_capability(
                PhysicalMemoryAddress::new(phys),
                Rights::READ.union(Rights::GRANT),
            ),
            Some(timetable::contract::CLOCK_SLOT),
        )
        .expect("insert the clock page");
    }
    if run_unvouched {
        // Any endpoint will do: what the timetable checks is whether the slot is occupied, exactly
        // as `swish` probes it, because the capability's meaning is the slot it is placed in.
        let stand_in = crate::sched::create_rendezvous_from(endpoints).expect("no stand-in");
        crate::sched::thread_control_block_insert_capability(
            tid,
            rendezvous_capability(stand_in, Rights::WRITE),
            Some(program_table::spawn_protocol::RUN_UNVOUCHED_SLOT),
        )
        .expect("insert the run-unvouched stand-in");
    }
    crate::sched::configure_thread_control_block(
        tid,
        VirtualCpuAddress::new(elf.entry()),
        VirtualCpuAddress::new(USER_STACK_TOP),
        aspace,
    )
    .expect("configure");
    let page_va = if page.is_some() { REGISTRATION_VA } else { 0 };
    crate::sched::start_thread_control_block(tid, [fires, archive_len, page_va, 0]).expect("start");
    let exit_word = page.as_ref().map(|p| {
        #[allow(clippy::cast_ptr_alignment)] // page-aligned; EXIT is word 7
        // SAFETY: the page is page-aligned, so its exit word is aligned for an `AtomicU64`, and it
        // lives as long as the frame, which outlives the test. Both sides touch it only atomically.
        unsafe {
            &*p.as_ptr()
                .add(timetable::registration::EXIT)
                .cast::<core::sync::atomic::AtomicU64>()
        }
    });
    Spawned {
        out,
        reports: child_report,
        page,
        exit_word,
        budget,
        tcb_region: thread_control_block_region,
        endpoints,
        clock: clock_phys,
    }
}

/// Copy `archive` into `archive_pages` fresh read-only pages at [`INITIAL_RAMDISK_VIRTUAL_ADDRESS`].
fn map_the_archive(space: &mut AddressSpace, archive: &[u8], archive_pages: u64) {
    for i in 0..archive_pages {
        let page = space
            .map_new(
                VirtualCpuAddress::new(INITIAL_RAMDISK_VIRTUAL_ADDRESS.get() + i * FRAME_BYTES),
                Flags::user_read_only_data(),
            )
            .expect("could not map the narrowed archive");
        let from = (i * FRAME_BYTES) as usize;
        let to = (from + FRAME_BYTES as usize).min(archive.len());
        page[..to - from].copy_from_slice(&archive[from..to]);
    }
}

/// A fresh clock page, initialized as UNKNOWN, mapped read-only at
/// `timetable::contract::CLOCK_VA`. Returns its frame.
fn map_a_clock_page(space: &mut AddressSpace) -> u64 {
    let phys = crate::memory::alloc_zeroed()
        .expect("no frame for a clock page")
        .physical_address()
        .get();
    // SAFETY: a frame this test just allocated, named through the direct map.
    unsafe {
        moho_abi::clock::ClockWriter::new(
            mmu::phys_to_virt(PhysicalMemoryAddress::new(phys)).get() as *mut _
        )
    }
    .initialize();
    space
        .map_physical(
            VirtualCpuAddress::new(timetable::contract::CLOCK_VA),
            PhysicalMemoryAddress::new(phys),
            Flags::user_read_only_data(),
            crate::revoke::PageMapSource::Capability(phys),
        )
        .expect("could not map the clock page");
    phys
}

/// The timetable's four fixed slots, each asserted to land where its contract says.
fn install_the_fixed_slots(
    tid: crate::thread::ThreadId,
    out: RendezvousId,
    budget: u64,
    child_report: RendezvousId,
    deaths: RendezvousId,
) {
    // Slot 0: where its own text goes. WRITE, so it can say things and cannot listen.
    let s = crate::sched::thread_control_block_insert_capability(
        tid,
        rendezvous_capability(out, Rights::WRITE),
        None,
    )
    .expect("insert out");
    assert_eq!(s, 0, "the timetable's output endpoint must land in slot 0");
    // Slot 1: what every instance is made of.
    let s = crate::sched::thread_control_block_insert_capability(
        tid,
        memory_region_root_capability(budget),
        None,
    )
    .expect("insert budget");
    assert_eq!(s, 1, "the timetable's budget must land in slot 1");
    // Slot 2: what each instance is handed as its own slot 0. `GRANT` because handing it on is the
    // entire purpose; `WRITE` because a scheduled child reports and never listens.
    let s = crate::sched::thread_control_block_insert_capability(
        tid,
        rendezvous_capability(child_report, Rights::WRITE.union(Rights::GRANT)),
        None,
    )
    .expect("insert child report");
    assert_eq!(s, 2, "the child report endpoint must land in slot 2");
    // Slot 3: the supervision endpoint. `READ` is what `RECEIVE` and `Rendezvous::REAP` take (§32 (a supervisor may collect a corpse without being able to build one));
    // `GRANT` is what lets it be placed in each child's reserved fault slot.
    let s = crate::sched::thread_control_block_insert_capability(
        tid,
        rendezvous_capability(deaths, Rights::READ.union(Rights::GRANT)),
        None,
    )
    .expect("insert deaths");
    assert_eq!(s, 3, "the supervision endpoint must land in slot 3");
}

/// One line of `moho_abi::byte_sink` bytes off `ep`, without its newline. `None` at end of stream.
fn line(ep: RendezvousId, buf: &mut [u8; 256]) -> Option<usize> {
    let mut len = 0usize;
    loop {
        let m = crate::sched::ipc_receive(ep);
        let mut chunk = [0u8; moho_abi::byte_sink::MAXIMUM_INLINE_BYTES];
        match moho_abi::byte_sink::Message::decode(
            moho_abi::byte_sink::MessageWords::new(m[0], m[1], m[2]),
            &mut chunk,
        ) {
            Ok(moho_abi::byte_sink::Message::EndOfStream) => return None,
            Err(_) => {
                panic!("the timetable wrote a malformed sink message")
            }
            Ok(moho_abi::byte_sink::Message::Bytes(n)) => {
                for &b in &chunk[..n] {
                    if b == b'\n' {
                        return Some(len);
                    }
                    assert!(len < buf.len(), "the timetable printed a very long line");
                    buf[len] = b;
                    len += 1;
                }
            }
        }
    }
}

/// **A cron whose every entry is a grant: the plan is printed before anything fires, the entries
/// that were admitted really run under supervision, and the entries that were refused never run at
/// all** (milestone 129).
///
/// One test, because the three parts are one claim: a printed plan means nothing if what fires
/// disagrees with it, and a refusal means nothing unless something else in the same document fired.
/// It walks the real program on the real document, `components/timetable.conf`, which the program
/// and `crates/timetable`'s host tests also read, so editing it moves all three together. The fires
/// are counted, never timed. Which entry gets which of the four answers, and why each assertion is
/// shaped as it is, is in nifeos/record:notes/scheduled-execution/the-guest-tests.md.
#[test_case]
fn a_scheduled_entry_holds_what_the_plan_said_and_a_refused_one_never_runs() {
    let t = spawn_timetable(FIRES);
    let out = t.out;

    the_plan_is_complete_before_the_first_tick(out);

    only_the_admitted_entries_fired(&t, FIRES);

    the_summary_accounts_for_every_child(&t, FIRES);
    t.reclaim();
}

/// **A jobs budget that fills still backs the next fire: a refused fire collects children until
/// it fits** (nifeos/nife#5549).
///
/// The eight-fire run on the shipped document leaves two heartbeats outstanding when the 176-page
/// budget fills; `fire_row` collects one child at a time until the fire fits, because a region
/// freed under a live sibling is not reused.
///
/// Falsification: replayable `system_tests/falsifications/user.timetable_tests.a_full_jobs_budget_still_backs_the_next_fire.patch`
#[test_case]
fn a_full_jobs_budget_still_backs_the_next_fire() {
    let t = spawn_timetable_with(
        &PLANNED_PROGRAMS,
        TIGHT_BUDGET_FIRES,
        false,
        false,
        false,
        TIGHT_BUDGET_PAGES,
    );
    the_plan_is_complete_before_the_first_tick(t.out);
    only_the_admitted_entries_fired(&t, TIGHT_BUDGET_FIRES);
    the_summary_accounts_for_every_child(&t, TIGHT_BUDGET_FIRES);
    t.reclaim();
}

/// The summary, the end of the stream and the verdict word: every child it started is accounted
/// for and it finished cleanly.
///
/// The clean-exit count is the supervision half of the claim: a scheduler that leaked a region per
/// fire would still print the fire count, and would run out of budget instead of finishing. The
/// kernel has no `format!`, so each fire count the tests use has its own sentence.
fn the_summary_accounts_for_every_child(t: &Spawned, fires: u64) {
    let out = t.out;
    let mut buf = [0u8; 256];
    let Some(n) = line(out, &mut buf) else {
        panic!("the timetable ended its stream without a summary");
    };
    let s = core::str::from_utf8(&buf[..n]).expect("non-UTF-8 summary");
    match fires {
        4 => assert_eq!(
            s, "timetable: 4 fires, 4 clean exits, 0 faults",
            "the summary must account for every child it started",
        ),
        8 => assert_eq!(
            s, "timetable: 8 fires, 8 clean exits, 0 faults",
            "the summary must account for every child it started",
        ),
        _ => panic!("the tests have no summary sentence for {fires} fires"),
    }

    // The stream ends rather than stopping, and the verdict says it finished cleanly.
    assert!(
        line(out, &mut buf).is_none(),
        "the timetable said something after its summary",
    );
    assert_eq!(
        crate::sched::ipc_receive(out)[0],
        0,
        "the timetable's verdict word must be a clean finish",
    );
}

/// The shipped document's plan, read from `out` up to the arming line: every grant, every
/// refusal, and the narrowed archive, each said before anything fires.
fn the_plan_is_complete_before_the_first_tick(out: RendezvousId) {
    let mut buf = [0u8; 256];
    // ---- the plan, printed before the first tick ----
    //
    // The timetable is blocked on these sends until this loop takes them, so nothing can have
    // fired before the plan was complete.
    let mut saw_demo_grant = false;
    let mut saw_depleter_grant = false;
    let mut saw_nothing_else = false;
    let mut saw_exact_archive = false;
    let mut saw_wide_archive = false;
    let mut saw_clock_refusal = false;
    let mut saw_domain_refusal = false;
    let mut saw_mem_refusal = false;
    let mut saw_input_refusal = false;
    let mut armed = false;
    for _ in 0..256 {
        let Some(n) = line(out, &mut buf) else {
            panic!("the timetable's output ended before it armed");
        };
        let s = core::str::from_utf8(&buf[..n]).expect("the timetable printed non-UTF-8");
        if s == ARMED {
            armed = true;
            break;
        }
        saw_demo_grant |= s.contains("grants least_authority_demo exactly:");
        // The backed `--mem` grant, printed the same way: the plan names the program and, on the
        // next line, the page count split from this timetable's own budget (`write_grant`).
        saw_depleter_grant |= s.contains("grants memory_grant_depleter exactly:");
        // **The endowment, audited by the process that holds it.** `least_authority_demo` and `memory_grant_depleter` are the
        // only programs the shipped document admits, so a correctly narrowed archive carries
        // exactly two.
        saw_exact_archive |=
            s == "timetable: the archive it holds carries exactly the 2 programs its plan names";
        saw_wide_archive |= s.starts_with("timetable: the archive it holds carries ")
            && s.ends_with("of them beyond its plan");
        saw_nothing_else |=
            s.contains("and nothing else: no clock, no disk, no console, no network");
        saw_clock_refusal |= s.contains("this timetable holds no clock, so it cannot grant one");
        saw_domain_refusal |= s.contains("this timetable holds no process view to grant");
        // The prompt's own refusals, arriving unchanged. `memory_grant_depleter` with no `--mem` and `wc` with
        // nothing feeding it are wrong wherever they are typed.
        saw_mem_refusal |= s.contains(grant_plan::Error::MemoryGrantRequired.message());
        saw_input_refusal |= s.contains(grant_plan::Error::InputRequired.message());
    }
    assert!(
        armed,
        "the timetable printed more than a plan's worth of lines"
    );
    assert!(
        saw_demo_grant && saw_nothing_else,
        "the plan did not say what a scheduled least_authority_demo would hold",
    );
    assert!(
        saw_depleter_grant,
        "the plan did not say what the backed `--mem` grant would hold",
    );
    assert!(
        saw_clock_refusal,
        "a scheduled `date` must be refused for want of a clock, and said so. On Unix this entry \
         runs, because there the clock is ambient; here it is a capability this process was not \
         granted, and the refusal has to be legible before anything fires.",
    );
    assert!(
        saw_domain_refusal,
        "a scheduled `ps` must be refused for want of a process view",
    );
    assert!(
        saw_mem_refusal && saw_input_refusal,
        "the prompt's own refusals must arrive here unchanged",
    );
    // **The negative control for the endowment** (milestone 129's second stratum). Both directions
    // are asserted, so a spawn site that went back to handing over the initial ramdisk trips the
    // second assertion rather than merely failing to trip the first.
    assert!(
        saw_exact_archive,
        "the timetable must be handed an archive holding exactly the programs its plan builds, and \
         must say so; a wider one is authority no line in the document asked for",
    );
    assert!(
        !saw_wide_archive,
        "the timetable reported an archive wider than its plan, so the spawn site handed it \
         programs it will never run",
    );
}

/// The next `fires` reports that follow the plan: each one from an entry the plan admitted.
fn only_the_admitted_entries_fired(t: &Spawned, fires: u64) {
    // ---- what actually fired ----
    //
    // `least_authority_demo` squares its argument: 49 for `least_authority_demo 7`, 9 for
    // `least_authority_demo 3`. `memory_grant_depleter --mem 4` answers how many of its pages it
    // mapped, bounded by `MEM_GRANT_PAGES`. A leaked refusal (`date` and `wc` write
    // `moho_abi::byte_sink` bytes) fails on the value rather than on a count.
    let mut nines = 0;
    let mut forty_nines = 0;
    let mut depleter_reports = 0;
    for _ in 0..fires {
        let answer = report(t);
        match answer {
            9 => nines += 1,
            49 => forty_nines += 1,
            n if (1..=MEM_GRANT_PAGES).contains(&n) => depleter_reports += 1,
            other => panic!(
                "a scheduled child reported {other}; only `least_authority_demo 3`, `least_authority_demo 7` and \
                 `memory_grant_depleter --mem 4` were admitted, so this is an entry that fired after being \
                 refused",
            ),
        }
    }
    assert_eq!(
        nines, 1,
        "`at-boot least_authority_demo 3` must fire exactly once"
    );
    assert_eq!(
        depleter_reports, 1,
        "`at-boot memory_grant_depleter --mem 4` must fire exactly once, backed by the grant this timetable \
         holds",
    );
    assert_eq!(
        forty_nines,
        fires - 2,
        "the rest must be the repeating `least_authority_demo 7` heartbeat",
    );
}

/// **Stage `doc` in the page and publish request `seq`**: the registrar's half of
/// `timetable::registration`, which a durable session will run once milestone 152 (durable
/// delegation) rebuilds one. The document is written first and the request word last, with
/// release ordering, so a timetable that sees the new sequence sees the whole document.
fn send_replace(page: &mut [u8], seq: u64, doc: &[u8]) {
    use core::sync::atomic::{AtomicU64, Ordering};

    use timetable::registration as r;
    r::stage(page, doc).expect("the document does not fit the registration page");
    #[allow(clippy::cast_ptr_alignment)] // the page is page-aligned and REQUEST is word 0
    // SAFETY: `page` is the kernel's view of the frame mapped at `REGISTRATION_VA`, page-aligned,
    // so its first word is aligned for an `AtomicU64`; both sides touch that word only atomically.
    let request = unsafe { &*page.as_ptr().add(r::REQUEST).cast::<AtomicU64>() };
    request.store(r::request(r::REPLACE, seq), Ordering::Release);
}

/// What the timetable answered in the page: `(status, detail, verdicts, plan)`, read only once the
/// reply word shows `seq`. The caller has already seen the timetable's own line down `OUT`, which
/// is a rendezvous and so already orders everything; the acquire load is the protocol's rule
/// rather than this test's need.
fn read_reply(page: &[u8], seq: u64) -> (u64, u64, u64, &[u8]) {
    use core::sync::atomic::{AtomicU64, Ordering};

    use timetable::registration as r;
    #[allow(clippy::cast_ptr_alignment)] // the page is page-aligned and REPLY is word 2
    // SAFETY: as in `send_replace`, for the reply word.
    let reply = unsafe { &*page.as_ptr().add(r::REPLY).cast::<AtomicU64>() };
    assert_eq!(
        reply.load(Ordering::Acquire),
        seq,
        "the timetable has not answered request {seq}"
    );
    let word = |off: usize| u64::from_le_bytes(page[off..off + 8].try_into().unwrap());
    let plan = word(r::PLAN_LEN) as usize;
    (
        word(r::STATUS),
        word(r::DETAIL),
        word(r::VERDICTS),
        &page[r::BODY..r::BODY + plan],
    )
}

/// **Wait for the reply to request `seq`**, by the page's reply word: a registrar-mode timetable says
/// nothing down its output endpoint (`timetable::contract`), because its real registrar is a session
/// that cannot drain one. Fails at once, with the timetable's code, if it exits instead. No deadline,
/// for [`report`]'s reason.
fn await_reply(t: &Spawned, page: &[u8], seq: u64) {
    use core::sync::atomic::{AtomicU64, Ordering};

    use timetable::registration as r;
    #[allow(clippy::cast_ptr_alignment)] // the page is page-aligned and REPLY is word 2
    // SAFETY: as in `send_replace`, for the reply word.
    let reply = unsafe { &*page.as_ptr().add(r::REPLY).cast::<AtomicU64>() };
    while reply.load(Ordering::Acquire) != seq {
        if let Some(code) = exited(t) {
            panic!("waiting for the reply to request {seq}, the timetable exited with {code:#x}");
        }
        crate::sched::yield_now();
    }
}

/// **The stored schedule's archive-mode control**: `timetable_store::fixture::DEMO_SCHEDULE_DOC`'s
/// shape with the program renamed, because this fixture's timetable resolves its document in a
/// narrowed **archive** and plans each line against `grant_plan`'s static manifest for a program it
/// knows, and only image programs are known there. The store's own document names the suite's
/// installed fixture `scheduled_demo`, which §229 (how a bare name at the prompt reaches an
/// installed program) keeps off an image program's name and no
/// `program_table::Program` knows, so a store-mode timetable plans it against the bytes' own manifest
/// instead; that difference is Fork 8 D's, and it is why this control copies the shape rather than
/// the very bytes. Provisional name.
const STORED_SCHEDULE_CONTROL: &str =
    "at-boot least_authority_demo 3\nevery 30s least_authority_demo 7\n";

/// **A running timetable's document is replaced whole, by its registrar, and a replacement that
/// fails changes nothing** (milestone 129 (scheduled execution), §222 (who holds a user's schedule)).
///
/// The test stands in for the registrar, a user's durable session once milestone 152 rebuilds one,
/// and sends four replacements, each the control for the others: the stored schedule's shape
/// ([`STORED_SCHEDULE_CONTROL`]), whose `at-boot` line fires (9); a document that does not parse,
/// refused whole with its line number and firing nothing; an edit, whose resent `at-boot` line
/// keeps its beat while a new one fires once (16); and an empty document, which ends it. Counted,
/// never timed, with one stated tolerance: a 49 before the 16 is accepted. Each step, and why, is
/// in nifeos/record:notes/scheduled-execution/the-guest-tests.md.
#[test_case]
fn a_registrar_replaces_the_document_whole_and_a_failed_replacement_changes_nothing() {
    use timetable::registration as r;
    let mut t = spawn_timetable_with(
        &["least_authority_demo"],
        0,
        true,
        false,
        false,
        TIMETABLE_BUDGET_PAGES,
    );
    let page = t.page.take().expect("a registrar-mode spawn maps a page");

    the_stored_shape_is_accepted_as_it_is(&t, page);

    // ---- 2. a replacement that does not parse ----
    send_replace(
        page,
        2,
        b"at-boot least_authority_demo 3\nevery fortnight least_authority_demo 7\n",
    );
    await_reply(&t, page, 2);
    let (status, detail, _, _) = read_reply(page, 2);
    assert_eq!(
        status,
        r::STATUS_PARSE,
        "a document that does not parse must be refused"
    );
    assert_eq!(detail, 2, "the page names the line that did not parse");

    an_edit_keeps_a_resent_line_and_fires_a_new_one(&t, page);

    // ---- 4. an empty document ends the timetable ----
    //
    // A timetable holding nothing would still hold its session up (the live-children rule of §16
    // (object revocation)), so emptying it is how it goes away. This run was asked for no fire
    // count at all, so this is the only way it can end.
    send_replace(page, 4, b"# nothing scheduled\n");
    await_reply(&t, page, 4);
    let (status, _, verdicts, _) = read_reply(page, 4);
    assert_eq!(status, r::STATUS_EMPTIED);
    assert_eq!(verdicts, 0);
    while exited(&t).is_none() {
        crate::sched::yield_now();
    }
    assert_eq!(
        exited(&t),
        Some(0),
        "a clean finish, in the page's exit word"
    );
    // It reached `exit` at all, which a timetable that had tried to speak down its output endpoint
    // could not have: nobody here reads it, so that `SEND` would still be blocked.
    assert_eq!(
        crate::sched::rendezvous_waiting_senders(t.out),
        0,
        "a registrar-mode timetable is silent on its output endpoint",
    );
    t.reclaim();
}

/// Replacement 1 of [`a_registrar_replaces_the_document_whole_and_a_failed_replacement_changes_nothing`].
fn the_stored_shape_is_accepted_as_it_is(t: &Spawned, page: &mut [u8]) {
    use timetable::registration as r;

    // ---- 1. the stored schedule's shape, unedited apart from the name ----
    //
    // The timetable started with an empty document; this is how its first one arrives
    // (`timetable::contract`).
    send_replace(page, 1, STORED_SCHEDULE_CONTROL.as_bytes());
    await_reply(t, page, 1);
    let (status, _, verdicts, plan) = read_reply(page, 1);
    assert_eq!(
        status,
        r::STATUS_REPLACED,
        "the stored schedule must be accepted as it is"
    );
    assert_eq!(
        r::verdict_of(verdicts, 0),
        r::KIND_FIRES,
        "at-boot least_authority_demo 3"
    );
    assert_eq!(
        r::verdict_of(verdicts, 1),
        r::KIND_FIRES,
        "every 30s least_authority_demo 7"
    );
    assert_eq!(r::verdict_of(verdicts, 2), r::KIND_NONE, "and nothing else");
    assert!(
        plan.starts_with(b"timetable: the plan, before anything fires"),
        "the plan comes back in the page, which is the registrar's whole view",
    );
    assert_eq!(report(t), 9, "the stored at-boot line fires once");
}

/// Replacement 3 of [`a_registrar_replaces_the_document_whole_and_a_failed_replacement_changes_nothing`].
fn an_edit_keeps_a_resent_line_and_fires_a_new_one(t: &Spawned, page: &mut [u8]) {
    use timetable::registration as r;

    // ---- 3. an edit ----
    send_replace(
        page,
        3,
        b"at-boot least_authority_demo 3\n\
          at-boot least_authority_demo 4\n\
          every 1s date\n\
          every 60m least_authority_demo 2\n",
    );
    await_reply(t, page, 3);
    let (status, _, verdicts, plan) = read_reply(page, 3);
    assert_eq!(status, r::STATUS_REPLACED, "the edit must be accepted");
    assert_eq!(
        r::verdict_of(verdicts, 0),
        r::KIND_FIRES | r::KEPT_PHASE,
        "a line resent byte for byte keeps its beat, and an at-boot line's beat is 'already fired'",
    );
    assert_eq!(
        r::verdict_of(verdicts, 1),
        r::KIND_FIRES,
        "a new line arms fresh"
    );
    assert_eq!(
        r::verdict_of(verdicts, 2),
        r::KIND_UNBACKED | (r::unbacked_code(timetable::Unbacked::Clock) << 2),
        "a scheduled date is unbacked in a timetable holding no clock",
    );
    assert_eq!(
        r::verdict_of(verdicts, 3),
        r::KIND_FIRES,
        "an interval that will not come round here"
    );
    let plan = core::str::from_utf8(plan).expect("the plan in the page is text");
    assert!(
        plan.contains("this timetable holds no clock, so it cannot grant one"),
        "the refusal's sentence travels in the page, which is why the verdict byte omits it",
    );
    assert!(
        !plan.contains("least_authority_demo 7"),
        "removing an entry is a replacement without its line",
    );

    // The new at-boot line fires once. A 49 can only be the stored schedule's 30-second line firing
    // before the edit removed it (see the doc comment), and it queued first if it did.
    loop {
        match report(t) {
            16 => break,
            49 => {}
            9 => panic!("the resent at-boot line fired again: its beat was not kept"),
            other => panic!("a scheduled child reported {other}, which nothing in force answers"),
        }
    }
}

/// **A timetable handed the run-unvouched capability runs nothing** (§220 (signed builds, and trusting a key is scoped), gate D2 of §219 (how the shell names an installed program to the spawner)).
///
/// A scheduled job fires long after the session that registered it proved anything, so it is the
/// one program §220's key-trust drop could not reach if it could run an unvouched image. The
/// timetable refuses at `_start`, before it plans or builds anything, because a timetable that
/// holds the capability is the only way a job of its could. The document is the shipped one, which
/// would otherwise fire, so an absent refusal fails on the verdict rather than passing quietly.
#[test_case]
fn a_timetable_holding_the_run_unvouched_capability_schedules_nothing() {
    let t = spawn_timetable_with(
        &PLANNED_PROGRAMS,
        FIRES,
        false,
        true,
        false,
        TIMETABLE_BUDGET_PAGES,
    );
    let out = t.out;
    let mut buf = [0u8; 256];
    let n = line(out, &mut buf).expect("the timetable must say why it refuses");
    let s = core::str::from_utf8(&buf[..n]).expect("non-UTF-8 refusal");
    assert!(
        s.starts_with("timetable: it holds the run-unvouched capability"),
        "the refusal comes first, before any plan: {s}",
    );
    assert!(line(out, &mut buf).is_none(), "and nothing after it");
    assert_eq!(crate::sched::ipc_receive(out)[0], 0xE304, "E_UNVOUCHED");
    t.reclaim();
}

/// 2026-10-06, a Tuesday, as a day number.
const TUESDAY: u64 = 20_732;

/// **Publish a wall time to a spawned timetable's clock page**, as the clock service would: the
/// offset from the counter that makes the page read `hh:mm:ss` on [`TUESDAY`]. `set` publishes as an
/// operator's `SET`, otherwise as an accepted `SYNCED` proposal. Each call is a new generation.
fn publish(t: &Spawned, set: bool, hh: u64, mm: u64, ss: u64) {
    publish_at(
        t,
        set,
        ((TUESDAY * 86_400) + hh * 3600 + mm * 60 + ss) * moho_abi::clock::NANOSECONDS_PER_SECOND,
    );
}

/// 02:00:00 on [`TUESDAY`], in wall nanoseconds: the occurrence the calendar test waits on.
const TWO_AM: u64 = (TUESDAY * 86_400 + 2 * 3600) * moho_abi::clock::NANOSECONDS_PER_SECOND;

/// **How far before 02:00 the calendar test publishes**, and so how long it waits for real time.
///
/// The lead is not what the test proves: it only has to outlast the gap between this publication
/// and the timetable's next pass, since a pass that first reads the page at 02:00 or later arms the
/// next day's occurrence instead. A pass is one yield of a loop that never blocks here, so a second
/// covers it with room, and when it does not, [`fires_at_two`] publishes again instead of going
/// red.
const LEAD: u64 = moho_abi::clock::NANOSECONDS_PER_SECOND;

/// **How long after 02:00 to wait for the report before publishing again.** Four seconds, so a
/// lead plus this is the five-second window the test always had for the timetable to read a
/// publication; see [`fires_at_two`] for why step 4 depends on that window and step 2 does not.
const MISSED: u64 = 4 * moho_abi::clock::NANOSECONDS_PER_SECOND;

/// **Publish `wall` (nanoseconds) to the clock page, and return the offset it published**, so a
/// caller can turn any later wall time on that page into a reading of the same counter.
fn publish_at(t: &Spawned, set: bool, wall: u64) -> u64 {
    let phys = t.clock.expect("a clock-granted spawn");
    let state = if set {
        moho_abi::clock::State::SET
    } else {
        moho_abi::clock::State::SYNCHRONIZED
    };
    // SAFETY: the frame `spawn_timetable_with` allocated for this test, through the direct map.
    let page = unsafe {
        moho_abi::clock::ClockWriter::new(
            mmu::phys_to_virt(PhysicalMemoryAddress::new(phys)).get() as *mut _
        )
    };
    let offset = moho_abi::clock::offset_for(wall, super::clock_service::monotonic_nanoseconds());
    page.publish(state, offset);
    offset
}

/// **Publish [`LEAD`] before 02:00, as an operator's `SET` if `set`, and return the 02:00 line's
/// report**, which must arrive at or after 02:00 on the page's clock.
///
/// The bound is one-sided, so a slow host only makes a report later; without it a timetable that
/// fired a minute early met no assertion. A missed publication is published again, never failed,
/// and the retry is always `SYNCED`, never `SET`, which would clear the stamp a slow report relies
/// on and fire twice. So a step-4 `SET` the timetable never read is not retried into existence, and
/// that case needs a pass within [`LEAD`] plus [`MISSED`]. The case analysis is in
/// nifeos/record:notes/scheduled-execution/the-guest-tests.md.
fn fires_at_two(t: &Spawned, set: bool) -> u64 {
    const ATTEMPTS: u32 = 5;
    let due = TWO_AM - publish_at(t, set, TWO_AM - LEAD);
    let mut retry_at = due + MISSED;
    for _ in 0..ATTEMPTS {
        if let Some(r) = report_until(t, retry_at) {
            let now = super::clock_service::monotonic_nanoseconds();
            assert!(
                now >= due,
                "the 02:00 line reported {} ms before 02:00 on the page's clock",
                (due - now) / 1_000_000
            );
            return r;
        }
        retry_at = TWO_AM - publish_at(t, false, TWO_AM - LEAD) + MISSED;
    }
    panic!("the 02:00 line never fired across {ATTEMPTS} publications a second before it")
}

/// **A calendar entry keeps a time of day by a clock it was granted, and a step moves it by S3**
/// (milestone 129, G5 as ruled with its step rule; nifeos/record:notes/scheduled-execution/calendar-grammar-g5.md).
///
/// The timetable is granted the clock page at `timetable::contract::CLOCK_SLOT`, starting UNKNOWN,
/// and the test is its registrar and its clock. Counted, never timed: each assertion is the
/// identity of the next report, so a fire while the clock was unknown, or a second fire after a
/// backward step, puts a report where another is expected. No assertion depends on when the
/// timetable reads the page, which nothing tells the test. The five steps, and why each one's
/// publications are safe, are in nifeos/record:notes/scheduled-execution/the-guest-tests.md.
#[test_case]
fn a_calendar_entry_keeps_time_by_its_granted_clock_and_a_step_moves_it_by_s3() {
    use timetable::registration as r;
    let mut t = spawn_timetable_with(
        &["least_authority_demo", "date"],
        0,
        true,
        false,
        true,
        TIMETABLE_BUDGET_PAGES,
    );
    let page = t.page.take().expect("a registrar-mode spawn maps a page");

    // ---- 1. registered with the clock unknown ----
    send_replace(
        page,
        1,
        b"every day at 02:00 least_authority_demo 3\nevery day at 03:00 date\n",
    );
    await_reply(&t, page, 1);
    let (status, _, verdicts, plan) = read_reply(page, 1);
    assert_eq!(status, r::STATUS_REPLACED);
    assert_eq!(
        r::verdict_of(verdicts, 0),
        r::KIND_FIRES,
        "a clock-granted timetable admits it"
    );
    assert_eq!(
        r::verdict_of(verdicts, 1),
        r::KIND_FIRES,
        "and endows `date` with the clock"
    );
    assert!(
        core::str::from_utf8(plan)
            .unwrap()
            .contains("FREQ=DAILY;BYHOUR=2;BYMINUTE=0 (UTC)"),
        "the plan names the line as the RRULE it is",
    );

    // ---- 2. known just before 02:00, and the clock runs on to 02:00 ----
    assert_eq!(
        fires_at_two(&t, false),
        9,
        "02:00 fires when the clock reaches it"
    );

    // ---- 3. back to 01:30, then forward to 03:05 ----
    publish(&t, false, 1, 30, 0);
    publish(&t, false, 3, 5, 0);
    let mut buf = [0u8; 256];
    let n = line(t.reports, &mut buf).expect("the scheduled `date` said nothing");
    let said = core::str::from_utf8(&buf[..n]).expect("date printed non-UTF-8");
    assert!(
        said.contains("2026-10-06") && said.contains("03:05"),
        "the scheduled `date` read the clock page it was endowed with: {said}",
    );
    assert!(line(t.reports, &mut buf).is_none(), "and ended its stream");

    // ---- 4. an operator SET back before 02:00 ----
    assert_eq!(
        fires_at_two(&t, true),
        9,
        "a SET cleared the stamp, so 02:00 fires again as the clock reaches it"
    );

    // ---- 5. empty ----
    send_replace(page, 2, b"");
    await_reply(&t, page, 2);
    assert_eq!(read_reply(page, 2).0, r::STATUS_EMPTIED);
    while exited(&t).is_none() {
        crate::sched::yield_now();
    }
    assert_eq!(exited(&t), Some(0));
    t.reclaim();
}
