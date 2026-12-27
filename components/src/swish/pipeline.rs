//! **The operators `>`, `<` and `|`** (milestone 50 (pipes and redirection),
//! notes/pipes.md), and the file behind a
//! `>` and a `<`, which this shell serves itself. One of the modules §273 (the shell program
//! becomes a directory of modules) lays out. See nifeos/record:notes/pipes/the-shell-side.md.
//!
//! Every stage of a pipeline is held the way a plain job is held (milestone 933 (every job is built the way a supervised job is)): its region comes
//! from this shell's budget, its output, fault and death arrive on the exit endpoint, and its
//! pages go back when the shell collects it. A stage whose `2>` stream the line backs gets its
//! own badged copy of that endpoint, so its diagnostics and its death both arrive there.
//!
//! # BUGS
//!
//! - A stage before the tail that never exits holds the prompt in cleanup's `held::await_death`,
//!   which no `^C` reaches.
//! - No shipped program declares `writes_while_reading: true`, so no gate exercises the quiet-tail
//!   drain.
//! - A fed line holds a 60-page relay region beside its stages, and its relay's death arrives on
//!   the exit endpoint under the relay's own label.
//! - A stage that writes output while the shell is still feeding the line loses it, because
//!   `wait_ready` and `drain_diagnostics` receive and discard messages that are not theirs.
//! - The shell refuses `2>` on a line that names `feed_relay`, because no other program both reads
//!   input and declares a second stream, and one that did would block a shell-fed line in the
//!   diagnostics drain.
//! - A line the shell feeds also holds the pipe region and the 60-page relay (128 pages for one
//!   `wc`), so a slice below 174 refuses it by name.
//!
//! Name: provisional 2026-10-11 (UTC), milestone 844's lane. calef deferred every module name
//! in §273 to a name-ratification pass.

use program_table::relay;

use super::*;

// ---- the operators: `>`, `<` and `|` (milestone 50, notes/pipes.md) ----

/// Pages the untyped region behind one pipeline holds. The endpoints themselves are page-resident
/// objects retyped out of it (one page each), and the region exists so the shell can **destroy** it
/// when the pipeline is over: only that frees the rendezvous, which turns a blocked producer's
/// `SEND` into `moho_abi::Error::Gone` (notes/pipes.md, "SIGPIPE").
const PIPE_REGION_PAGES: u64 = 8;

/// **The top bit of a declaring stage's diagnostic badge**, which no job label reaches: each
/// declaring stage gets a badged copy of the shell's exit endpoint, badged with
/// `DIAGNOSTIC_BADGE_BASE | (i as u64 + 1)`, so the drain can attribute its second stream and its
/// death without counting any declarer twice.
const DIAGNOSTIC_BADGE_BASE: u64 = 1 << 63;

/// **Run a line that has operators on it.**
///
/// Designates the redirection targets and plans every stage before anything moves, so a line that
/// cannot run spawns nothing. Refusals are said, not returned. See nifeos/record:notes/pipes/the-shell-side.md.
pub(super) fn pipeline(nav: &mut Nav, l: Line<'_>) {
    // The names on the ends, resolved against where we stand now, exactly as an operand is.
    let out = match l.output() {
        Some(t) => match grant_plan::output_file_grant(t, &holdings(nav)) {
            Ok(g) => Some(g),
            Err(r) => return say(Say::Cannot(r)),
        },
        None => None,
    };
    let inp = match l.input() {
        Some(t) => match grant_plan::input_file_grant(t, &holdings(nav)) {
            Ok(g) => Some(g),
            Err(r) => return say(Say::Cannot(r)),
        },
        None => None,
    };
    // `2>` names one destination file for the line: each declaring stage writes to its own badged
    // copy of the shell's exit endpoint and the shell drains them into that file.
    let diag_file = match l.diagnostics() {
        Some(t) => match grant_plan::output_file_grant(t, &holdings(nav)) {
            Ok(g) => Some((g, l.diagnostics_mode())),
            Err(r) => return say(Say::Cannot(r)),
        },
        None => None,
    };

    // On the heap, not the stack (milestone 47 (navigation and naming), calef's allocator
    // ruling): this array is what the four stack overflows in nifeos/record:notes/pipes/the-boot.md shared.
    let mut plans = match heap::filled::<Option<Endowment>>(l.stage_count(), None) {
        Ok(v) => v,
        Err(s) => return say(s),
    };
    // The row each stage was planned as, beside its plan: an endowment carries its manifest and
    // no row, and the spawn request names the row.
    let mut rows = [None::<Program>; line::MAXIMUM_STAGES];
    let mut head_builtin = false;
    for (i, stage) in l.stages().iter().enumerate() {
        match grant_plan::parse(stage) {
            CommandLine::Run(spec) => {
                // A name the image and an installed package both have is refused wherever it
                // stands (§229 (how a bare name at the prompt reaches an installed program), B2).
                if let swish::bare::Bare::Both(path) = bare(nav, spec.program()) {
                    refused();
                    return swish::bare::write_both(spec.program(), &path, &mut print);
                }
                let expanded = match expansion(nav, &spec) {
                    Ok(e) => e,
                    Err(Say::Cannot(r)) => return refuse(spec, r),
                    Err(said) => return say(said),
                };
                let mut streams = Streams::new(l.stage_sink(i, out), l.stage_source(i, inp));
                streams.set_diagnostics(diag_file);
                match program_table::plan_stage(&spec, &holdings(nav), &expanded, &streams) {
                    Ok((program, e)) => {
                        plans[i] = Some(e);
                        rows[i] = Some(program);
                    }
                    Err(r) => return refuse(spec, r),
                }
            }
            // A producing builtin, only at the head and only with nothing feeding it: none reads.
            CommandLine::Echo(_) | CommandLine::List(_) | CommandLine::PrintWorkingDirectory
                if i == 0 && matches!(l.stage_source(0, inp), Source::None) =>
            {
                // No manifest, so no second stream for a `2>` to name.
                if diag_file.is_some() {
                    print(b"  ");
                    print(Error::NoDiagnosticStream.message().as_bytes());
                    print(b"\n");
                    return;
                }
                head_builtin = true;
            }
            _ => {
                print(b"  ");
                print(Error::NotAPipelineStage.message().as_bytes());
                print(b"\n");
                return;
            }
        }
    }

    // The head's input file comes off the plan, not the line: only the planner knows an input
    // operand. `plans[0]` is `None` only for a producing builtin, which has no operand.
    let inp = match plans[0] {
        Some(e) => match e.source {
            Source::File(g) => Some(g),
            _ => None,
        },
        None => inp,
    };

    run_pipeline(nav, l, &plans, &rows, head_builtin, out, inp, diag_file);
}

/// Mint the pipes, open the files, spawn the stages, feed the head if the shell is the producer, and
/// deliver what comes out of the tail. Everything above this decided; this moves capabilities.
///
/// The shell itself backs a `>` and a `<`, because `moho_abi::file_system`'s one shared page cannot
/// serve two clients (§55 (the file behind a `>` is the shell itself)); a redirected child still
/// holds only a rendezvous with `WRITE`. See notes/pipes.md and nifeos/record:notes/pipes/the-shell-side.md.
#[allow(clippy::too_many_arguments)] // one parameter per operator, and there are four of them now
pub(super) fn run_pipeline(
    nav: &mut Nav,
    l: Line<'_>,
    plans: &[Option<Endowment>],
    rows: &[Option<Program>],
    head_builtin: bool,
    out: Option<grant_plan::FileGrant>,
    inp: Option<grant_plan::FileGrant>,
    diag_file: Option<(grant_plan::FileGrant, line::Mode)>,
) {
    let n = l.stage_count();

    // A relay's second slot is its forwarding endpoint and not a `2>` stream, so a line that names
    // `feed_relay` refuses `2>` before any file is opened.
    if diag_file.is_some() && rows[..n].contains(&Some(Program::FeedRelay)) {
        print(b"  ");
        print(Error::NoDiagnosticStream.message().as_bytes());
        print(b"\n");
        return;
    }

    // This shell can be at one end of a chain, never both. Checked before the files are opened:
    // a `>` truncates, and a line that will not run must not have emptied a file.
    if let Err(r) = grant_plan::check_chain(inp.is_some() || head_builtin, &plans[..n]) {
        say_chain_refused(&plans[..n], &rows[..n], r);
        return;
    }

    // **Every stage is held from this shell's budget** (milestone 933 (every job is built the way a
    // supervised job is)): its region, its `--mem` grant and the pipe region all count against the
    // line's room in an isolated child, and the child refuses a line whose stages need more than
    // its slice before opening any file.
    let mut region_pages = [0u64; line::MAXIMUM_STAGES];
    let Some(needs) = line_hold_pages(
        l,
        &plans[..n],
        &rows[..n],
        head_builtin,
        inp.is_some(),
        &mut region_pages,
    ) else {
        return;
    };
    if line_too_large_for_child(needs) {
        return;
    }

    // The files before any process exists, so a line whose file cannot open never half-runs.
    let Some((mut sink, mut source, mut diag_sink)) = open_line_files(nav, l, out, inp, diag_file)
    else {
        return;
    };

    // A builtin with a file on its output spawns nothing: both ends are this shell's.
    if head_builtin && n == 1 {
        if let Some(f) = &mut sink {
            feed(nav, l.stages()[0], f);
            f.report();
        }
        if let Some(f) = &mut source {
            f.finish();
        }
        if let Some(f) = &mut diag_sink {
            f.finish();
        }
        return;
    }

    let Some(line) = RunningLine::start(
        nav,
        l,
        &plans[..n],
        &rows[..n],
        head_builtin,
        n,
        sink,
        source,
        diag_sink,
        region_pages,
    ) else {
        return;
    };
    line.run();
}

/// **The relay a fed line spawns around its head stage**, its held region and its label and
/// `ThreadControlBlock` once spawned.
struct Relay {
    minted: Minted,
    label: u64,
    tcb: u64,
}

/// One opened pipeline line's resources while its stages are spawned, drained and torn down. Its
/// pipe array is `line::MAXIMUM_STAGES + 1` wide: the joints, the relay's source to the head and
/// the shell's own feed. A fed line carves the relay region after its stage regions.
struct RunningLine<'a> {
    nav: &'a mut Nav,
    l: Line<'a>,
    plans: &'a [Option<Endowment>],
    rows: &'a [Option<Program>],
    head_builtin: bool,
    n: usize,
    sink: Option<FileOut>,
    source: Option<FileIn>,
    diag_sink: Option<FileOut>,
    exit: u64,
    quiet_tail: bool,
    region: u64,
    pipes: [u64; line::MAXIMUM_STAGES + 1],
    minted: usize,
    feed_pipe: Option<u64>,
    relay: Option<Relay>,
    pipeline_released: bool,
    region_pages: [u64; line::MAXIMUM_STAGES],
    argvs: [Option<Argv>; line::MAXIMUM_STAGES],
    sets: [Option<WordsGrant>; line::MAXIMUM_STAGES],
    mems: [Option<u64>; line::MAXIMUM_STAGES],
    mints: [Option<Minted>; line::MAXIMUM_STAGES],
    diags: [Option<u64>; line::MAXIMUM_STAGES],
    labels: [u64; line::MAXIMUM_STAGES],
    tcbs: [u64; line::MAXIMUM_STAGES],
    fates: [Option<bool>; line::MAXIMUM_STAGES],
    fault_reported: bool,
    cut_off: bool,
}

impl<'a> RunningLine<'a> {
    /// **Everything the line retypes for the session is carved before any region the line
    /// returns**: the shared exit endpoint and the image window's page tables when a stage hears
    /// words. Each declaring stage gets a badged copy of the exit endpoint in
    /// [`RunningLine::carve`], and the line carves no session diagnostic endpoint page. A page
    /// retyped after the pipe region would leave it above what the line destroys, and a child's
    /// first `2>` line would strand every region it carved.
    #[allow(clippy::too_many_arguments)]
    fn start(
        nav: &'a mut Nav,
        l: Line<'a>,
        plans: &'a [Option<Endowment>],
        rows: &'a [Option<Program>],
        head_builtin: bool,
        n: usize,
        mut sink: Option<FileOut>,
        mut source: Option<FileIn>,
        mut diag_sink: Option<FileOut>,
        region_pages: [u64; line::MAXIMUM_STAGES],
    ) -> Option<RunningLine<'a>> {
        let Some(exit) = held::exit_endpoint() else {
            close_line_files(&mut sink, &mut source, &mut diag_sink);
            out_of_budget();
            return None;
        };
        if any_stage_hears_words(plans, head_builtin) && !prime_image_window() {
            close_line_files(&mut sink, &mut source, &mut diag_sink);
            out_of_budget();
            return None;
        }
        // A pipeline tail with `writes_while_reading` and no `>` output is quiet: its held job
        // writes to the terminal's sink and reports its death on the exit endpoint.
        let quiet_tail = sink.is_none()
            && plans[n - 1]
                .as_ref()
                .is_some_and(|e| e.writes_while_reading);
        let Some((region, pipes, minted)) = mint_pipes(n, head_builtin, source.is_some()) else {
            close_line_files(&mut sink, &mut source, &mut diag_sink);
            return None;
        };
        let feed_pipe = source.is_some().then(|| pipes[n - 1]);
        Some(RunningLine {
            nav,
            l,
            plans,
            rows,
            head_builtin,
            n,
            sink,
            source,
            diag_sink,
            exit,
            quiet_tail,
            region,
            pipes,
            minted,
            feed_pipe,
            relay: None,
            pipeline_released: false,
            region_pages,
            argvs: [None; line::MAXIMUM_STAGES],
            sets: [None; line::MAXIMUM_STAGES],
            mems: [None; line::MAXIMUM_STAGES],
            mints: [None; line::MAXIMUM_STAGES],
            diags: [None; line::MAXIMUM_STAGES],
            labels: [0; line::MAXIMUM_STAGES],
            tcbs: [0; line::MAXIMUM_STAGES],
            fates: [None; line::MAXIMUM_STAGES],
            fault_reported: false,
            cut_off: false,
        })
    }

    /// Write the words, ask for `--mem` regions, mint every held stage region, then spawn, drain
    /// and collect the line.
    fn run(mut self) {
        if !self.carve() {
            return;
        }
        if let Some(relay) = self.relay.take() {
            let head_source = if self.head_builtin {
                self.pipes[0]
            } else {
                self.pipes[self.n - 1]
            };
            let shell_feed = if self.head_builtin {
                self.pipes[self.n - 1]
            } else {
                self.pipes[self.n]
            };
            match spawn_stage(
                Program::FeedRelay,
                0,
                0,
                false,
                relay.minted,
                None,
                Some(shell_feed),
                Some(head_source),
                false,
                None,
                None,
                None,
            ) {
                Ok((label, tcb)) => {
                    self.relay = Some(Relay {
                        minted: relay.minted,
                        label,
                        tcb,
                    });
                }
                Err(_) => {
                    self.release_pipes_once();
                    for slot in self.diags.iter().flatten() {
                        capability_delete(*slot);
                    }
                    close_line_files(&mut self.sink, &mut self.source, &mut self.diag_sink);
                    release_region(relay.minted.region);
                    for m in self.mints.iter().rev().flatten() {
                        release_region(m.region);
                    }
                    for slot in self.mems.iter().rev().flatten() {
                        release_region(*slot);
                    }
                    give_back_words(&self.argvs, &self.sets, true);
                    return;
                }
            }
        }
        let ends = StageEnds {
            pipes: &self.pipes,
            feed_pipe: self.feed_pipe,
        };
        if let Err((i, answer)) = spawn_stages(
            self.plans,
            self.rows,
            self.head_builtin,
            &ends,
            &self.argvs,
            &self.sets,
            &self.mems,
            &self.mints,
            &mut self.diags,
            self.quiet_tail,
            &mut self.labels,
            &mut self.tcbs,
        ) {
            self.spawn_failed(i, answer);
            return;
        }
        self.drain();
        self.cleanup();
    }

    /// Carve the line's argv, words and `--mem` regions, its stages' held regions and, after the
    /// stage regions, its relay region when it feeds a head, in reverse release order, and one
    /// badged copy of the shell's exit endpoint for each declaring stage. A refusal gives back what
    /// was carved, closes the files and says why.
    fn carve(&mut self) -> bool {
        if let Err((prog, why)) = write_stage_words(
            self.l,
            self.plans,
            self.rows,
            self.head_builtin,
            &mut self.argvs,
            &mut self.sets,
        ) {
            give_back_words(&self.argvs, &self.sets, true);
            release_pipeline(self.region, &self.pipes[..self.minted]);
            close_line_files(&mut self.sink, &mut self.source, &mut self.diag_sink);
            say_stage_words_failed(prog, why);
            return false;
        }
        if !request_stage_regions(self.plans, self.head_builtin, &mut self.mems) {
            give_back_words(&self.argvs, &self.sets, true);
            release_pipeline(self.region, &self.pipes[..self.minted]);
            close_line_files(&mut self.sink, &mut self.source, &mut self.diag_sink);
            out_of_budget();
            return false;
        }
        let mut mint_failed = false;
        for i in 0..self.n {
            if i == 0 && self.head_builtin {
                continue;
            }
            if self.plans[i].is_none() {
                continue;
            }
            match mint_held(self.region_pages[i]) {
                Some(m) => self.mints[i] = Some(m),
                None => {
                    mint_failed = true;
                    break;
                }
            }
        }
        if mint_failed {
            for m in self.mints.iter().rev().flatten() {
                release_region(m.region);
            }
            for slot in self.mems.iter().rev().flatten() {
                release_region(*slot);
            }
            give_back_words(&self.argvs, &self.sets, true);
            close_line_files(&mut self.sink, &mut self.source, &mut self.diag_sink);
            release_pipeline(self.region, &self.pipes[..self.minted]);
            out_of_budget();
            return false;
        }
        if !self.mint_relay_region() {
            return false;
        }
        // **Each declaring stage gets a private badged copy of the exit endpoint**: its second
        // stream and its death both arrive there, and the badge tells the drain which stage a
        // message belongs to. A copy that cannot be made gives back everything the line carved.
        let mut badge_failed = false;
        for i in 0..self.n {
            if i == 0 && self.head_builtin {
                continue;
            }
            if self.plans[i].is_none() {
                continue;
            }
            let declaring = self.plans[i]
                .as_ref()
                .is_some_and(|e| matches!(e.diagnostics, line::Diagnostics::File(..)));
            if !declaring {
                continue;
            }
            let slot = user_mode_runtime::badge(self.exit, DIAGNOSTIC_BADGE_BASE | (i as u64 + 1));
            if slot < 0 {
                badge_failed = true;
                break;
            }
            self.diags[i] = Some(slot as u64);
        }
        if badge_failed {
            for slot in self.diags.iter().flatten() {
                capability_delete(*slot);
            }
            if let Some(relay) = self.relay.take() {
                release_region(relay.minted.region);
            }
            for m in self.mints.iter().rev().flatten() {
                release_region(m.region);
            }
            for slot in self.mems.iter().rev().flatten() {
                release_region(*slot);
            }
            give_back_words(&self.argvs, &self.sets, true);
            close_line_files(&mut self.sink, &mut self.source, &mut self.diag_sink);
            release_pipeline(self.region, &self.pipes[..self.minted]);
            out_of_budget();
            return false;
        }
        true
    }

    /// Mint the relay region after the stage regions, so a fed line's head can run through it, or
    /// give back what the line carved and say the budget ran out.
    fn mint_relay_region(&mut self) -> bool {
        if !(self.head_builtin || self.source.is_some()) || (self.head_builtin && self.n == 1) {
            return true;
        }
        if let Some(minted) = mint_held(program_table::job_region_pages(
            &Program::FeedRelay.manifest(),
            false,
        )) {
            self.relay = Some(Relay {
                minted,
                label: 0,
                tcb: 0,
            });
            return true;
        }
        for m in self.mints.iter().rev().flatten() {
            release_region(m.region);
        }
        for slot in self.mems.iter().rev().flatten() {
            release_region(*slot);
        }
        give_back_words(&self.argvs, &self.sets, true);
        close_line_files(&mut self.sink, &mut self.source, &mut self.diag_sink);
        release_pipeline(self.region, &self.pipes[..self.minted]);
        out_of_budget();
        false
    }

    /// The `(label, badge)` pair of each declaring stage spawned before `limit`.
    fn declarer_pairs(&self, limit: usize) -> ([(u64, u64); line::MAXIMUM_STAGES], usize) {
        let mut pairs = [(0u64, 0u64); line::MAXIMUM_STAGES];
        let mut count = 0usize;
        for i in 0..limit {
            if i == 0 && self.head_builtin {
                continue;
            }
            if self.labels[i] == 0 {
                continue;
            }
            let declaring = self.plans[i]
                .as_ref()
                .is_some_and(|e| matches!(e.diagnostics, line::Diagnostics::File(..)));
            if !declaring {
                continue;
            }
            pairs[count] = (self.labels[i], DIAGNOSTIC_BADGE_BASE | (i as u64 + 1));
            count += 1;
        }
        (pairs, count)
    }

    /// Spawn failure at stage `i`: drain or close diagnostics, close the line's files, give back
    /// the regions that were never delegated or were delegated to a refused or failed stage, then
    /// await and collect the stages already started.
    fn spawn_failed(&mut self, i: usize, answer: u64) {
        // The pipeline's pipe region goes first, waking anything blocked on a producer; then the
        // diagnostics stream is drained or closed before any stage is awaited or collected.
        self.release_pipes_once();
        if let Some(relay) = self.relay.take() {
            held::collect(relay.minted.region, relay.label);
            process_builder::forget_thread_control_block(relay.tcb);
        }
        // Stages after the failed one never delegated their copies; the copies of the stages
        // already spawned were deleted once each was delegated.
        for slot in self.diags.iter().flatten() {
            capability_delete(*slot);
        }
        let (mut pairs, mut count) = self.declarer_pairs(i);
        if let Some(f) = &mut self.diag_sink {
            // The service refuses with these words before it builds anything, and sends no end of
            // stream; a stage it did try to build owed one (nifeos/nife#5393).
            let built = answer != spawn_protocol::SPAWN_CHILD_BELOW_ROOT
                && !spawn_protocol::is_not_in_a_child(answer)
                && !spawn_protocol::is_not_passed(answer);
            if built
                && self.plans[i]
                    .as_ref()
                    .is_some_and(|e| matches!(e.diagnostics, line::Diagnostics::File(..)))
            {
                // Its end of stream arrives on the delegated copy with this badge, and it has no
                // job label to match.
                pairs[count] = (0, DIAGNOSTIC_BADGE_BASE | (i as u64 + 1));
                count += 1;
            }
            if count > 0 {
                drain_diagnostics(self.exit, f, &pairs[..count]);
                f.report();
            } else {
                f.finish();
            }
        }
        if let Some(f) = &mut self.sink {
            f.finish();
        }
        if let Some(f) = &mut self.source {
            f.finish();
        }
        // Stages after the failed one were never delegated; the failed stage's region is live when
        // its request was refused before the build, and its `DESTROY` is refused harmlessly when
        // the progenitor built and reclaimed it (nifeos/nife#5394).
        for j in (i..self.n).rev() {
            if let Some(m) = self.mints[j] {
                release_region(m.region);
            }
        }
        for j in (i + 1..self.n).rev() {
            if let Some(slot) = self.mems[j] {
                release_region(slot);
            }
        }
        if let Some(slot) = self.mems[i]
            && let Some(program) = self.rows[i]
        {
            jobs::release_budget(slot, program);
        }
        for j in (0..i).rev() {
            let Some(m) = self.mints[j] else {
                continue;
            };
            let fault = held::await_death(self.labels[j]);
            if fault && !self.fault_reported {
                failed();
                print(swish::FAULTED_SENTENCE);
                self.fault_reported = true;
            }
            held::collect(m.region, self.labels[j]);
            process_builder::forget_thread_control_block(self.tcbs[j]);
            if let Some(slot) = self.mems[j]
                && let Some(program) = self.rows[j]
            {
                jobs::release_budget(slot, program);
            }
        }
        give_back_words(&self.argvs, &self.sets, false);
    }

    /// Drain diagnostics, feed the head builtin or `<` file, and read the tail off the exit
    /// endpoint. Sets `cut_off` when the output ceiling ended the drain.
    fn drain(&mut self) {
        // Diagnostics first: in `date | wc`, draining the output first waits on `wc`, which waits on
        // `date`, which is blocked sending on its badged copy of the exit endpoint.
        let (pairs, count) = self.declarer_pairs(self.n);
        if let Some(f) = &mut self.diag_sink {
            finish_diagnostics(self.exit, f, &pairs[..count]);
        }
        // The shell as the producer, in either of its two shapes. Both run after every reader
        // exists, through the relay, and the source file is closed whatever the relay does.
        if self.relay.is_some() {
            let aborted = {
                let relay_label = self.relay.as_ref().map_or(0, |relay| relay.label);
                let relay_in = if self.head_builtin {
                    self.pipes[self.n - 1]
                } else {
                    self.pipes[self.n]
                };
                let mut w = RelayWriter {
                    relay_in,
                    exit: self.exit,
                    relay_label,
                    labels: self.labels,
                    buf: [0; moho_abi::byte_sink::MAXIMUM_INLINE_BYTES],
                    n: 0,
                    stopped: false,
                    aborted: false,
                };
                w.start();
                if self.head_builtin {
                    feed(self.nav, self.l.stages()[0], &mut w);
                } else if let Some(f) = &mut self.source {
                    f.stream_into(&mut w);
                }
                w.aborted()
            };
            if aborted {
                self.abort_feed();
            }
        }
        let tail = self.n - 1;
        if self.quiet_tail {
            loop {
                match held::read_stage_line(self.exit, &self.labels[..self.n]) {
                    held::StageHeard::Message(..) => {}
                    held::StageHeard::Died { stage, fault } => {
                        self.fates[stage] = Some(fault);
                        if fault {
                            failed();
                            print(swish::FAULTED_SENTENCE);
                            self.fault_reported = true;
                            break;
                        }
                        if stage == tail {
                            break;
                        }
                    }
                }
            }
        } else {
            let exit = self.exit;
            let labels = &self.labels[..self.n];
            let fates = &mut self.fates;
            let fault_reported = &mut self.fault_reported;
            let mut read = || loop {
                match held::read_stage_line(exit, labels) {
                    held::StageHeard::Message(a, b, c) => return Some((a, b, c)),
                    held::StageHeard::Died { stage, fault } => {
                        fates[stage] = Some(fault);
                        if fault {
                            *fault_reported = true;
                            return Some((spawn_protocol::JOB_FAULTED, 0, 0));
                        }
                        if stage == tail {
                            return None;
                        }
                    }
                }
            };
            match &mut self.sink {
                Some(f) => {
                    self.cut_off = drain_into_with(f, &mut read);
                    f.report();
                }
                None => {
                    self.cut_off = drain_text_with(&mut read);
                }
            }
        }
    }

    /// Release the pipe region once, waking anything blocked on a producer.
    fn release_pipes_once(&mut self) {
        if !self.pipeline_released {
            release_pipeline(self.region, &self.pipes[..self.minted]);
            self.pipeline_released = true;
        }
    }

    /// End a feed the relay stopped: release the pipes and collect the relay, printing the fault
    /// sentence when the relay itself faulted.
    fn abort_feed(&mut self) {
        self.release_pipes_once();
        if let Some(relay) = self.relay.take() {
            if held::stashed_death(relay.label) == Some(true) && !self.fault_reported {
                failed();
                print(swish::FAULTED_SENTENCE);
                self.fault_reported = true;
            }
            held::collect(relay.minted.region, relay.label);
            process_builder::forget_thread_control_block(relay.tcb);
        }
    }

    /// Release the pipes, await every spawned stage whose death was not heard, and collect each
    /// once in reverse order with its budget and TCB.
    fn cleanup(&mut self) {
        self.release_pipes_once();
        if let Some(relay) = self.relay.take() {
            let fault = held::await_death(relay.label);
            if fault && !self.fault_reported {
                failed();
                print(swish::FAULTED_SENTENCE);
                self.fault_reported = true;
            }
            held::collect(relay.minted.region, relay.label);
            process_builder::forget_thread_control_block(relay.tcb);
        }
        let tail = self.n - 1;
        if self.mints[tail].is_some() && self.fates[tail].is_none() && !self.cut_off {
            let fault = held::await_death(self.labels[tail]);
            self.fates[tail] = Some(fault);
            if fault && !self.fault_reported {
                failed();
                print(swish::FAULTED_SENTENCE);
                self.fault_reported = true;
            }
        }
        for j in (0..tail).rev() {
            if self.mints[j].is_none() || self.fates[j].is_some() {
                continue;
            }
            let fault = held::await_death(self.labels[j]);
            self.fates[j] = Some(fault);
            if fault && !self.fault_reported {
                failed();
                print(swish::FAULTED_SENTENCE);
                self.fault_reported = true;
            }
        }
        for j in (0..self.n).rev() {
            let Some(m) = self.mints[j] else {
                continue;
            };
            held::collect(m.region, self.labels[j]);
            process_builder::forget_thread_control_block(self.tcbs[j]);
            if let Some(slot) = self.mems[j]
                && let Some(program) = self.rows[j]
            {
                jobs::release_budget(slot, program);
            }
        }
        give_back_words(&self.argvs, &self.sets, false);
    }
}

/// The pages a pipeline line's held stages, `--mem` grants and pipe region need, and each spawned
/// stage's held-region pages in `region_pages`. `None` after saying a stage cannot be held.
fn line_hold_pages(
    l: Line<'_>,
    plans: &[Option<Endowment>],
    rows: &[Option<Program>],
    head_builtin: bool,
    head_input: bool,
    region_pages: &mut [u64; line::MAXIMUM_STAGES],
) -> Option<u64> {
    let n = l.stage_count();
    let mut needs = 0u64;
    for i in 0..n {
        if i == 0 && head_builtin {
            continue;
        }
        let (Some(e), Some(program)) = (plans[i].as_ref(), rows[i]) else {
            continue;
        };
        let Some(pages) = hold_pages(program, e, l.stages()[i]) else {
            refused();
            print(b"  this line has a stage this shell cannot hold; nothing was run\n");
            return None;
        };
        region_pages[i] = pages;
        needs += pages + e.memory_grant_pages;
    }
    if !(head_builtin && n == 1) {
        needs += PIPE_REGION_PAGES;
    }
    if (head_builtin || head_input) && !(head_builtin && n == 1) {
        needs += program_table::job_region_pages(&Program::FeedRelay.manifest(), false);
    }
    Some(needs)
}

/// Close the line's `>`, `<` and `2>` files, each if it was opened.
fn close_line_files(
    sink: &mut Option<FileOut>,
    source: &mut Option<FileIn>,
    diag: &mut Option<FileOut>,
) {
    if let Some(f) = sink {
        f.finish();
    }
    if let Some(f) = source {
        f.finish();
    }
    if let Some(f) = diag {
        f.finish();
    }
}

/// Whether any spawned stage of the line hears words, so [`prime_image_window`] must run before
/// the pipe region.
fn any_stage_hears_words(plans: &[Option<Endowment>], head_builtin: bool) -> bool {
    plans.iter().enumerate().any(|(i, e)| {
        !(i == 0 && head_builtin)
            && e.as_ref().is_some_and(|e| {
                matches!(
                    e.manifest.program_argument,
                    moho_abi::grant::ProgramArgumentDeclaration::Words(..)
                )
            })
    })
}

/// Say why `check_chain` refused the line, naming the first stage of `plans` that answers while it
/// reads, by its row in `rows`.
fn say_chain_refused(plans: &[Option<Endowment>], rows: &[Option<Program>], r: Error) {
    refused();
    print(b"  ");
    // Named after the first stage that answers while it reads, which is the one a person would
    // reach for `| wc` about. The sentence itself is about the *line* and says so.
    let first = plans
        .iter()
        .zip(rows)
        .find_map(|(e, program)| match (e, program) {
            (Some(e), Some(program)) if e.writes_while_reading => Some(program),
            _ => None,
        });
    if let Some(program) = first {
        print(program.name().as_bytes());
        print(b": ");
    }
    print(r.message().as_bytes());
    print(b"\n");
}

/// Drain the `2>` file from the `declarers` `(label, badge)` pairs that write to it, or close it
/// when none do.
fn finish_diagnostics(exit: u64, f: &mut FileOut, declarers: &[(u64, u64)]) {
    if !declarers.is_empty() {
        drain_diagnostics(exit, f, declarers);
        f.report();
    } else {
        // Nothing writes to it; close the handle on the name the line created.
        f.finish();
    }
}

/// [`run_pipeline`]'s `>`, `<` and `2>` files, opened in that order. On a failure the output file
/// (if it was opened) is finished, the reason is said, and the answer is `None`.
fn open_line_files(
    nav: &mut Nav,
    l: Line<'_>,
    out: Option<grant_plan::FileGrant>,
    inp: Option<grant_plan::FileGrant>,
    diag_file: Option<(grant_plan::FileGrant, line::Mode)>,
) -> Option<(Option<FileOut>, Option<FileIn>, Option<FileOut>)> {
    let mut sink = match out {
        Some(g) => match open_sink(nav, g, l.mode()) {
            Ok(f) => Some(f),
            Err(s) => {
                say(s);
                return None;
            }
        },
        None => None,
    };
    let mut source = match inp {
        Some(g) => match open_source(nav, g) {
            Ok(f) => Some(f),
            Err(s) => {
                if let Some(f) = &mut sink {
                    f.finish();
                }
                say(s);
                return None;
            }
        },
        None => None,
    };

    // The second stream's file (§67 (a program's second stream is a declaration)), on the
    // output's terms; a line may name both.
    let diag_sink = match diag_file {
        Some((g, mode)) => match open_sink(nav, g, mode) {
            Ok(f) => Some(f),
            Err(s) => {
                if let Some(f) = &mut sink {
                    f.finish();
                }
                if let Some(f) = &mut source {
                    f.finish();
                }
                say(s);
                return None;
            }
        },
        None => None,
    };
    Some((sink, source, diag_sink))
}

/// Split the pipeline's region and retype its pipe rendezvous out of it, one per joint and the
/// extra ends a fed head takes through the relay: for a `<`, one for the relay-to-head source and
/// one for the shell's feed; for a builtin head, one for the shell's feed. The array is
/// `line::MAXIMUM_STAGES + 1` wide. On a failure it says so, gives back what it took, and answers
/// `None`.
fn mint_pipes(
    n: usize,
    head_builtin: bool,
    feeds_head: bool,
) -> Option<(u64, [u64; line::MAXIMUM_STAGES + 1], usize)> {
    // One region for the whole pipeline, so a line costs one SPLIT and one DESTROY however many
    // stages it has. Each joint's rendezvous is a page retyped out of it.
    let Some(region) = memory_region_split(PIPE_REGION_PAGES) else {
        out_of_budget();
        return None;
    };
    let mut pipes = [0u64; line::MAXIMUM_STAGES + 1];
    let mut minted = 0usize;
    // A `<` needs the relay-to-head source and the shell's feed; a builtin head needs the feed.
    let want = n - 1 + feeds_head as usize + usize::from(head_builtin || feeds_head);
    while minted < want {
        match retype_rendezvous(region) {
            Some(ep) => {
                pipes[minted] = ep;
                minted += 1;
            }
            None => {
                failed();
                print(b"  could not mint a pipe from this shell's budget\n");
                release_pipeline(region, &pipes[..minted]);
                return None;
            }
        }
    }
    Some((region, pipes, minted))
}

/// Give back every stage's argv and words grant.
///
/// Carved argv then set, stage by stage, so they go back in exactly the reverse order and each is
/// the top of this shell's budget when it goes (a region returns its pages only then).
fn give_back_words(argvs: &[Option<Argv>], sets: &[Option<WordsGrant>], unsent: bool) {
    for i in (0..argvs.len()).rev() {
        if let Some(w) = &sets[i] {
            release_words_grant(w, unsent);
        }
        if let Some(a) = argvs[i] {
            release_argv(a, unsent);
        }
    }
}

/// Write the argv and the words grant of every stage in `plans` that hears words. A failure
/// answers the stage's program and its sentence (`None` for an exhausted budget) and gives nothing back.
fn write_stage_words(
    l: Line<'_>,
    plans: &[Option<Endowment>],
    rows: &[Option<Program>],
    head_builtin: bool,
    argvs: &mut [Option<Argv>],
    sets: &mut [Option<WordsGrant>],
) -> Result<(), (Program, Option<&'static [u8]>)> {
    for i in 0..plans.len() {
        let (Some(e), Some(program)) = (plans[i].filter(|_| !(i == 0 && head_builtin)), rows[i])
        else {
            continue;
        };
        let moho_abi::grant::ProgramArgumentDeclaration::Words(grant) = e.manifest.program_argument
        else {
            continue;
        };
        let assembled = assemble_argv(l.stages()[i], i)
            .map_err(|why| why.map(|r| r.message().as_bytes()))
            .and_then(|a| {
                argvs[i] = Some(a);
                match e.directory {
                    Some(g) => words_grant(&g, grant, i).map(|w| {
                        sets[i] = Some(w);
                    }),
                    None => Ok(()),
                }
            });
        if let Err(why) = assembled {
            return Err((program, why));
        }
    }
    Ok(())
}

/// Ask for the `--mem` region of every stage of `plans` that names one, into `mems`. A refusal
/// has already given back every region taken, in reverse order, and answers `false`: nothing has
/// spawned, so the caller says why and gives back the rest.
fn request_stage_regions(
    plans: &[Option<Endowment>],
    head_builtin: bool,
    mems: &mut [Option<u64>],
) -> bool {
    for i in 0..plans.len() {
        let Some(e) = plans[i].filter(|_| !(i == 0 && head_builtin)) else {
            continue;
        };
        if e.memory_grant_pages == 0 {
            continue;
        }
        match memory_region_split(e.memory_grant_pages) {
            Some(slot) => mems[i] = Some(slot),
            None => {
                for slot in mems[..i].iter().rev().flatten() {
                    release_region(*slot);
                }
                return false;
            }
        }
    }
    true
}

/// Say why [`write_stage_words`] could not write `prog`'s words: its sentence, or that the
/// budget ran out.
fn say_stage_words_failed(prog: Program, why: Option<&[u8]>) {
    match why {
        Some(sentence) => {
            refused();
            print(b"  ");
            print(prog.name().as_bytes());
            print(b": ");
            print(sentence.trim_ascii_start());
            if sentence.last() != Some(&b'\n') {
                print(b"\n");
            }
        }
        None => out_of_budget(),
    }
}

/// The pipe ends [`spawn_stages`] hands out: the joints and the head's feed.
struct StageEnds<'a> {
    pipes: &'a [u64],
    feed_pipe: Option<u64>,
}

/// Spawn every stage of `plans` left to right, each as its row in `rows` and held in `mints[i]`.
/// On a failure it deletes the frames of the stages after the one that failed and answers the
/// failed stage's index and answer word; the caller releases the rest.
#[allow(clippy::too_many_arguments)]
fn spawn_stages(
    plans: &[Option<Endowment>],
    rows: &[Option<Program>],
    head_builtin: bool,
    ends: &StageEnds<'_>,
    argvs: &[Option<Argv>],
    sets: &[Option<WordsGrant>],
    mems: &[Option<u64>],
    mints: &[Option<Minted>],
    diags: &mut [Option<u64>; line::MAXIMUM_STAGES],
    quiet_tail: bool,
    labels: &mut [u64; line::MAXIMUM_STAGES],
    tcbs: &mut [u64; line::MAXIMUM_STAGES],
) -> Result<(), (usize, u64)> {
    let n = plans.len();
    for i in 0..n {
        if i == 0 && head_builtin {
            continue;
        }
        let (Some(e), Some(program), Some(m)) = (plans[i], rows[i], mints[i]) else {
            continue;
        };
        let stage_sink = if i + 1 < n { Some(ends.pipes[i]) } else { None };
        let stage_source = if i > 0 {
            Some(ends.pipes[i - 1])
        } else {
            ends.feed_pipe
        };
        let stage_diag = match e.diagnostics {
            line::Diagnostics::File(..) => diags[i].take(),
            _ => None,
        };
        let screen = quiet_tail && i + 1 == n;
        let spawned = spawn_stage(
            program,
            e.program_argument,
            e.memory_grant_pages,
            machine_wiring(&e),
            m,
            stage_sink,
            stage_source,
            stage_diag,
            screen,
            argvs[i],
            sets[i],
            mems[i],
        );
        // The copy was private to this stage: the kernel kept its badge through the delegation.
        if let Some(slot) = stage_diag {
            capability_delete(slot);
        }
        match spawned {
            Ok((label, tcb)) => {
                labels[i] = label;
                tcbs[i] = tcb;
            }
            Err(answer) => {
                // Stages after this one never sent their frames, so their slots go too.
                for a in argvs[i + 1..].iter().flatten() {
                    capability_delete(a.frame);
                }
                for w in sets[i + 1..].iter().flatten() {
                    capability_delete(w.page.frame);
                }
                return Err((i, answer));
            }
        }
    }
    Ok(())
}

/// **Somewhere this shell puts bytes it produced itself.**
///
/// Two implementations: a rendezvous (the next stage) and a file. A builtin cannot tell them apart,
/// as a spawned program cannot tell what is in its output slot.
pub(super) trait ByteOut {
    fn push(&mut self, bytes: &[u8]);
    /// Say the stream is over. On a pipe that is `Operation::END_OF_STREAM`; on a file it is the last write.
    fn finish(&mut self);
    /// Whether the destination has stopped taking bytes, so a producer can stop reading.
    fn stopped(&self) -> bool {
        false
    }
}

/// **Run a producing builtin with the given destination as its output**, one message at a time.
///
/// The builtins write through a callback, so the same `echo` and `ls` feed a pipe and a file.
fn feed(nav: &mut Nav, stage: &[u8], w: &mut dyn ByteOut) {
    let said = match grant_plan::parse(stage) {
        CommandLine::Echo(text) => {
            let said = echo(nav, text, &mut |b| {
                if !w.stopped() {
                    w.push(b);
                }
            });
            if matches!(said, Say::Nothing) && !w.stopped() {
                w.push(b"\n");
            }
            said
        }
        CommandLine::List(path) => nav.ls(path, &mut |name, is_dir| {
            if w.stopped() {
                return;
            }
            w.push(name);
            if is_dir {
                w.push(b"/");
            }
            w.push(b"\n");
        }),
        CommandLine::PrintWorkingDirectory => {
            if nav.dir.is_none() {
                Say::NoDirectory
            } else {
                let mut buf = [0u8; grant_navigation::MAXIMUM_RENDERED_PATH_BYTES];
                let k = nav.holds.working_directory().render(&mut buf);
                if !w.stopped() {
                    w.push(&buf[..k]);
                    w.push(b"\n");
                }
                Say::Nothing
            }
        }
        _ => Say::Nothing,
    };
    // End of stream whatever happened, a refusal included: the reader downstream is blocked on a
    // receive, and leaving it there hangs the prompt.
    w.finish();
    if !matches!(said, Say::Nothing) {
        say(said);
    }
}

/// **The shell's end of a fed line's relay**: sends the shell's GO, then buffers the bytes the
/// shell produces into the relay's three-word messages, waiting for the relay's READY before each
/// one, and stops when the relay or a stage dies.
///
/// Name: provisional, minted 2026-12-27 (UTC) by lane/5385-swish-feed-relay.
struct RelayWriter {
    relay_in: u64,
    exit: u64,
    relay_label: u64,
    labels: [u64; line::MAXIMUM_STAGES],
    buf: [u8; moho_abi::byte_sink::MAXIMUM_INLINE_BYTES],
    n: usize,
    stopped: bool,
    aborted: bool,
}

impl RelayWriter {
    /// Whether the relay or any stage of the line has a stashed death. Never asks about label 0,
    /// which is an empty stash entry.
    fn died(&self) -> bool {
        (self.relay_label != 0 && held::stashed_death(self.relay_label).is_some())
            || self
                .labels
                .iter()
                .any(|&label| label != 0 && held::stashed_death(label).is_some())
    }

    /// Wait for a READY from the relay, stashing any death heard on the way. A death of the relay
    /// or one of the line's stages aborts the feed.
    fn wait_ready(&mut self) -> bool {
        if self.died() {
            self.aborted = true;
            self.stopped = true;
            return false;
        }
        loop {
            match held::hear(self.exit) {
                held::Heard::Message { words, badge } => {
                    if badge == self.relay_label && relay::is_ready(words) {
                        return true;
                    }
                }
                held::Heard::Died { label, fault } => {
                    held::stash(label, fault);
                    if label == self.relay_label || self.labels.contains(&label) {
                        self.aborted = true;
                        self.stopped = true;
                        return false;
                    }
                }
            }
        }
    }

    /// Send the GO and wait for the relay's first READY.
    fn start(&mut self) -> bool {
        if self.died() {
            self.aborted = true;
            self.stopped = true;
            return false;
        }
        let (w0, w1, w2) = relay::go();
        if send(self.relay_in, w0, w1, w2) < 0 {
            self.aborted = true;
            self.stopped = true;
            return false;
        }
        self.wait_ready()
    }

    /// Send the buffered chunk to the relay and wait for the next READY.
    fn flush(&mut self) {
        if self.n == 0 || self.stopped || self.aborted {
            return;
        }
        let (words, _) = moho_abi::byte_sink::pack(&self.buf[..self.n]);
        self.n = 0;
        if send(
            self.relay_in,
            words.word_zero,
            words.word_one,
            words.word_two,
        ) < 0
        {
            self.stopped = true;
            self.aborted = true;
            return;
        }
        let _ = self.wait_ready();
    }

    /// Flush the last chunk and send end of stream.
    fn finish(&mut self) {
        self.flush();
        if self.stopped || self.aborted {
            return;
        }
        if send(self.relay_in, moho_abi::byte_sink::end_of_stream(), 0, 0) < 0 {
            self.stopped = true;
            self.aborted = true;
        }
    }

    fn aborted(&self) -> bool {
        self.aborted
    }
}

impl ByteOut for RelayWriter {
    fn push(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.stopped || self.aborted {
                return;
            }
            self.buf[self.n] = b;
            self.n += 1;
            if self.n == self.buf.len() {
                self.flush();
            }
        }
    }

    fn finish(&mut self) {
        RelayWriter::finish(self);
    }

    fn stopped(&self) -> bool {
        self.stopped || self.aborted
    }
}

// ---- the file behind a `>` and a `<`, which this shell serves itself (milestone 50) ----

/// How many bytes of a file this shell stages in the page it shares with the FS server before it
/// makes a request. Small because the shell runs on four stack pages; see
/// nifeos/record:notes/pipes/the-shell-side.md.
const FILE_CHUNK: usize = 256;

/// **Walk to the directory a resolved grant records**, from the root of what this shell holds.
///
/// The walk starts at the root of tree `t` (milestone 154 (a process that holds two directory
/// capabilities)) and follows the position `at` that `grant_plan::designate` resolved at plan time,
/// never the current directory, so a `cd` cannot change what a redirection means.
///
/// Returns the handle plus the capabilities opened to reach it, which the caller closes.
fn open_at(
    nav: &Nav,
    t: Tree,
    at: DirectoryPath,
    tmp: &mut [u64; grant_navigation::MAXIMUM_DEPTH],
) -> Result<(u64, usize), Say> {
    let mut handle = file_system::ROOT;
    let mut n = 0usize;
    for level in 0..at.depth() {
        let r = nav.name_call_in(
            t,
            file_system::Operation::OPENDIR,
            handle,
            at.component(level).unwrap_or_default(),
            t.rights,
        );
        if r < 0 {
            for h in tmp.iter().take(n) {
                nav.close_in(t, *h);
            }
            return Err(Say::Failed(r));
        }
        tmp[n] = r as u64;
        n += 1;
        handle = r as u64;
    }
    Ok((handle, n))
}

/// **Open the file behind a `>` or a `>>`**, creating it if it is not there.
///
/// `CREATE` is create, not create-or-open (§27 (the filesystem service)), so on any refusal this
/// opens the existing name, as `fixtures/src/file_sink.rs` does. `mode` is decided here because the
/// shell backs the file (§55); the child is wired identically either way. [`line::Mode::Truncate`]
/// truncates before the command runs; [`line::Mode::Append`] starts the offset at `FSTAT`'s size.
/// See nifeos/record:notes/pipes/the-file-end.md.
fn open_sink(nav: &mut Nav, g: grant_plan::FileGrant, mode: line::Mode) -> Result<FileOut, Say> {
    let t = nav.tree(g.side);
    let mut tmp = [0u64; grant_navigation::MAXIMUM_DEPTH];
    let (dir_handle, opened) = open_at(nav, t, g.directory, &mut tmp)?;
    let name = g.name.as_bytes();
    let dir = t.slot;
    let mut handle = nav.name_call_in(t, file_system::Operation::CREATE, dir_handle, name, 0);
    // A file this shell just created is empty, so neither operator has anything to do to it. Only
    // the name that was already there needs a decision.
    let mut off = 0u64;
    if handle < 0 {
        handle = nav.name_call_in(t, file_system::Operation::OPEN, dir_handle, name, 0);
        if handle >= 0 {
            let r = match mode {
                line::Mode::Truncate => {
                    call(
                        dir,
                        file_system::request(file_system::Operation::TRUNCATE, handle as u64, 0)
                            .expect("a request the contract packs"),
                        0,
                    )
                    .0 as i64
                }
                line::Mode::Append => {
                    let size = call(
                        dir,
                        file_system::request(file_system::Operation::FSTAT, handle as u64, 0)
                            .expect("a request the contract packs"),
                        0,
                    )
                    .0 as i64;
                    if size >= 0 {
                        off = size as u64;
                    }
                    size
                }
            };
            if r < 0 {
                nav.close_in(t, handle as u64);
                handle = r;
            }
        }
    }
    for h in tmp.iter().take(opened) {
        nav.close_in(t, *h);
    }
    if handle < 0 {
        return Err(Say::Failed(handle));
    }
    Ok(FileOut {
        dir,
        handle: handle as u64,
        off,
        buf: [0; FILE_CHUNK],
        n: 0,
        failed: 0,
        short: false,
    })
}

/// **Open the file behind a `<`.** No create and no truncate: reading a name that is not there is a
/// refusal, not an empty stream, because a `wc < typo.txt` that reported zero would be a lie a
/// person would believe.
pub(super) fn open_source(nav: &mut Nav, g: grant_plan::FileGrant) -> Result<FileIn, Say> {
    let t = nav.tree(g.side);
    let mut tmp = [0u64; grant_navigation::MAXIMUM_DEPTH];
    let (dir_handle, opened) = open_at(nav, t, g.directory, &mut tmp)?;
    let handle = nav.name_call_in(
        t,
        file_system::Operation::OPEN,
        dir_handle,
        g.name.as_bytes(),
        0,
    );
    for h in tmp.iter().take(opened) {
        nav.close_in(t, *h);
    }
    if handle < 0 {
        return Err(Say::Failed(handle));
    }
    Ok(FileIn {
        dir: t.slot,
        handle: handle as u64,
    })
}

/// A file this shell is appending into, on behalf of a `>`.
///
/// It holds an open handle and a running offset, and buffers into [`FILE_CHUNK`] before each write
/// rather than paying a filesystem round trip per sixteen-byte sink message.
struct FileOut {
    /// The slot the directory capability lives in. A `u64` rather than a borrow of [`Nav`], so a
    /// builtin that borrows the shell's navigator can still write through this.
    dir: u64,
    handle: u64,
    off: u64,
    buf: [u8; FILE_CHUNK],
    n: usize,
    /// The errno of the first refused write, or 0, reported once at the end.
    failed: i64,
    /// A write the server answered with a smaller count. Not an errno: the request did not fail.
    short: bool,
}

impl FileOut {
    fn flush(&mut self) {
        if self.n == 0 || self.failed != 0 || self.short {
            self.n = 0;
            return;
        }
        put_page(&self.buf[..self.n]);
        let r = call(
            self.dir,
            file_system::request(file_system::Operation::WRITE, self.handle, self.n as u64)
                .expect("a request the contract packs"),
            self.off,
        )
        .0 as i64;
        // A lost byte, either way, and a `>` that said nothing about it would be certifying a file
        // it did not write.
        if r < 0 {
            self.failed = r;
        } else if r != self.n as i64 {
            self.short = true;
        }
        self.off += self.n as u64;
        self.n = 0;
    }

    /// Say what happened, once, after the whole stream is through. Silence on success.
    fn report(&self) {
        if self.failed != 0 {
            say(Say::Failed(self.failed));
        } else if self.short {
            failed();
            print(b"  the filesystem took fewer bytes than were written; that file is short\n");
        }
    }
}

impl ByteOut for FileOut {
    fn push(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.buf[self.n] = b;
            self.n += 1;
            if self.n == self.buf.len() {
                self.flush();
            }
        }
    }

    fn finish(&mut self) {
        self.flush();
        call(
            self.dir,
            file_system::request(file_system::Operation::CLOSE, self.handle, 0)
                .expect("a request the contract packs"),
            0,
        );
    }
}

/// A file this shell is reading out, on behalf of a `<`.
pub(super) struct FileIn {
    pub(super) dir: u64,
    pub(super) handle: u64,
}

impl FileIn {
    /// Close the open file behind a `<` without streaming it, or after streaming it.
    pub(super) fn finish(&mut self) {
        call(
            self.dir,
            file_system::request(file_system::Operation::CLOSE, self.handle, 0)
                .expect("a request the contract packs"),
            0,
        );
    }

    /// **Stream the file over the sink contract**, which is the whole of `<`: the head stage
    /// receives `Operation::BYTES` until `Operation::END_OF_STREAM` on a rendezvous, as from a `|`.
    fn stream_into(&mut self, w: &mut dyn ByteOut) {
        let mut off = 0u64;
        let mut buf = [0u8; FILE_CHUNK];
        loop {
            if w.stopped() {
                break;
            }
            let got = call(
                self.dir,
                file_system::request(file_system::Operation::READ, self.handle, FILE_CHUNK as u64)
                    .expect("a request the contract packs"),
                off,
            )
            .0 as i64;
            if got <= 0 {
                if got < 0 {
                    say(Say::Failed(got));
                }
                break;
            }
            let got = (got as usize).min(FILE_CHUNK);
            get_page(got, &mut buf);
            w.push(&buf[..got]);
            off += got as u64;
        }
        // End of stream whatever happened, for `feed`'s reason: the reader is a process blocked in a
        // receive, and a read error is not a reason to leave it there.
        w.finish();
        self.finish();
    }
}

/// **Drain a byte stream off the result rendezvous into a file**, which is what `>` is.
///
/// Not a parameterised [`drain_text`]: that one prefixes two spaces, and the file gets only what
/// the program wrote. Takes its messages from `read`, as [`drain_text_with`] does, and returns true
/// only when [`MAXIMUM_OUTPUT_CHUNKS`] ended the drain before end of stream.
fn drain_into_with(f: &mut FileOut, read: &mut dyn FnMut() -> Option<(u64, u64, u64)>) -> bool {
    for _ in 0..MAXIMUM_OUTPUT_CHUNKS {
        let Some((w0, w1, w2)) = read() else {
            f.finish();
            return false;
        };
        if swish::was_not_spawned(w0) {
            f.finish();
            failed();
            print(swish::spawn_failure_sentence(w0));
            return false;
        }
        // The writer died mid-stream (milestone 235 (a command that faults hangs the prompt)):
        // the file keeps what arrived and is closed.
        if w0 == spawn_protocol::JOB_FAULTED {
            failed();
            f.finish();
            print(swish::FAULTED_SENTENCE);
            return false;
        }
        let mut buf = [0u8; moho_abi::byte_sink::MAXIMUM_INLINE_BYTES];
        match moho_abi::byte_sink::Message::decode(
            moho_abi::byte_sink::MessageWords::new(w0, w1, w2),
            &mut buf,
        ) {
            Ok(moho_abi::byte_sink::Message::Bytes(n)) => f.push(&buf[..n]),
            Ok(moho_abi::byte_sink::Message::EndOfStream) => {
                f.finish();
                return false;
            }
            Err(_) => {
                f.finish();
                print(b"  (that program sent something this shell cannot read as bytes)\n");
                return false;
            }
        }
    }
    f.finish();
    print(b"  (output truncated: that program never said it was finished)\n");
    true
}

/// **Direct the progenitor to build one stage**, as `program`, delegating whatever the operators put
/// in its slots and holding it in `m`.
///
/// The progenitor puts the delegated rendezvous where the result rendezvous would have gone, which
/// is why `>` and `|` are one mechanism. The wiring rules are in nifeos/record:notes/pipes/the-shell-side.md.
///
/// Returns the job's label and `ThreadControlBlock`, or its answer word after printing the failure.
#[allow(clippy::too_many_arguments)] // the row, its argument and grants, its held region, four operator ends, argv and words
fn spawn_stage(
    program: Program,
    program_argument: u64,
    memory_grant_pages: u64,
    machine: bool,
    m: Minted,
    sink: Option<u64>,
    source: Option<u64>,
    diagnostics: Option<u64>,
    screen: bool,
    argv: Option<Argv>,
    words: Option<WordsGrant>,
    mem_slot: Option<u64>,
) -> Result<(u64, u64), u64> {
    let wiring = spawn_protocol::Wiring {
        interruptible: false,
        sink: sink.is_some(),
        source: source.is_some(),
        diagnostics: diagnostics.is_some(),
        // Directory-granted only for words (milestone 205 (how a foreign program is told what to
        // do)); `rm`'s required grant is met only in `spawn`. See nifeos/record:notes/dir-capability.md's BUGS.
        directory_grant: words.is_some(),
        second_directory_grant: false,
        screen,
        // A pipeline stage is always a program the image names (§219 D's first cut runs an image
        // only on a plain line; see `run_image`).
        image: false,
        run_unvouched: false,
        program_arguments: argv.is_some(),
        nameset: words.is_some_and(|w| w.set),
        machine,
        // A stage never promises devices (milestone 632 (graphics on demand)):
        // `graphical_terminal`'s manifest refuses every operator that builds a stage.
        graphics: false,
        keyboard: false,
        held: true,
        // A pipeline stage never asks for an isolated child; only `swish -c` does.
        shell_child: false,
        ledger: passes_ledger_page(program),
    };
    let (w0, w1, w2) =
        spawn_protocol::request(program.id(), program_argument, memory_grant_pages, wiring);
    send(SPAWN, w0, w1, w2);
    // The words grant's two data messages first, as `spawn` sends a directory grant's.
    if let Some(DirWords { caretaker, child }) = words.map(|w| w.words) {
        send(SPAWN, caretaker.0, caretaker.1, caretaker.2);
        send(SPAWN, child.0, child.1, child.2);
    }
    // **The argv's frame, then the grant page's, before every other capability**
    // (`spawn_protocol::PROGRAM_ARGUMENTS_BIT`, `DIRECTORY_GRANT_BIT`), as `spawn` sends them.
    if let Some(a) = argv {
        user_mode_runtime::send_capability(SPAWN, a.frame, moho_abi::rights::READ, 0);
        capability_delete(a.frame);
    }
    if let Some(w) = &words {
        send_grant_page(w);
    }
    // In the protocol's order, which both sides read out of the same word. A `SEND_CAPABILITY` nobody
    // expects and a `RECEIVE_CAPABILITY` nobody answers both deadlock, so the order is the contract.
    // A held job's region and exit lead the delegation, as `running::spawn` sends them.
    delegate(m.region, moho_abi::rights::ALL);
    // `ENUMERATE` too, for a program that declares a process domain (`ps`): its domain is this
    // shell's, the threads of the jobs it holds.
    delegate(
        m.exit,
        moho_abi::rights::READ
            | moho_abi::rights::WRITE
            | moho_abi::rights::GRANT
            | moho_abi::rights::ENUMERATE,
    );
    if let Some(slot) = sink {
        delegate(slot, moho_abi::rights::WRITE | moho_abi::rights::GRANT);
    }
    if let Some(slot) = source {
        delegate(slot, moho_abi::rights::READ | moho_abi::rights::GRANT);
    }
    if let Some(slot) = diagnostics {
        delegate(slot, moho_abi::rights::WRITE | moho_abi::rights::GRANT);
    }
    // A held job's `screen` only picks its output; no capability follows it.
    if let Some(slot) = mem_slot {
        // Every right, for `running`'s reason (milestone 824 (a retype mints no right its budget
        // lacks)). Our copy is kept for `jobs::release_budget` after the job is collected.
        delegate(slot, moho_abi::rights::ALL);
    }
    delegate_machine_page(wiring.machine);
    delegate_ledger_page(wiring.ledger);

    // Every spawn request gets its answer and label, then the job's `ThreadControlBlock` after a
    // good one.
    let (answer, label, _) = receive(RESULT);
    if answer != spawn_protocol::SPAWN_OK {
        failed();
        if answer == spawn_protocol::JOB_FAULTED {
            print(swish::FAULTED_SENTENCE);
        } else {
            print(swish::spawn_failure_sentence(answer));
        }
        return Err(answer);
    }
    let tcb = receive_capability(RESULT).1;
    Ok((label, tcb))
}

/// Give the pipeline's memory back.
///
/// The `DESTROY` is what turns a still-writing producer's next `SEND` into `moho_abi::Error::Gone`
/// (the `yes | head` shape); see [`PIPE_REGION_PAGES`].
fn release_pipeline(region: u64, pipes: &[u64]) {
    for &p in pipes {
        capability_delete(p);
    }
    // Retried for `reclaim`'s reason: a child finishing its last instruction still counts as a live
    // thread, and DESTROY refuses while one is resident.
    reclaim(region);
    capability_delete(region);
}

/// RETYPE one page of `region` into an `Rendezvous` we hold with full rights, which is what lets us
/// delegate a narrowed view of it to each end of a pipe. Full because the shell's budget carries
/// every right, and since milestone 824 (a retype mints no right its budget lacks) a retype mints
/// its budget's rights.
pub(super) fn retype_rendezvous(region: u64) -> Option<u64> {
    let r = retype_into_kernel_object(region, moho_abi::object_type::RENDEZVOUS);
    if r < 0 { None } else { Some(r as u64) }
}
