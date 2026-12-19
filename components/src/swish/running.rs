//! **Running a program**: the argv and grant pages, the words grant, `run_image` and the
//! manifest note, `dir_grant`, `spawn`, draining what a child prints and its second stream, and
//! `outcome`.
//!
//! One of the modules §273 (the shell program becomes a directory of modules) lays out. The design
//! is in `nifeos/record:notes/swish-language/running.md`.
//!
//! Name: provisional 2026-10-11 (UTC), milestone 844's lane. calef deferred every module name
//! in §273 to a name-ratification pass.

use moho_abi::rights;

use super::*;

/// **The window a line's argvs are written through** (milestone 205 (how a foreign program is told
/// what to do), DECISIONS §170): one page per pipeline stage at the bottom of [`IMAGE_WINDOW`], below
/// the grant pages and the image, so their page tables come from [`IMAGE_TABLE_PAGES`] as the image's
/// do.
pub(super) const ARGV_VA: u64 = IMAGE_WINDOW;
/// **And the window a stage's grant page is written through** (milestone 205's designation half,
/// milestone 1122 (every name travels on a page)): one page per stage, above the argv pages and
/// below [`IMAGE_VA`], so [`IMAGE_TABLE_PAGES`] pays for these tables too.
const SET_VA: u64 = ARGV_VA + line::MAXIMUM_STAGES as u64 * spawn_protocol::IMAGE_PAGE;

/// **One line's argv, written and waiting to be sent**: the one-page region it was carved from and
/// the frame in it. The frame travels to the progenitor narrowed to `READ` (`spawn_protocol::PROGRAM_ARGUMENTS_BIT`)
/// and the progenitor copies it before the child runs, so the region goes back as soon as the
/// child has answered.
#[derive(Clone, Copy)]
pub(super) struct Argv {
    staging: u64,
    pub(super) frame: u64,
}

/// **Write `cmd`'s words onto a fresh frame**, through window `stage`, with `grant_plan::write_argument_page`, or
/// say why not: `Err(Some)` is a refusal about the line, `Err(None)` is this shell's budget.
/// Nothing is sent either way. The planner already ran `check_words` on the same bytes, so a
/// refusal here is not expected; it is handled rather than unwrapped because a shell that panics
/// takes the prompt with it.
pub(super) fn assemble_argv(cmd: &[u8], stage: usize) -> Result<Argv, Option<Error>> {
    let va = ARGV_VA + stage as u64 * spawn_protocol::IMAGE_PAGE;
    let a = fresh_page(va).ok_or(None)?;
    // SAFETY: `va` is one page this shell just mapped read/write, fresh, and nothing else reaches
    // it until the frame is sent; the borrow ends before this function returns.
    let page = unsafe { &mut *(va as *mut [u8; spawn_protocol::IMAGE_PAGE as usize]) };
    match grant_plan::write_argument_page(cmd, page) {
        Ok(_) => Ok(a),
        Err(r) => {
            release_argv(a, true);
            Err(Some(r))
        }
    }
}

/// **A fresh one-page region and its frame, mapped read/write at `va`**, or `None` if this shell's
/// budget cannot pay for it. What an argv and a grant page are each written on.
pub(super) fn fresh_page(va: u64) -> Option<Argv> {
    if !prime_image_window() {
        return None;
    }
    let staging = memory_region_split(1)?;
    match u64::try_from(user_mode_runtime::retype_into_page_frame(staging)) {
        Ok(frame) if map_window_frame(frame, va) => Some(Argv { staging, frame }),
        Ok(frame) => {
            capability_delete(frame);
            release_region(staging);
            None
        }
        Err(_) => {
            release_region(staging);
            None
        }
    }
}

/// **A directory grant, ready to send** (milestone 205, §170 clauses 2 to 5, milestone 1122): the
/// two `START` word triples every directory grant travels as, the page the granted directory and
/// any name set are written on, and whether the grant is a set of names rather than the whole
/// directory (`spawn_protocol::NAMESET_BIT`).
#[derive(Clone, Copy)]
pub(super) struct WordsGrant {
    pub(super) words: DirWords,
    pub(super) page: Argv,
    pub(super) set: bool,
}

/// **Turn a word designation into what the progenitor builds it from**, through grant window
/// `stage`.
///
/// The caretaker descends into the current directory with `grant`'s rights, clamped by the
/// progenitor: a `fs_nameset_caretaker` with the set on the grant page, or for `.` a
/// `fs_subtree_caretaker`. `Err(Some(sentence))` is undeliverable and `Err(None)` the budget.
///
/// # BUGS
///
/// - A redirected job's drain can race the set's filter (`nifeos/record:notes/a-set-grant-at-the-prompt.md`)
///   until milestone 599 (a frame per filesystem client channel).
pub(super) fn words_grant(
    g: &GrantDir,
    grant: moho_abi::grant::WordGrant,
    stage: usize,
) -> Result<WordsGrant, Option<&'static [u8]>> {
    let dir = match g.directory.depth() {
        1 => g.directory.component(0).unwrap_or_default(),
        0 => {
            return Err(Some(
                b"  its words name things in the root of this shell's namespace, and a caretaker is\n  built by descending into a directory: `cd` into one first\n",
            ));
        }
        _ => {
            return Err(Some(
                b"  this shell is standing more than one level down, and the progenitor builds one\n  caretaker per grant; a deeper grant is a chain of them, which is not built\n",
            ));
        }
    };
    // **A directory in the mounted tree is named through the mount** (milestone 834 (ioping on nife and Linux)): the
    // progenitor builds the caretaker against the tree `spawn_protocol::in_mounted_tree` says.
    let mut routed = [0u8; caretaker_start_conventions::grant::MAXIMUM_NAME_BYTES];
    let dir = match g.side {
        grant_navigation::GrantSide::Own => dir,
        grant_navigation::GrantSide::Mounted => {
            let mount = spawn_protocol::MOUNTED_TREE_NAME;
            let n = mount.len() + 1 + dir.len();
            if n > routed.len() {
                return Err(Some(
                    b"  that directory's name, with the mount's in front, is longer than a granted name may be\n",
                ));
            }
            routed[..mount.len()].copy_from_slice(mount);
            routed[mount.len()] = b'/';
            routed[mount.len() + 1..n].copy_from_slice(dir);
            &routed[..n]
        }
    };
    let words = DirWords {
        caretaker: (
            0,
            0,
            caretaker_start_conventions::grant::specification(0, grant.rights()),
        ),
        child: (0, 0, 0),
    };
    let set = !g.names.is_empty();
    Ok(WordsGrant {
        words,
        page: grant_page(dir, g, set, stage)?,
        set,
    })
}

/// **Write a grant's directory and, when `with_names`, its names onto a fresh page**, through grant
/// window `stage`, as `caretaker_start_conventions::grant::write_page` lays it out: what the progenitor
/// copies into the caretaker. `Err(Some(sentence))` is a page the encoding refuses, which the
/// planner's own bounds make unexpected, and `Err(None)` the budget. Out of line, so the set it
/// encodes stays off its callers' frames.
#[inline(never)]
fn grant_page(
    dir: &[u8],
    g: &GrantDir,
    with_names: bool,
    stage: usize,
) -> Result<Argv, Option<&'static [u8]>> {
    let va = SET_VA + stage as u64 * spawn_protocol::IMAGE_PAGE;
    let page = fresh_page(va).ok_or(None)?;
    let mut list = [(&b""[..], false); caretaker_start_conventions::nameset::MAXIMUM_NAMES];
    let mut n = 0;
    if with_names {
        for (name, is_dir) in g.names.iter() {
            list[n] = (name, is_dir);
            n += 1;
        }
    }
    let mut set = [0u8; caretaker_start_conventions::nameset::MAXIMUM_BYTES];
    // SAFETY: `va` is one page this shell just mapped read/write, fresh, and nothing else reaches
    // it until the frame is sent; the borrow ends before this function returns.
    let out = unsafe { &mut *(va as *mut [u8; spawn_protocol::IMAGE_PAGE as usize]) };
    let written =
        caretaker_start_conventions::nameset::encode(&list[..n], &mut set).and_then(|len| {
            caretaker_start_conventions::grant::write_page(dir, true, &set[..len], out)
        });
    match written {
        Some(()) => Ok(page),
        None => {
            release_argv(page, true);
            Err(Some(
                b"  that is more names, or more bytes of name, than one grant carries\n",
            ))
        }
    }
}

/// **Write `name` alone onto a fresh page**, through grant window 0, as
/// `caretaker_start_conventions::grant::write_page` lays it out: a vouch's name (milestone 1122 (every
/// name travels on a page)). Window 0 is free, since no line is being started while a vouch is
/// asked. `None` when the budget cannot pay for the page or the name is longer than a page
/// carries, which [`vouched_name`](grant_plan::vouched_name) has already ruled out.
pub(super) fn name_page(name: &[u8]) -> Option<Argv> {
    let page = fresh_page(SET_VA)?;
    // SAFETY: `SET_VA` is one page this shell just mapped read/write, fresh, and nothing else
    // reaches it until the frame is sent; the borrow ends before this function returns.
    let out = unsafe { &mut *(SET_VA as *mut [u8; spawn_protocol::IMAGE_PAGE as usize]) };
    match caretaker_start_conventions::grant::write_page(name, false, &[], out) {
        Some(()) => Some(page),
        None => {
            release_argv(page, true);
            None
        }
    }
}

/// Send a directory grant's page, `READ` only (`spawn_protocol::DIRECTORY_GRANT_BIT`), after the argv's.
pub(super) fn send_grant_page(w: &WordsGrant) {
    user_mode_runtime::send_capability(SPAWN, w.page.frame, moho_abi::rights::READ, 0);
    capability_delete(w.page.frame);
}

/// Give back a directory grant's page.
pub(super) fn release_words_grant(w: &WordsGrant, unsent: bool) {
    release_argv(w.page, unsent);
}

/// Give back an argv's region, and its frame's slot if it was never sent.
pub(super) fn release_argv(a: Argv, unsent: bool) {
    if unsent {
        capability_delete(a.frame);
    }
    release_region(a.staging);
}

/// Give a region this shell split back to its budget with one `DESTROY`, then delete the slot.
/// A held job's `--mem` budget goes back through [`jobs::release_budget`] instead, which retries.
///
/// # BUGS
///
/// - The `DESTROY`'s answer is not read. A staging page holds no process, so one `DESTROY` is
///   enough; a region a job built in would not be.
pub(super) fn release_region(region: u64) {
    user_mode_runtime::destroy_memory_region(region);
    capability_delete(region);
}

/// **Where this shell writes what it sends the progenitor in frames**: the argv pages
/// ([`ARGV_VA`]), the name-set pages ([`SET_VA`]), then an image's frames ([`IMAGE_VA`], DECISIONS §219 option D).
pub(super) const IMAGE_WINDOW: u64 = moho_abi::layout::PAIR_PAGES
    .page(memory_address_kinds::VirtualCpuAddress::new(
        0x0000_0000_0400_0000,
    ))
    .start()
    .get();

/// **The window this shell writes an image's frames through**, above the name-set pages. At most
/// [`IMAGE_WINDOW_PAGES`] pages, which is 64 MiB and so crosses 2 MiB page-table spans.
/// A generation of the installed-programs table is read through its first pages while a line is
/// planned, before anything is staged (`read_generation` in `capabilities.rs`).
pub(super) const IMAGE_VA: u64 = SET_VA + line::MAXIMUM_STAGES as u64 * spawn_protocol::IMAGE_PAGE;

/// **The most pages of a file this shell sends** (64 MiB): the width of the window it writes them
/// through, which the progenitor's root keeps a growth margin for
/// (`program_table::root_growth::SHELL_IMAGE_WINDOW_PAGES`).
pub(super) const IMAGE_WINDOW_PAGES: u64 = program_table::root_growth::SHELL_IMAGE_WINDOW_PAGES;

/// The first address past [`IMAGE_WINDOW`].
pub(super) const IMAGE_WINDOW_END: u64 = IMAGE_VA + IMAGE_WINDOW_PAGES * spawn_protocol::IMAGE_PAGE;

// The window stays in the pair band, clear of everything the progenitor maps here above it.
const _: () = assert!(IMAGE_WINDOW_END <= moho_abi::layout::PAIR_PAGES.end().get());

// The argv, grant and image pages lie inside the window the progenitor's root keeps a growth margin
// for: the root pays for this space's mapping records.
const _: () = assert!(program_table::root_growth::SHELL_STAGING_WINDOW.covers(
    ARGV_VA,
    (IMAGE_WINDOW_END - ARGV_VA) / spawn_protocol::IMAGE_PAGE
));

/// **The pages that pay for [`IMAGE_WINDOW`]'s page tables**, split off [`BUDGET`] once per shell
/// and never given back. A staging region's pages go back to [`BUDGET`] on `DESTROY` only if it is
/// the budget's most recent carve, so a page table allocated from the budget while staging would
/// strand every staging page. Tables, once, are the price of having no unmap (DECISIONS §162
/// (whether a holder can give up a mapping)).
///
/// One last-level table per 2 MiB span the window touches, and one more for the level above in
/// case the window is the first thing this shell maps in its gigabyte.
const IMAGE_TABLE_PAGES: u64 = (IMAGE_WINDOW_END - 1) / 0x20_0000 - IMAGE_WINDOW / 0x20_0000 + 2;

/// The region [`IMAGE_TABLE_PAGES`] describes, once split; [`u64::MAX`] until then.
static IMAGE_TABLES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(u64::MAX);

/// **Run a file by its bytes** (DECISIONS §219 (how the shell names an installed program to the
/// spawner) option D; milestone 198 (a package manager) rung 3a).
///
/// Sends the file's frames on the spawn endpoint under `IMAGE_BIT`; a digest the progenitor does
/// not find runs only under [`HOLDS_RUN_UNVOUCHED`], presented last. The line is bound against the
/// manifest note [`read_declared_notes`] finds (milestone 597 (a program carries its manifest in an
/// ELF note)), or `program_table::NO_NOTE_MANIFEST`, and every refusal sends nothing. The staging
/// region is destroyed once the answer is in, revoking the frames from both address spaces. The
/// session ledger page follows the last capability when the bytes' `INTERFACES` note declares it
/// (nifeos/nife#4873). See `nifeos/record:notes/swish-language/running.md` and `spawn_protocol`'s
/// BUGS.
pub(super) fn run_image(nav: &mut Nav, spec: ParsedInvocation) {
    let Some(PlannedImage {
        t,
        handle,
        size,
        m,
        e,
        ledger,
    }) = plan_image(nav, spec)
    else {
        return;
    };
    let pages = spawn_protocol::image_pages(size);
    if image_too_large_for_child(spec.program(), &m, &e, pages) {
        nav.close_in(t, handle);
        return;
    }
    let holds_run_unvouched = HOLDS_RUN_UNVOUCHED.load(core::sync::atomic::Ordering::Relaxed);

    let Some(ImageGrants {
        mem_slot,
        argv,
        set_grant,
        held,
        staging,
    }) = carve_image_grants(nav, spec, t, handle, &e, &m, pages)
    else {
        return;
    };

    let (w0, w1, w2) = spawn_protocol::request(
        size,
        e.program_argument,
        if mem_slot.is_some() {
            e.memory_grant_pages
        } else {
            0
        },
        spawn_protocol::Wiring {
            image: true,
            run_unvouched: holds_run_unvouched,
            program_arguments: argv.is_some(),
            directory_grant: set_grant.is_some(),
            nameset: set_grant.is_some_and(|w| w.set),
            held: true,
            // **The page the bytes declared** (nifeos/nife#4873), where a built-in program is
            // passed it from the shell's list instead.
            ledger,
            ..spawn_protocol::Wiring::default()
        },
    );
    send(SPAWN, w0, w1, w2);
    // The grant's data before the image's frames, the order the progenitor reads (`GRANT_WORDS`).
    if let Some(DirWords { caretaker, child }) = set_grant.map(|w| w.words) {
        send(SPAWN, caretaker.0, caretaker.1, caretaker.2);
        send(SPAWN, child.0, child.1, child.2);
    }
    let read_ok = send_frames(t.slot, handle, pages, staging);
    nav.close_in(t, handle);
    // The argv's frame follows the image's, before every other capability (`spawn_protocol::PROGRAM_ARGUMENTS_BIT`).
    if let Some(a) = argv {
        user_mode_runtime::send_capability(SPAWN, a.frame, moho_abi::rights::READ, 0);
        capability_delete(a.frame);
    }
    if let Some(w) = &set_grant {
        send_grant_page(w);
    }
    send_image_capabilities(held, mem_slot, ledger, holds_run_unvouched);

    let (answer, label, w2) = receive(RESULT);
    // The frames are spent once the progenitor answers: the child was built from them, or will not
    // be. Destroying the region revokes every mapping of them, ours and the progenitor's, and
    // returns the pages, since staging is the budget's most recent carve, above the child's.
    user_mode_runtime::destroy_memory_region(staging);
    capability_delete(staging);
    if answer == spawn_protocol::SPAWN_OK {
        let tcb = receive_capability(RESULT).1;
        foreground_held(program_table::IMAGE_ROW, &e, label, image_outcome);
        held::collect(held.region, label);
        process_builder::forget_thread_control_block(tcb);
    } else {
        // The progenitor has reclaimed the region; this shell's slot for it is stale.
        capability_delete(held.region);
        if m.output.is_byte_stream() {
            drain_text_with(&mut || Some((answer, 0, 0)));
        } else {
            image_answer(e, answer, label, w2);
        }
    }
    if let Some(slot) = mem_slot {
        jobs::release_budget(slot, program_table::IMAGE_ROW);
    }
    if !read_ok {
        print(b"  (this shell could not read the whole file, so those were not its bytes)\n");
    }
    if let Some(w) = &set_grant {
        release_words_grant(w, false);
    }
    if let Some(a) = argv {
        release_argv(a, false);
    }
}

/// **Send the capabilities an image request promised**, in protocol order after the frames and
/// grants: the child's region and exit, any `--mem` budget, the session ledger page when the bytes
/// declared it, and last the unvouched presentation.
///
/// The child's region and exit are as any held job's (`spawn_protocol::HELD_BIT`): the caller pays
/// for the child (the image-bound ruling of 2026-12-09 UTC), so the progenitor builds it from this
/// shell's budget rather than a pool of its own. An image declares no share view.
fn send_image_capabilities(
    held: Minted,
    mem_slot: Option<u64>,
    ledger: bool,
    holds_run_unvouched: bool,
) {
    delegate(held.region, moho_abi::rights::ALL);
    delegate(
        held.exit,
        moho_abi::rights::READ
            | moho_abi::rights::WRITE
            | moho_abi::rights::GRANT
            | moho_abi::rights::ENUMERATE,
    );
    if let Some(slot) = mem_slot {
        // Every right: the progenitor builds the child from it, and since milestone 824 (a retype
        // mints no right its budget lacks) what it builds carries the budget's rights. Kept, as a
        // held job's budget is, and destroyed with the job's region.
        delegate(slot, moho_abi::rights::ALL);
    }
    // **The session ledger page, the last capability**, after the machine page's place in a plain
    // spawn (`spawn_protocol::LEDGER_BIT`): passed only when the bytes declared the interface.
    delegate_ledger_page(ledger);
    // **The presentation, last** (`spawn_protocol::RUN_UNVOUCHED_BIT`): one word on the endpoint
    // only a holder can reach. Sent on every image request this session makes, vouched or not,
    // because the shell cannot know the verdict and the progenitor is waiting for it either way.
    if holds_run_unvouched {
        send(spawn_protocol::RUN_UNVOUCHED_SLOT, 0, 0, 0);
    }
}

/// **What an image's one word says**: a refusal of the progenitor's, or the program's own answer.
/// `w1` and `w2` are the interface and versions an interface refusal carries.
fn image_answer(e: Endowment, answer: u64, w1: u64, w2: u64) {
    // The progenitor words an image can be answered with sit at the top of `u64`
    // (`SPAWN_REFUSED_BY_MANIFEST` is the lowest of the four `outcome` says; `SPAWN_NO_DISPLAY`,
    // below it, answers only a `graphical_terminal` launch, and the three interface refusals,
    // lower still, carry an interface and versions in the other words); anything else is the
    // program's own answer, which no row renders for an image.
    if answer == spawn_protocol::SPAWN_INTERFACE_NOT_SERVED {
        refused();
        swish::write_interface_not_served(w1, w2, &mut print);
    } else if answer == spawn_protocol::SPAWN_INTERFACE_UNKNOWN {
        refused();
        swish::write_interface_unknown(w1, w2, &mut print);
    } else if answer == spawn_protocol::SPAWN_INTERFACE_UNDECLARED {
        refused();
        swish::write_interface_undeclared(w1, &mut print);
    } else if answer >= spawn_protocol::SPAWN_REFUSED_BY_MANIFEST || swish::was_not_spawned(answer)
    {
        // Every such word is answered before any row's own sentence, so the stand-in row
        // (`program_table::IMAGE_ROW`) is never read.
        outcome(program_table::IMAGE_ROW, e, answer);
    } else {
        print(b"  it answered ");
        print_num(answer);
        print(b"\n");
    }
}

/// [`image_answer`] for a running image's one word, which carries no interface.
fn image_outcome(_: Program, e: Endowment, answer: u64) {
    image_answer(e, answer, 0, 0);
}

/// What [`plan_image`] read and decided: the open file, its size, the manifest the line was bound
/// against, the endowment, and whether a spawn sends the session's ledger page.
struct PlannedImage {
    t: Tree,
    handle: u64,
    size: u64,
    m: moho_abi::grant::Manifest,
    e: Endowment,
    ledger: bool,
}

/// [`run_image`]'s first half: open the file, read its notes, and bind the line against the
/// manifest it carries. Each refusal closes the file and says why, and the answer is `None`.
fn plan_image(nav: &mut Nav, spec: ParsedInvocation) -> Option<PlannedImage> {
    if nav.dir.is_none() {
        say(Say::NoDirectory);
        return None;
    }
    let (t, handle, size) = open_for_bytes(nav, spec.program())?;
    let declared = match read_declared_notes(t.slot, handle, size) {
        Ok(d) => d,
        Err(r) => {
            nav.close(handle);
            refused();
            print(swish::image_refusal_sentence(r));
            return None;
        }
    };
    let ledger = image_is_passed_ledger_page(declared.ledger_page);
    let m = declared.manifest.unwrap_or(program_table::NO_NOTE_MANIFEST);
    if !program_table::image_can_carry(&m) {
        nav.close(handle);
        refused();
        print(swish::image_refusal_sentence(
            program_table::ImageRefusal::NotCarried,
        ));
        return None;
    }
    // **Expanded, or designated, once the note says which** (milestone 205): bytes that hear words
    // have their words designated rather than their patterns expanded, and only the note says
    // whether these do.
    let expanded = match m.program_argument {
        moho_abi::grant::ProgramArgumentDeclaration::Words(grant) => {
            swish::designation(spec.line(), grant, &mut |token| nav.expand(token))
        }
        _ => expansion(nav, &spec),
    };
    let expanded = match expanded {
        Ok(e) => e,
        Err(said) => {
            nav.close(handle);
            match said {
                Say::Cannot(r) => refuse(spec, r),
                said => say(said),
            }
            return None;
        }
    };
    let e = match grant_plan::plan_against(&spec, m, &holdings(nav), &expanded) {
        Ok(e) => e,
        Err(r) => {
            nav.close(handle);
            refuse(spec, r);
            return None;
        }
    };
    Some(PlannedImage {
        t,
        handle,
        size,
        m,
        e,
        ledger,
    })
}

/// What [`carve_image_grants`] split off this shell's budget for one image.
struct ImageGrants {
    mem_slot: Option<u64>,
    argv: Option<Argv>,
    set_grant: Option<WordsGrant>,
    held: Minted,
    staging: u64,
}

/// [`run_image`]'s carving, in budget order: the window's tables, any `--mem` region, the argv,
/// the words grant, the child's region and the staging region. Each failure closes the file, gives back what was
/// carved, says why, and answers `None`.
fn carve_image_grants(
    nav: &mut Nav,
    spec: ParsedInvocation,
    t: Tree,
    handle: u64,
    e: &Endowment,
    m: &moho_abi::grant::Manifest,
    pages: u64,
) -> Option<ImageGrants> {
    // The window's tables first (once), then any `--mem` region, then the staging region, so
    // staging is the top of the budget when it is destroyed. See [`IMAGE_TABLE_PAGES`].
    if !prime_image_window() {
        nav.close_in(t, handle);
        out_of_budget();
        return None;
    }
    let mem_slot = if e.memory_grant_pages > 0 {
        memory_region_split(e.memory_grant_pages)
    } else {
        None
    };
    // **Bytes whose note says they hear words get the line as their argv** (milestone 205 (how a
    // foreign program is told what to do)), which is how an installed `rg` hears its pattern. The
    // line's first word is the path it was run by, so that is `argv[0]`. Its region is carved
    // below staging, so staging is still the top when it goes; a program that hears words takes no
    // `--mem` (`program_table::image_can_carry`), so nothing sits between the two.
    let argv = if program_table::image_hears_words(m) {
        match assemble_argv(spec.line(), 0) {
            Ok(a) => Some(a),
            Err(why) => {
                nav.close_in(t, handle);
                match why {
                    Some(r) => refuse(spec, r),
                    None => out_of_budget(),
                }
                return None;
            }
        }
    } else {
        None
    };
    // **And what its words designated** (milestone 205's designation half), on a page carved
    // after the argv's and still below staging.
    let set_grant = match (e.directory, m.program_argument) {
        (Some(g), moho_abi::grant::ProgramArgumentDeclaration::Words(grant)) => {
            match words_grant(&g, grant, 0) {
                Ok(w) => Some(w),
                Err(why) => {
                    nav.close_in(t, handle);
                    if let Some(a) = argv {
                        release_argv(a, true);
                    }
                    match why {
                        Some(sentence) => {
                            refused();
                            print(sentence);
                        }
                        None => out_of_budget(),
                    }
                    return None;
                }
            }
        }
        _ => None,
    };
    // **The child's region, below staging** (the image-bound ruling of 2026-12-09 UTC): sized as
    // the progenitor sized it from its own pool before, the image's pages and a region of its
    // runtime, so staging is still the top when it goes and the child's pages come back after.
    let startup = if argv.is_some() {
        moho_abi::grant::StartupContract::Std
    } else {
        moho_abi::grant::StartupContract::Native
    };
    let child_pages =
        program_table::image_region_pages(pages, startup, program_table::JOB_REGION_PAGES);
    let minted = mint_held(child_pages);
    let staging = minted.as_ref().and_then(|_| memory_region_split(pages));
    let (Some(held), Some(staging)) = (minted, staging) else {
        nav.close_in(t, handle);
        if let Some(h) = minted {
            release_region(h.region);
        }
        if let Some(m) = mem_slot {
            capability_delete(m);
        }
        if let Some(w) = &set_grant {
            release_words_grant(w, true);
        }
        if let Some(a) = argv {
            release_argv(a, true);
        }
        out_of_budget();
        return None;
    };
    Some(ImageGrants {
        mem_slot,
        argv,
        set_grant,
        held,
        staging,
    })
}

/// The first page of a file whose manifest note is being read, and the note segment it points at.
/// Statics rather than locals because two pages on the stack would take
/// the frame past the guard page `script/stack-frame-check` holds every frame to.
pub(super) static mut NOTE_HEAD: [u8; moho_abi::file_system::PAGE_BYTES] =
    [0; moho_abi::file_system::PAGE_BYTES];
pub(super) static mut NOTE_SEGMENT: [u8; moho_abi::file_system::PAGE_BYTES] =
    [0; moho_abi::file_system::PAGE_BYTES];

/// **What the open file's notes say that a spawn decides from**: the manifest the line is bound
/// against, and whether the bytes' `INTERFACES` note declares the session ledger page
/// (nifeos/nife#4873).
pub(super) struct DeclaredNotes {
    pub(super) manifest: Option<moho_abi::grant::Manifest>,
    pub(super) ledger_page: bool,
}

/// **The manifest the open file `handle` carries in its own bytes** (milestone 597 (a program
/// carries its manifest in an ELF note)), or `None`. See [`read_declared_notes`].
pub(super) fn read_manifest_note(
    dir: u64,
    handle: u64,
    size: u64,
) -> Result<Option<moho_abi::grant::Manifest>, program_table::ImageRefusal> {
    Ok(read_declared_notes(dir, handle, size)?.manifest)
}

/// **The manifest and the ledger page declaration the open file `handle` carries in its own
/// bytes**, read the way the progenitor reads its copy: `PT_NOTE` headers from the first page, each
/// note segment searched whole, decoded by `moho_abi::capability_manifest_note::decode`,
/// `moho_abi::capability_manifest_note::decode_owner_grants` and `moho_abi::interfaces_note::Interfaces::decode`.
/// An `OWNER_GRANTS` note is merged into the manifest, and a manifest note absent beside an
/// `OWNER_GRANTS` note starts from `NO_NOTE_MANIFEST`. A first page that is not an ELF header
/// holding its program headers declares neither. A note that cannot be read, or a note segment over
/// one page, is `Err`. An `INTERFACES` note that does not decode declares no ledger page here; the
/// loader refuses the bytes, so the shell sends them and lets that refusal be the one a person
/// reads. See `nifeos/record:notes/swish-language/running.md`, "The manifest note".
pub(super) fn read_declared_notes(
    dir: u64,
    handle: u64,
    size: u64,
) -> Result<DeclaredNotes, program_table::ImageRefusal> {
    use program_table::ImageRefusal::Unreadable;
    // SAFETY: this shell is one thread, and these two statics are used here and nowhere else, so
    // no other reference to either is live.
    let head = unsafe { &mut *core::ptr::addr_of_mut!(NOTE_HEAD) };
    // SAFETY: as above; a distinct static, so the two borrows do not alias.
    let seg_buf = unsafe { &mut *core::ptr::addr_of_mut!(NOTE_SEGMENT) };
    let head_len = (size as usize).min(head.len());
    if read_at(dir, handle, 0, &mut head[..head_len]).is_none() {
        return Err(Unreadable);
    }
    let mut manifest = None;
    let mut owner_grants = moho_abi::capability_manifest_note::OwnerGrants::NONE;
    let mut ledger_page = false;
    if let Ok(segs) = static_elf::NoteSegments::from_head(&head[..head_len]) {
        let mut manifest_search = static_elf::NoteSearch::new(
            moho_abi::capability_manifest_note::OWNER,
            moho_abi::capability_manifest_note::MANIFEST,
        );
        let mut owner_search = static_elf::NoteSearch::new(
            moho_abi::capability_manifest_note::OWNER,
            moho_abi::capability_manifest_note::OWNER_GRANTS,
        );
        let mut interfaces_search = static_elf::NoteSearch::new(
            moho_abi::capability_manifest_note::OWNER,
            moho_abi::interfaces_note::INTERFACES,
        );
        for seg in segs {
            let r = seg.range(size as usize).map_err(|_| Unreadable)?;
            let len = r.len();
            if len > seg_buf.len()
                || read_at(dir, handle, r.start as u64, &mut seg_buf[..len]).is_none()
            {
                return Err(Unreadable);
            }
            if let Some(d) = manifest_search
                .segment(&seg_buf[..len], seg.alignment())
                .map_err(|_| Unreadable)?
            {
                manifest =
                    Some(moho_abi::capability_manifest_note::decode(d).map_err(|_| Unreadable)?);
            }
            if let Some(d) = owner_search
                .segment(&seg_buf[..len], seg.alignment())
                .map_err(|_| Unreadable)?
            {
                owner_grants = moho_abi::capability_manifest_note::decode_owner_grants(d)
                    .map_err(|_| Unreadable)?;
            }
            if let Some(d) = interfaces_search
                .segment(&seg_buf[..len], seg.alignment())
                .map_err(|_| Unreadable)?
            {
                ledger_page = moho_abi::interfaces_note::Interfaces::decode(d)
                    .is_ok_and(|declared| swish::declares_ledger_page(&declared));
            }
        }
    }
    if !owner_grants.is_empty() {
        let mut m = manifest.unwrap_or(program_table::NO_NOTE_MANIFEST);
        owner_grants.merge(&mut m);
        manifest = Some(m);
    }
    Ok(DeclaredNotes {
        manifest,
        ledger_page,
    })
}

/// Fill `out` from the open file `handle` starting at byte `offset`, through the shared file page.
/// `None` if the file ends or a read fails before `out` is full.
pub(super) fn read_at(dir: u64, handle: u64, offset: u64, out: &mut [u8]) -> Option<()> {
    let mut done = 0usize;
    while done < out.len() {
        let want = (out.len() - done).min(PAGE as usize) as u64;
        let n = call(
            dir,
            file_system::request(file_system::Operation::READ, handle, want)
                .expect("a request the contract packs"),
            offset + done as u64,
        )
        .0 as i64;
        if n <= 0 {
            return None;
        }
        let n = (n as usize).min(out.len() - done);
        get_page_at(0, &mut out[done..done + n]);
        done += n;
    }
    Some(())
}

/// **Say that a region could not be had**, and fail the command: at the session's ceiling when
/// the spawn service last refused there ([`swish::write_at_ceiling`]), otherwise that this shell's
/// budget is spent.
pub(super) fn out_of_budget() {
    failed();
    match last_ceiling_refusal() {
        Some((left, asked)) => swish::write_at_ceiling(left, asked, &mut print),
        None => print(b"  this shell's memory budget is exhausted; nothing left to grant\n"),
    }
}

/// **Open the file `path` names, for its bytes**, the way `<` would: walk the lead, open the last
/// component. Returns the tree it is in (either, in a two-grant shell), the handle and the size, or
/// prints why not and returns `None`. A file that
/// is empty or larger than [`IMAGE_WINDOW_PAGES`] is refused here, before anything is sent, because
/// both a §219 image and a vouched file travel through that window.
pub(super) fn open_for_bytes(nav: &mut Nav, path: &[u8]) -> Option<(Tree, u64, u64)> {
    let p = match nav.plan_name_path(path) {
        Ok(planned) => planned,
        Err(said) => {
            say(said);
            return None;
        }
    };
    let Some((lead, name)) = p.split_last_component() else {
        refused();
        print(b"  that path ends in a directory, not a file\n");
        return None;
    };
    let w = match nav.walk_steps(p.is_from_root(), lead) {
        Ok(w) => w,
        Err(said) => {
            say(said);
            return None;
        }
    };
    let t = w.tree;
    let opened = nav.name_call_in(t, file_system::Operation::OPEN, w.handle, name, 0);
    nav.unwind(&w);
    if opened < 0 {
        say(Say::Failed(opened));
        return None;
    }
    let handle = opened as u64;
    let size = call(
        t.slot,
        file_system::request(file_system::Operation::FSTAT, handle, 0)
            .expect("a request the contract packs"),
        0,
    )
    .0 as i64;
    if size <= 0 || spawn_protocol::image_pages(size as u64) > IMAGE_WINDOW_PAGES {
        nav.close_in(t, handle);
        refused();
        print(b"  that file is empty, or larger than this shell sends (64 MiB)\n");
        return None;
    }
    Some((t, handle, size as u64))
}

/// Split [`IMAGE_TABLE_PAGES`] off the budget once per shell, before any staging region, so the
/// window's page tables never come from the budget above one. `false` if the budget could not pay.
pub(super) fn prime_image_window() -> bool {
    use core::sync::atomic::Ordering::Relaxed;
    if IMAGE_TABLES.load(Relaxed) == u64::MAX {
        let Some(tables) = memory_region_split(IMAGE_TABLE_PAGES) else {
            return false;
        };
        IMAGE_TABLES.store(tables, Relaxed);
    }
    true
}

/// Map a frame read/write into [`IMAGE_WINDOW`], its page tables paid from [`IMAGE_TABLES`]. Only
/// after [`prime_image_window`] has answered `true`.
pub(super) fn map_window_frame(frame: u64, va: u64) -> bool {
    debug_assert!((IMAGE_WINDOW..IMAGE_WINDOW_END).contains(&va));
    let tables = IMAGE_TABLES.load(core::sync::atomic::Ordering::Relaxed);
    tables != u64::MAX && user_mode_runtime::map_page_frame(frame, va, true, tables)
}

/// **Send a file's bytes on the spawn endpoint as `pages` frames**, after a request that announced
/// them (DECISIONS §219 option D's image, or a `vouch`). One frame is held at a time:
/// retyped from `staging`, filled from the file, delegated narrowed to `READ`, deleted. Returns
/// whether every page was read; `false` still sends every announced frame, because the progenitor
/// is waiting for exactly that many and the messages behind them.
fn send_frames(dir: u64, handle: u64, pages: u64, staging: u64) -> bool {
    let mut read_ok = true;
    for i in 0..pages {
        let va = IMAGE_VA + i * PAGE;
        let Ok(frame) = u64::try_from(user_mode_runtime::retype_into_page_frame(staging)) else {
            // Only a full capability table or a kernel contradicting the budget lands here. The
            // progenitor then waits for a frame that never comes, and the prompt hangs; see
            // `spawn_protocol`'s BUGS.
            return false;
        };
        if map_window_frame(frame, va) {
            // SAFETY: `va` was just mapped read/write, one page.
            let window = unsafe { MappedWindow::new(va, PAGE) };
            let n = call(
                dir,
                file_system::request(file_system::Operation::READ, handle, PAGE)
                    .expect("a request the contract packs"),
                i * PAGE,
            )
            .0 as i64;
            if n < 0 {
                read_ok = false;
            } else {
                for at in 0..n as u64 {
                    window.write_volatile::<u8>(at, FS_WINDOW.read_volatile::<u8>(at));
                }
            }
        } else {
            read_ok = false;
        }
        user_mode_runtime::send_capability(SPAWN, frame, moho_abi::rights::READ, i);
        capability_delete(frame);
    }
    read_ok
}

/// **`vouch <file>`: the owner vouches for a file's bytes** (DECISIONS §221 (the boot prompt is the
/// owner's console), ruling 1): one activation request on the spawn endpoint, carrying the file's
/// bytes exactly as [`run_image`] sends an executable's, so the progenitor hashes its own copy, and
/// then the name to record them under. One reply names the generation live afterwards.
///
/// It stays here, on the endpoint only the owner's console holds, because `jig`'s installer
/// endpoint refuses a vouch (milestone 809 (the package client becomes a program)). The shell never
/// reads or writes `activation/` itself here; §221 ruled that this prompt, the owner's console, may.
pub(super) fn vouch(nav: &mut Nav, path: Option<&[u8]>) {
    use spawn_protocol::{Activation, ActivationStatus as S};
    let Some(path) = path else {
        refused();
        print(swish::VOUCH_USAGE);
        return;
    };
    if nav.dir.is_none() {
        return say(Say::NoDirectory);
    }
    let Some(name) = grant_plan::vouched_name(path) else {
        refused();
        print(swish::VOUCH_USAGE);
        return;
    };
    let Some((t, handle, size)) = open_for_bytes(nav, path) else {
        return;
    };
    // **The owner sees what the note asks before vouching** (decision 339, F3 A): the same list
    // and the same words `jig install` prints, then one yes. An isolated child cannot vouch and
    // sends its request to be refused by the service, so it asks nothing.
    if !SINK_MODE.load(core::sync::atomic::Ordering::Relaxed) {
        match vouch_confirmation::print_asks(t.slot, handle, size, path) {
            Err(r) => {
                nav.close_in(t, handle);
                refused();
                print(swish::image_refusal_sentence(r));
                return;
            }
            Ok(true) if !ask_owner(nav, b"grant these and vouch? [y/N] ") => {
                nav.close_in(t, handle);
                refused();
                print(b"  not vouched; nothing was granted\n");
                return;
            }
            Ok(_) => {}
        }
    }
    let pages = spawn_protocol::image_pages(size);
    let staging = if prime_image_window() {
        memory_region_split(pages)
    } else {
        None
    };
    let Some(staging) = staging else {
        nav.close_in(t, handle);
        return out_of_budget();
    };
    // **Every region this line needs is made before its first message to the progenitor.** From
    // J6 on, a region is a request whose answer arrives on `RESULT`, so a request made between
    // the frames and the name would be read by the progenitor's activation handler, and one made
    // while the exchange is open could read its answer as the region's. The progenitor's copy is
    // this shell's to pay for (the image-bound ruling of 2026-12-09 UTC): a region of as many
    // pages follows the frames, or a plain message where none could be split, which the
    // progenitor answers `NoMemory`. The name follows on one `READ` frame, laid out as a
    // caretaker's granted name is (milestone 1122 (every name travels on a page)); a plain
    // message goes in its place where no page could be made, which the progenitor reads as a name
    // nothing holds.
    let lent = memory_region_split(pages);
    let page = name_page(name);
    let (w0, w1, w2) = spawn_protocol::activation_request(Activation::Vouch, size);
    send(SPAWN, w0, w1, w2);
    let read_ok = send_frames(t.slot, handle, pages, staging);
    nav.close_in(t, handle);
    match lent {
        Some(r) => delegate(r, rights::ALL),
        None => {
            send(SPAWN, 0, 0, 0);
        }
    }
    match page {
        Some(p) => user_mode_runtime::send_capability(SPAWN, p.frame, rights::READ, 0),
        None => send(SPAWN, 0, 0, 0),
    };
    let (r0, r1, _) = receive(RESULT);
    // The progenitor has copied the name by the time it answers, so the page goes back now.
    if let Some(p) = page {
        release_argv(p, true);
    }
    // The progenitor gave its copy back before it answered; the lent region, then staging, go
    // back to the budget in the order they were split.
    if let Some(r) = lent {
        user_mode_runtime::destroy_memory_region(r);
        capability_delete(r);
    }
    user_mode_runtime::destroy_memory_region(staging);
    capability_delete(staging);
    if !read_ok {
        print(b"  (this shell could not read the whole file, so those were not its bytes)\n");
    }
    let status = S::from_word(r0);
    match status {
        S::Done => {}
        S::StoreFailed | S::Unknown => failed(),
        _ => refused(),
    }
    swish::write_vouch(status, r1, &mut print);
}

/// Print a refusal in the capability model's voice, which is [`swish::write_refusal`]'s job: the
/// fixed half is `grant_plan`'s and the program name is supplied where one helps.
pub(super) fn refuse(spec: ParsedInvocation, refusal: Error) {
    refused();
    swish::write_refusal(&spec, refusal, &mut print);
}

/// One process's three `START` argument words, written by this shell and forwarded by the
/// progenitor without being read. `caretaker_start_conventions::grant`'s layout: two words of name, both
/// zero since every name travels on the grant page, and a spec carrying either a rights mask (a
/// caretaker's) or an option mask (a program's).
type StartWords = (u64, u64, u64);

/// **What a directory grant travels as**: one process's `START` words each, for the two processes a
/// grant is made of.
///
/// Named rather than a bare pair of tuples because the order is the wire's, and getting it backwards
/// would start `rm` with a caretaker's rights as its options. `spawn_protocol::GRANT_WORDS` is the
/// count on the other side.
#[derive(Clone, Copy)]
pub(super) struct DirWords {
    /// The caretaker's: the rights to ask for. The directory is on the grant page.
    pub(super) caretaker: StartWords,
    /// The confined program's: the options typed with it. Its operands are the set it is granted.
    pub(super) child: StartWords,
}

/// **Turn a planned directory grant into the two triples the progenitor needs**, and the directory
/// the grant page names, or into the sentence that says why it cannot be delivered (milestone 31
/// (a capability shell: designation is authorization) phase 3).
///
/// `Ok` is `(the caretaker's START words, the program's, the directory)`: the
/// `moho_abi::file_system::directory` rights (`REMOVE`, or `REMOVE_TREE` with `-r`), then `flags`.
/// The operand always rides a set of that one name (milestone 1122), which `fs_nameset_caretaker`
/// serves and [`spawn_dir_grant`] writes on the grant page, and the program is told
/// `grant::WHOLE_NAMESPACE`. Nothing between here and the process decodes the words. The namespace
/// root travels as an empty directory name, which the caretaker narrows with `file_system::Operation::NARROW`
/// (§173 (narrowing the root of the shell's namespace)). Refused with nothing spawned: a second
/// tree, a directory deeper than one level, and a set of more than one name. See
/// `nifeos/record:notes/swish-language/running.md`, "The directory grant".
pub(super) fn dir_grant(g: &GrantDir, flags: u64) -> Result<(DirWords, &[u8]), &'static [u8]> {
    // **A grant in a two-grant shell's second tree** (milestone 154). The progenitor builds the
    // caretaker by descending from the root of the one filesystem it holds, which is the first
    // tree's; the words below say nothing about which tree, so sending them for the second would
    // hand the program a directory of the same name in the *first*. Refused here, with nothing
    // spawned, until the spawn protocol carries the tree (the roadmap block's BUGS entry).
    if g.side != grant_navigation::GrantSide::Own {
        return Err(
            b"  that directory is in a mounted tree, and the progenitor builds a caretaker\n  from the root tree; a grant there is not built\n",
        );
    }
    // The directory the caretaker descends into. One component, because that is one `OPENDIR`; a
    // deeper path is a *chain* of caretakers (DECISIONS §92 names it as the case supervision was
    // chosen for) and the progenitor builds one. **The root of this shell's namespace has no name
    // to descend into, so its grant is an empty name**, which the caretaker reads as "narrow the
    // directory you hold" (`file_system::Operation::NARROW`, §173).
    let dir: &[u8] = match g.directory.depth() {
        0 => b"",
        1 => g.directory.component(0).unwrap_or_default(),
        _ => {
            return Err(
                b"  that directory is more than one level down, and the progenitor builds one caretaker \n  per grant; a deeper grant is a chain of them, which is not built\n",
            );
        }
    };
    if g.names.only().is_none() {
        return Err(
            b"  a set of names is delivered by a nameset caretaker, and the progenitor builds the subtree \n  one; name a single file\n",
        );
    }
    // What `-r` buys, stated as the difference between two capabilities rather than as a branch in
    // the program: REMOVE alone cannot even look at what is under the directory.
    let rights = if g.subtree {
        moho_abi::file_system::directory::rights::REMOVE_TREE
    } else {
        moho_abi::file_system::directory::rights::REMOVE
    };
    // `fs_nameset_caretaker::_start(name_lo, name_hi, spec)`, the rights alone.
    let caretaker = (
        0,
        0,
        caretaker_start_conventions::grant::specification(0, rights),
    );
    // `rm::_start(spec, name_lo, name_hi)`, whose spec carries the options where a caretaker's
    // carries rights: both are "what this process was started with".
    let child = (
        caretaker_start_conventions::grant::specification(
            caretaker_start_conventions::grant::WHOLE_NAMESPACE,
            flags,
        ),
        0,
        0,
    );
    Ok((DirWords { caretaker, child }, dir))
}

/// **What this shell holds of a job it starts** (milestone 933 (every job is built the way a
/// supervised job is)): the pages of the region the progenitor builds it from, which this shell
/// splits off its own budget so that it can tear the job down, and where the job goes if it runs
/// in the background. No `Hold` is the progenitor's pool and `job_undertaker`, which the pipeline
/// and image paths still use.
///
/// Name: provisional (milestone 933's lane, 2026-10-27 UTC).
pub(super) struct Hold<'a> {
    pub(super) pages: u64,
    pub(super) background: Option<&'a mut Jobs>,
}

/// The region and exit endpoint this shell minted for one held job, before the request.
#[derive(Clone, Copy)]
struct Minted {
    region: u64,
    exit: u64,
}

/// **The pages of the region a job is held in, or `None` when the progenitor builds it elsewhere**:
/// a supervised job (its own path), a file grant (refused before it gets here) and the graphical
/// terminal (the spawn service builds it from its own copies). An installer holder is held like any
/// other, its region sized for a package at the build ceiling (ruled 2026-12-09 UTC, maintainer
/// provisional). `line` is the typed line, whose verb narrows a manifest as it does at the
/// progenitor, so both sides count the same region (`program_table::job_region_pages`). `program`
/// is the row `e` was planned as.
pub(super) fn hold_pages(program: Program, e: &Endowment, line: &[u8]) -> Option<u64> {
    if e.interruptible || e.file.is_some() || program == Program::GraphicalTerminal {
        return None;
    }
    let mut verb = [0u8; moho_abi::grant::MAXIMUM_VERB_BYTES];
    let verb = grant_plan::line_verb(line, &mut verb);
    let manifest = program.narrowed_by_verb(&e.manifest, verb);
    Some(program_table::job_region_pages(
        &manifest,
        e.directory.is_some(),
    ))
}

/// **Whether this shell is an isolated child whose budget cannot hold a job**, having said so
/// (nifeos/nife#4773, ruled 2026-12-12 (UTC)). `pages` is the region the job would be held in
/// ([`hold_pages`]), and its `--mem` grant comes out of the same budget. Asked before anything is
/// split, so a job that does not fit is refused by name rather than failing partway. A job this
/// shell does not hold (`None`) takes nothing of its budget here.
fn too_large_for_child(name: &[u8], pages: Option<u64>, e: &Endowment) -> bool {
    match pages {
        Some(pages) => child_cannot_hold(name, pages + e.memory_grant_pages),
        None => false,
    }
}

/// **Whether this shell is an isolated child that cannot hold a file run by its path**, having said
/// so (nifeos/nife#4773). The file takes of this shell's budget its region, the frames it is staged
/// through (`pages`), and its `--mem` grant, as [`carve_image_grants`] splits them.
fn image_too_large_for_child(
    name: &[u8],
    m: &moho_abi::grant::Manifest,
    e: &Endowment,
    pages: u64,
) -> bool {
    let startup = if program_table::image_hears_words(m) {
        moho_abi::grant::StartupContract::Std
    } else {
        moho_abi::grant::StartupContract::Native
    };
    let needs = program_table::image_region_pages(pages, startup, program_table::JOB_REGION_PAGES)
        + pages
        + e.memory_grant_pages;
    child_cannot_hold(name, needs)
}

/// **Whether this shell is an isolated child that cannot hold a job taking `needs` pages of its
/// slice**, having said so ([`spawn_protocol::fits_in_isolated_child`]). The child reads its own
/// slice's size from its budget slot, and the boot shell answers `false` before reading anything:
/// its budget is not the child's, and what it cannot split it says as it always has.
pub(super) fn child_cannot_hold(name: &[u8], needs: u64) -> bool {
    if !super::entry::IS_CHILD.load(core::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    // A negative answer reads as 0, so every job is refused, with a sentence that says 0 pages.
    let slice = u64::try_from(user_mode_runtime::memory_region_usage(
        spawn_protocol::SHELL_CHILD_SLOTS.budget,
        moho_abi::usage::SIZE_PAGES,
    ))
    .unwrap_or(0);
    if spawn_protocol::fits_in_isolated_child(slice, needs) {
        return false;
    }
    refused();
    swish::write_too_large_for_child(
        name,
        needs,
        spawn_protocol::isolated_child_job_pages(slice),
        &mut print,
    );
    true
}

/// Split the region and make sure the exit endpoint exists, or say the budget is spent.
fn mint_held(pages: u64) -> Option<Minted> {
    // The endpoint first: it is a page retyped from the budget itself, and one retyped after the
    // region is split would leave the region short of being the budget's most recent carve, so its
    // pages would not come back when it is destroyed.
    let exit = held::exit_endpoint()?;
    let region = memory_region_split(pages)?;
    Some(Minted { region, exit })
}

/// Grant and spawn `program`. The one moment authority moves: split any memory grant off our own budget,
/// direct the progenitor to load the program, delegate the grant, and read the one answer that comes back.
/// With a [`Hold`] the progenitor builds the job from a region this shell splits off for it, and
/// the answer is the job's output and then its death, on this shell's own exit endpoint.
pub(super) fn spawn(program: Program, e: Endowment, argv: Option<Argv>, hold: Option<Hold<'_>>) {
    // Unreachable while `plan` refuses a `file:` without `holdings().dir`. If that flips, a file
    // grant must be refused loudly here, never dropped while the child runs without it.
    if e.file.is_some() {
        refused();
        print(
            b"  a file grant needs the progenitor to build the caretaker; this shell cannot deliver one yet\n",
        );
        release_unsent_argv(argv);
        return;
    }
    let Some((dir_words, set_grant)) = spawn_dir_grant(&e, argv) else {
        return;
    };
    // A memory grant is carved from the shell's own untyped. If our budget is spent, say so plainly
    // rather than sending the progenitor a promise we cannot keep.
    let mem_slot = if e.memory_grant_pages > 0 {
        match memory_region_split(e.memory_grant_pages) {
            Some(slot) => Some(slot),
            None => {
                out_of_budget();
                if let Some(w) = &set_grant {
                    release_words_grant(w, true);
                }
                release_unsent_argv(argv);
                return;
            }
        }
    } else {
        None
    };

    // After every split above, so that the job's region is the budget's most recent carve and
    // comes back whole when the job is torn down.
    let (held, background) = match hold {
        Some(Hold { pages, background }) => match mint_held(pages) {
            Some(m) => (Some(m), background),
            None => {
                out_of_budget();
                if let Some(slot) = mem_slot {
                    release_region(slot);
                }
                if let Some(w) = &set_grant {
                    release_words_grant(w, true);
                }
                release_unsent_argv(argv);
                return;
            }
        },
        None => (None, None),
    };

    let (w0, w1, w2) = plain_request(
        program,
        &e,
        argv.is_some(),
        dir_words.is_some(),
        set_grant.is_some_and(|w| w.set),
        held.as_ref().map(|_| background.is_some()),
    );
    send(SPAWN, w0, w1, w2);

    // **The grant's two data messages, before any delegation** (`spawn_protocol::GRANT_WORDS`): the
    // caretaker's three `START` words, then the confined program's. They go first because they are
    // data and the delegation is capabilities, and both sides read the order off the one wiring word.
    if let Some(DirWords { caretaker, child }) = dir_words {
        send(SPAWN, caretaker.0, caretaker.1, caretaker.2);
        send(SPAWN, child.0, child.1, child.2);
    }

    // **The argv's one frame, after the data and before every other capability**
    // (`spawn_protocol::PROGRAM_ARGUMENTS_BIT`), `READ` only: the progenitor copies it and can neither write it nor
    // pass it on. The slot goes now; the region waits for the child's answer.
    if let Some(a) = argv {
        user_mode_runtime::send_capability(SPAWN, a.frame, rights::READ, 0);
        capability_delete(a.frame);
    }
    // The grant page's frame follows the argv's (`spawn_protocol::DIRECTORY_GRANT_BIT`).
    if let Some(w) = &set_grant {
        send_grant_page(w);
    }

    // A held job's region and exit lead the delegation, after the interrupt pair a supervised job
    // sends and before the sink (`spawn_protocol::HELD_BIT`). The region goes with every right, as a
    // supervised job's does: the progenitor builds from it, and what it builds carries the budget's
    // rights. The exit goes `READ` for the supervision slot, `WRITE` for an answer, and `GRANT` so
    // the progenitor can badge a copy with the job's label.
    if let Some(m) = &held {
        delegate(m.region, rights::ALL);
        // `ENUMERATE` too, for a program that declares a process domain (`ps`): its domain is this
        // shell's, the threads of the jobs it holds.
        delegate(
            m.exit,
            rights::READ | rights::WRITE | rights::GRANT | rights::ENUMERATE,
        );
    }

    // The progenitor narrows the budget to `SPEND_ONLY` in the child.
    if let Some(slot) = mem_slot {
        // Every right: the progenitor builds the child from it, and since milestone 824 (a retype
        // mints no right its budget lacks) what it builds carries the budget's rights.
        delegate(slot, rights::ALL);
        // Our copy is delegated, so free the slot; a held job's budget is kept instead, because
        // this shell destroys it with the job's region and gets the pages back (milestone 933).
        if held.is_none() {
            capability_delete(slot);
        }
    }
    delegate_machine_page(machine_wiring(&e));
    delegate_ledger_page(passes_ledger_page(program));

    // One reader, one word: a real program's answer, or the progenitor's spawn-failed sentinel. A program
    // whose manifest says it writes **bytes** is the exception: its answer is a stream, so it is
    // drained by a reader that knows the sink contract's framing.
    if let Some(m) = held {
        finish_held(program, &e, m, mem_slot, background);
    } else if e.manifest.output.is_byte_stream() {
        drain_text();
    } else {
        let answer = receive(RESULT).0;
        outcome(program, e, answer);
    }
    // The set's page was carved after the argv's, so it goes back first and each is the top.
    if let Some(w) = &set_grant {
        release_words_grant(w, false);
    }
    if let Some(a) = argv {
        release_argv(a, false);
    }
}

/// Give back an argv that was never sent, when [`spawn`] stops before the request.
fn release_unsent_argv(argv: Option<Argv>) {
    if let Some(a) = argv {
        release_argv(a, true);
    }
}

/// [`spawn`]'s directory grant: the words the progenitor builds a caretaker from, and the words
/// grant behind them for a program that hears words. A refusal says why, gives back `argv`, and
/// answers `None`.
fn spawn_dir_grant(
    e: &Endowment,
    argv: Option<Argv>,
) -> Option<(Option<DirWords>, Option<WordsGrant>)> {
    // The progenitor builds the caretaker, because this shell holds no GRANT on the file service.
    // Both helpers return words rather than sending them, so a refusal spawns nothing.
    let mut set_grant = None;
    let dir_words = match (e.directory, e.manifest.program_argument) {
        (None, _) => None,
        (Some(g), moho_abi::grant::ProgramArgumentDeclaration::Words(grant)) => {
            match words_grant(&g, grant, 0) {
                Ok(w) => {
                    set_grant = Some(w);
                    Some(w.words)
                }
                Err(why) => {
                    match why {
                        Some(sentence) => {
                            refused();
                            print(sentence);
                        }
                        None => out_of_budget(),
                    }
                    release_unsent_argv(argv);
                    return None;
                }
            }
        }
        (Some(g), _) => match dir_grant(&g, e.short_options) {
            // **The operand rides a set of one** (milestone 1122), on the page the directory is
            // written on.
            Ok((words, dir)) => match grant_page(dir, &g, true, 0) {
                Ok(page) => {
                    set_grant = Some(WordsGrant {
                        words,
                        page,
                        set: true,
                    });
                    Some(words)
                }
                Err(why) => {
                    match why {
                        Some(sentence) => {
                            refused();
                            print(sentence);
                        }
                        None => out_of_budget(),
                    }
                    release_unsent_argv(argv);
                    return None;
                }
            },
            Err(sentence) => {
                refused();
                print(sentence);
                release_unsent_argv(argv);
                return None;
            }
        },
    };
    Some((dir_words, set_grant))
}

/// [`spawn`]'s request words for a plain line: `args`, `dir` and `nameset` say what follows it.
fn plain_request(
    program: Program,
    e: &Endowment,
    args: bool,
    dir: bool,
    nameset: bool,
    held: Option<bool>,
) -> (u64, u64, u64) {
    // `diagnostics` is false (DECISIONS §67 (a program's second stream is a declaration)): a plain
    // line has no `2>`, and a declared second stream gets the terminal's own sink. `2>` goes down
    // [`pipeline`].
    spawn_protocol::request(
        program.id(),
        e.program_argument,
        e.memory_grant_pages,
        spawn_protocol::Wiring {
            interruptible: false,
            sink: false,
            source: false,
            diagnostics: false,
            directory_grant: dir,
            // **Always false from this shell**: no manifest declares two directory operands, so
            // nothing here constructs a two-directory grant for a spawned program; see
            // `spawn_protocol::SECOND_DIRECTORY_GRANT_BIT`'s own doc and nifeos/record:notes/two-trees.md's BUGS.
            second_directory_grant: false,
            // Always false (DECISIONS §106 (an unredirected tail stage's output goes to the
            // screen)): every `writes_while_reading` program also declares
            // `InputDeclaration::Required`, which takes [`run`]'s `Source::File` arm instead.
            // A held job's `screen` is "quiet": its output defaults to the terminal's sink, which
            // is a background job's, and no endpoint follows (`spawn_protocol::HELD_BIT`).
            screen: held == Some(true),
            image: false,
            run_unvouched: false,
            program_arguments: args,
            nameset,
            machine: machine_wiring(e),
            // The whole request, nothing follows (milestone 715 (the spawn service holds the
            // display grants, and the shell holds none)); no display answers `SPAWN_NO_DISPLAY`.
            // A plain line is the only one `graphical_terminal` reaches. `keyboard` is the spawn
            // service's call, from what the boot granted.
            graphics: program == Program::GraphicalTerminal,
            keyboard: false,
            held: held.is_some(),
            // A program line never asks for an isolated child; only `swish -c` does.
            shell_child: false,
            // Passed by the pass list, whatever the manifest declares (fork 9a).
            ledger: passes_ledger_page(program),
        },
    )
}

/// **Drain a byte stream off the result rendezvous and print it**, which is what the shell does when
/// a program's output slot is the shell's own (`Sink::Report`, the default).
///
/// It drains until `Operation::END_OF_STREAM` (milestone 50 (pipes and redirection)). Stopping earlier would
/// leave a message queued that the next command's single `receive` takes as its answer.
pub(super) fn drain_text() {
    drain_text_with(&mut || Some(receive(RESULT)));
}

/// [`drain_text`] over any reader of the job's messages: `None` is a job that ended without saying
/// it was finished, which ends the drain without a complaint (a held job's clean exit, milestone
/// 933).
pub(super) fn drain_text_with(read: &mut dyn FnMut() -> Option<(u64, u64, u64)>) {
    print(b"  ");
    for _ in 0..MAXIMUM_OUTPUT_CHUNKS {
        let Some((w0, w1, w2)) = read() else {
            return;
        };
        // Checked before decoding: the progenitor's sentinel is `u64::MAX`, whose top byte is an opcode this
        // contract does not define, so it would otherwise read as a malformed message rather than as
        // the one thing it is.
        if swish::was_not_spawned(w0) {
            record_answer(w0);
            // Past the sentence's own indent: this function printed one before the first read.
            print(&swish::spawn_failure_sentence(w0)[2..]);
            return;
        }
        // **Refused as unvouched** (DECISIONS §219), which nothing but an image request earns.
        // Printed the way the faulted sentence below is, indent and all.
        if w0 == spawn_protocol::SPAWN_UNVOUCHED {
            refused();
            print(swish::UNVOUCHED_SENTENCE);
            return;
        }
        // **Refused by the bytes' own manifest** (milestone 597, provisional), which nothing but an
        // image request earns either.
        if w0 == spawn_protocol::SPAWN_REFUSED_BY_MANIFEST {
            refused();
            print(swish::REFUSED_BY_MANIFEST_SENTENCE);
            return;
        }
        // **Built for a version of an interface this system does not serve** (ruled 2026-11-30
        // UTC), an image request's too, with the interface and the two versions in the other words.
        if w0 == spawn_protocol::SPAWN_INTERFACE_NOT_SERVED {
            refused();
            swish::write_interface_not_served(w1, w2, &mut print);
            return;
        }
        // **Built for an interface this system does not serve at all** (ruled 2026-12-09 UTC),
        // with the interface and the bytes' version of it in the other words.
        if w0 == spawn_protocol::SPAWN_INTERFACE_UNKNOWN {
            refused();
            swish::write_interface_unknown(w1, w2, &mut print);
            return;
        }
        // **Declares no interface** (ruled 2026-12-01 UTC), with the kernel's version in word 1.
        if w0 == spawn_protocol::SPAWN_INTERFACE_UNDECLARED {
            refused();
            swish::write_interface_undeclared(w1, &mut print);
            return;
        }
        // **The stream stops here because its writer is dead** (milestone 235), and this is the
        // one place that difference is visible: without the word, this loop would run to
        // `MAXIMUM_OUTPUT_CHUNKS` on a rendezvous nobody will ever send on again.
        if w0 == spawn_protocol::JOB_FAULTED {
            failed();
            print(swish::FAULTED_SENTENCE);
            return;
        }
        let mut buf = [0u8; moho_abi::byte_sink::MAXIMUM_INLINE_BYTES];
        match moho_abi::byte_sink::Message::decode(
            moho_abi::byte_sink::MessageWords::new(w0, w1, w2),
            &mut buf,
        ) {
            Ok(moho_abi::byte_sink::Message::Bytes(n)) => print(&buf[..n]),
            Ok(moho_abi::byte_sink::Message::EndOfStream) => return,
            Err(_) => {
                print(b"\n  (that program sent something this shell cannot read as bytes)\n");
                return;
            }
        }
    }
    print(b"\n  (output truncated: that program never said it was finished)\n");
}

// ---- the declared second stream, and where its bytes go (`2>`, DECISIONS §67) ----

/// **This shell's diagnostic rendezvous**, minted once and kept for the session. `u64::MAX` until
/// something needs it, because most sessions never spawn a program that declares a second stream.
///
/// It is retyped straight out of [`BUDGET`] rather than out of a per-line region, and that is a
/// decision rather than a shortcut: a pipeline's region is destroyed to turn a dead reader into
/// `Gone`, and a stream this shell always drains to `Operation::END_OF_STREAM` has no dead reader to signal. One
/// rendezvous for the session costs one page and saves a SPLIT and a DESTROY per `date`.
pub(super) static DIAG_EP: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(u64::MAX);

/// The rendezvous a declaring child's second stream arrives on, minting it if this session has not
/// needed one yet. `None` when the budget cannot back it, and the caller then spawns without one:
/// a program whose diagnostic slot is empty says what it has to say in-band, which is what every
/// program did before §67.
pub(super) fn diag_rendezvous() -> Option<u64> {
    let held = DIAG_EP.load(core::sync::atomic::Ordering::Relaxed);
    if held != u64::MAX {
        return Some(held);
    }
    let ep = retype_rendezvous(BUDGET)?;
    DIAG_EP.store(ep, core::sync::atomic::Ordering::Relaxed);
    Some(ep)
}

// ---- the screen-narrowed tail's completion signal (DECISIONS §106) ----

/// **This shell's fault rendezvous for a screen-narrowed tail stage**, [`DIAG_EP`]'s shape reused for
/// a second purpose: minted once, kept for the session. At most one line is ever narrowed at a time
/// (a plan has one tail), so one rendezvous suffices and there is no `SPLIT`/`DESTROY` pair to pay per
/// invocation.
static SCREEN_EP: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(u64::MAX);

/// The rendezvous a screen-narrowed tail's exit is delivered to, minting it if this session has not
/// needed one yet. `None` when the budget cannot back it, and the caller then falls back to the
/// pre-§106 path: an unredirected `writes_while_reading` stage with nowhere for its completion
/// signal to arrive is refused by `check_chain` exactly as it always was, rather than spawned with
/// no way to know when it is done.
pub(super) fn screen_rendezvous() -> Option<u64> {
    let held = SCREEN_EP.load(core::sync::atomic::Ordering::Relaxed);
    if held != u64::MAX {
        return Some(held);
    }
    let ep = retype_rendezvous(BUDGET)?;
    SCREEN_EP.store(ep, core::sync::atomic::Ordering::Relaxed);
    Some(ep)
}

/// **Wait for a screen-narrowed tail to finish, then free its region.**
///
/// The completion signal is the child's death on `ep` (DECISIONS §26 (the fault endpoint)), and the
/// reap retries with a yield, as `job_undertaker::collect` does. See
/// `nifeos/record:notes/swish-language/running.md`, "The screen-narrowed tail".
///
/// # BUGS
///
/// - The next `$ ` can interleave with `terminal_sink_caretaker`'s trailing `CALL`, the display race
///   DECISIONS §106 (an unredirected tail stage's output goes to the screen) accepts.
pub(super) fn await_screen(ep: u64) {
    let Message { w1: tid, .. } = receive_message(ep).into_message();
    for _ in 0..SCREEN_REAP_ATTEMPTS {
        if reap_thread(ep, tid) == 0 {
            return;
        }
        yield_now();
    }
    // Not fatal to this shell the way a stuck reap is to `job_undertaker`: worst case this leaks
    // one job's worth of the progenitor's pool, and the next `could not spawn (the progenitor is out of memory)` is the
    // visible symptom, exactly as it would be for job_undertaker's own exhaustion.
    failed();
    print(b"  that page's process would not collect; the progenitor's job budget may be short one job\n");
}

/// `job_undertaker::MAXIMUM_ATTEMPTS`'s reasoning, held here rather than shared: this shell reaps
/// at most one screen-narrowed corpse at a time and only ever the one it just watched for, where
/// `job_undertaker` reaps every ordinary job on the machine, so the two have no data to share and a
/// shared constant would imply a coupling that is not there.
const SCREEN_REAP_ATTEMPTS: usize = 1024;

/// **Drain every declaring stage's second stream into `dest`, then hand it back.**
///
/// Runs before the output is drained, the only order that cannot deadlock in `date | wc`, so a
/// declaring program must say everything before it produces anything (notes/pipes.md's BUGS).
/// `writers` is how many stages hold the rendezvous; each sends exactly one `Operation::END_OF_STREAM`, and
/// the drain ends at that count. See `nifeos/record:notes/swish-language/running.md`, "The second stream".
pub(super) fn drain_diagnostics(dest: &mut dyn ByteOut, writers: usize) {
    let Some(ep) = diag_rendezvous() else { return };
    let mut done = 0usize;
    for _ in 0..MAXIMUM_OUTPUT_CHUNKS {
        if done == writers {
            break;
        }
        let (w0, w1, w2) = receive(ep);
        let mut buf = [0u8; moho_abi::byte_sink::MAXIMUM_INLINE_BYTES];
        match moho_abi::byte_sink::Message::decode(
            moho_abi::byte_sink::MessageWords::new(w0, w1, w2),
            &mut buf,
        ) {
            Ok(moho_abi::byte_sink::Message::Bytes(n)) => dest.push(&buf[..n]),
            Ok(moho_abi::byte_sink::Message::EndOfStream) => done += 1,
            // The progenitor's failure sentinel arrives here too, as an `Operation::END_OF_STREAM` it sends on this rendezvous so
            // this drain can end; anything else is a program that cannot spell the contract.
            Err(_) => done += 1,
        }
    }
    dest.finish();
}

/// **The most 16-byte chunks one program's output may take before this shell stops reading**: 64
/// KiB, and one number for every destination.
///
/// A bound on a bug, a program that never announces end of stream, and not a policy about length:
/// larger than anything a working program says (a rendered manual page is tens of kilobytes) and
/// smaller than forever. See `nifeos/record:notes/swish-language/running.md`, "The output ceiling".
pub(super) const MAXIMUM_OUTPUT_CHUNKS: usize = 4096;

/// **Take the answer to a held job's request, and then the job**: the progenitor's one answer, the
/// job's `ThreadControlBlock` after a good one (§309 (a supervised job's `ThreadControlBlock` goes to the shell that asked for it)), and then either the job in the foreground,
/// read to its death and torn down, or the job kept in `background` (milestone 933).
fn finish_held(
    program: Program,
    e: &Endowment,
    held: Minted,
    budget: Option<u64>,
    background: Option<&mut Jobs>,
) {
    let (answer, label, _) = receive(RESULT);
    if answer != spawn_protocol::SPAWN_OK {
        // The progenitor has reclaimed the region; this shell's slot for it is stale. The budget
        // it was to spend is still this shell's, and goes back above the region's pages.
        capability_delete(held.region);
        if let Some(slot) = budget {
            jobs::release_budget(slot, program);
        }
        if e.manifest.output.is_byte_stream() {
            drain_text_with(&mut || Some((answer, 0, 0)));
        } else {
            outcome(program, *e, answer);
        }
        return;
    }
    let tcb = receive_capability(RESULT).1;
    match background {
        Some(jobs) => keep_background(jobs, Held::exit(label, held.region, budget, tcb, program)),
        None => {
            foreground_held(program, e, label, outcome);
            held::collect(held.region, label);
            if let Some(slot) = budget {
                jobs::release_budget(slot, program);
            }
            process_builder::forget_thread_control_block(tcb);
        }
    }
}

/// Read a held job's output and then its death, and say how it went through `report`. The job's
/// messages and its death arrive in order on the exit endpoint, so a fault before the answer ends
/// the read.
fn foreground_held(
    program: Program,
    e: &Endowment,
    label: u64,
    report: fn(Program, Endowment, u64),
) {
    // `Some(fault)` once the job's death has been heard.
    let mut fate: Option<bool> = None;
    if e.manifest.output.is_byte_stream() {
        drain_text_with(&mut || match held::read_job(label) {
            Ok(message) => Some(message),
            Err(fault) => {
                fate = Some(fault);
                fault.then_some((spawn_protocol::JOB_FAULTED, 0, 0))
            }
        });
    } else {
        match held::read_job(label) {
            Ok((answer, ..)) => report(program, *e, answer),
            Err(fault) => {
                fate = Some(fault);
                if fault {
                    report(program, *e, spawn_protocol::JOB_FAULTED);
                } else {
                    failed();
                    print(b"  that command exited without answering\n");
                }
            }
        }
    }
    // Its output is read to the end; the death is still to come, and a fault after the last byte is
    // still news.
    if fate.is_none() && held::await_death(label) {
        failed();
        print(swish::FAULTED_SENTENCE);
    }
}

/// Report what `program`, spawned, did, in terms of the grant it was given.
fn outcome(program: Program, e: Endowment, answer: u64) {
    record_answer(answer);
    swish::write_outcome(program, &e, answer, &mut print);
}

/// **Record what a spawn's answer says about the line** (milestone 52 (subshells without `fork`)):
/// the one place a sentinel
/// and a fault pick `Failed` or `Refused`, for [`outcome`] and for the drain that reads a
/// byte-stream program's answer ([`drain_text_with`]). A program that declares bytes is drained
/// rather than answered, so without this the same refusal set a status on one program and none on
/// another, and `grep x nowhere || echo failed` said nothing about the failure.
fn record_answer(answer: u64) {
    // **The only failure a spawned child reports back today**, which is why the sweep's stop rule
    // is honest about its reach: there is no exit status on this path, so a child that ran and did
    // the wrong thing looks to a sweep exactly like one that succeeded. See nifeos/record:notes/glob-grant.md.
    if answer == spawn_protocol::SPAWN_FAILED || answer == spawn_protocol::SPAWN_NO_MEMORY {
        failed();
    }
    // **A job the kernel killed** (milestone 235). `Failed` rather than `Refused`: this shell was
    // willing and something did run, which is exactly the line [`failed`] draws.
    if answer == spawn_protocol::JOB_FAULTED {
        failed();
    }
    // **Bytes nobody vouched for** (DECISIONS §219). `Refused`, not `Failed`: nothing was
    // attempted and nothing broke; the progenitor declined, the way this shell declines a grant.
    if answer == spawn_protocol::SPAWN_UNVOUCHED
        || answer == spawn_protocol::SPAWN_REFUSED_BY_MANIFEST
        || answer == spawn_protocol::SPAWN_DISPLAY_BUSY
        || answer == spawn_protocol::SPAWN_TOO_LARGE
        || answer == spawn_protocol::SPAWN_CHILD_BELOW_ROOT
        || spawn_protocol::is_not_in_a_child(answer)
        || spawn_protocol::is_not_passed(answer)
    {
        refused();
    }
}

/// Resolve an invocation, then either refuse it at the prompt (a mismatch the manifest caught) or
/// spawn it, granting exactly what the command named and nothing else.
pub(super) fn run(nav: &mut Nav, cmd: &[u8], spec: ParsedInvocation) {
    // **A path runs bytes, not a name** (DECISIONS §219 (how the shell names an installed program to the spawner) option D, milestone 198 (a package manager) rung 3a). A program
    // the image names is a word with no `/` in it; anything with one is a file this shell reads and
    // hands the progenitor as frames. `installed/uptime` and `./a.out` both land here.
    if spec.program().contains(&b'/') {
        return run_image(nav, spec);
    }
    // **A bare word is the image's, an installed program's, or refused** (DECISIONS §229 (how a
    // bare name at the prompt reaches an installed program), B2). An installed program runs down
    // the same road its path does, so what it is granted and who vouched for it do not depend on
    // how it was named.
    match bare(nav, spec.program()) {
        swish::bare::Bare::Installed { path, notice } => {
            // **The spawn line says both when a version set asked for a version that is not live**
            // (milestone 614 (two installed versions of one program, each runnable, and a caller
            // granted the one it needs), ruling 4): what runs, and what the set specified. A
            // preview ([`caps`]) says nothing ran, so it prints no notice.
            if let Some(notice) = notice {
                swish::bare::write_divergence(spec.program(), &notice, &mut print);
            }
            let by_path = spec.with_program(path.as_bytes());
            return run_image(nav, by_path);
        }
        swish::bare::Bare::Both(path) => {
            refused();
            return swish::bare::write_both(spec.program(), &path, &mut print);
        }
        swish::bare::Bare::Image | swish::bare::Bare::Unknown => {}
    }
    // **Expand first.** A pattern designates the names it matched, so the planner has to see the
    // set; and a pattern that matched nothing, or too much, is refused here with nothing spawned.
    let expanded = match expansion(nav, &spec) {
        Ok(e) => e,
        // A grant refusal is attributed to the program when there is one, because "rm: no name here
        // matches that pattern" reads better than the bare sentence and is just as true.
        Err(Say::Cannot(r)) => return refuse(spec, r),
        Err(said) => return say(said),
    };
    match program_table::plan(&spec, &holdings(nav), &expanded) {
        Err(refusal) => refuse(spec, refusal),
        // A supervised job runs under the two-tier ^C path (DECISIONS §24); a fast job is simply
        // spawned and waited on.
        Ok((program, endow)) if endow.interruptible => {
            spawn_interruptible(&mut nav.jobs, program, endow);
        }
        // `wc report.txt` is `wc < report.txt`: the planner put the name in the source, so this is
        // a one-stage pipeline down the same path a `<` takes, and the child cannot tell the two apart.
        Ok((program, endow)) => match endow.source {
            Source::File(g) => {
                // Cannot fail: this command came out of `cmd`.
                let Ok(l) = line::split(cmd) else { return };
                // One element, not `MAXIMUM_STAGES`: an `Endowment` carries a whole `NameSet` by
                // value, and a full-width array overflows the shell's stack (a data abort one word
                // below the lowest mapped stack page).
                run_pipeline(
                    nav,
                    l,
                    &[Some(endow)],
                    &[Some(program)],
                    false,
                    None,
                    Some(g),
                    None,
                );
            }
            // **A program that hears words gets the line as its argv** (milestone 205,
            // DECISIONS §170 (how a foreign program is told what to do)). Assembled here, where a refusal can still name the program, and
            // before anything is sent, so a line that does not fit spawns nothing.
            _ if endow.manifest.program_argument.hears_words() => {
                // **A job that reads the console needs the line discipline** (milestone 892 (a std
                // program at the prompt holds the network and a resolver)): the terminal answers its
                // stdin read only in cooked mode, so the shell leaves raw mode first, as it does for a
                // supervised job, and the next prompt's editor takes it back.
                let pages = hold_pages(program, &endow, spec.line());
                if too_large_for_child(spec.program(), pages, &endow) {
                    return;
                }
                let mut verb = [0u8; moho_abi::grant::MAXIMUM_VERB_BYTES];
                let verb = grant_plan::line_verb(spec.line(), &mut verb);
                if program
                    .narrowed_by_verb(&endow.manifest, verb)
                    .console_input
                {
                    super::prompt::leave_raw();
                }
                let hold = pages.map(|pages| Hold {
                    pages,
                    background: None,
                });
                match assemble_argv(spec.line(), 0) {
                    Ok(a) => spawn(program, endow, Some(a), hold),
                    Err(Some(r)) => refuse(spec, r),
                    Err(None) => out_of_budget(),
                }
            }
            _ => {
                let pages = hold_pages(program, &endow, spec.line());
                if too_large_for_child(spec.program(), pages, &endow) {
                    return;
                }
                let hold = pages.map(|pages| Hold {
                    pages,
                    background: None,
                });
                spawn(program, endow, None, hold);
            }
        },
    }
}
